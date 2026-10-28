package main

import (
	"crypto/sha256"
	"encoding/hex"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/ShadowNine/runwaymp/platform"
)

func approvedRevision(data []byte, maxBytes int64) platform.MapRevision {
	digest := sha256.Sum256(data)
	return platform.MapRevision{
		ID: "operator-map", Revision: "rev-1", CustomContent: true,
		SHA256: hex.EncodeToString(digest[:]), MaxBytes: maxBytes,
	}
}

func writeApprovedContent(t *testing.T, dir string, data []byte, maxBytes int64) platform.MapRevision {
	t.Helper()
	revision := approvedRevision(data, maxBytes)
	if err := os.WriteFile(filepath.Join(dir, revision.SHA256), data, 0o600); err != nil {
		t.Fatal(err)
	}
	return revision
}

func TestApprovedContentServesFrozenApprovedBytes(t *testing.T) {
	dir := t.TempDir()
	data := []byte("checkpoint,seconds\nfinish,42\n")
	revision := writeApprovedContent(t, dir, data, int64(len(data)))
	handler, err := newApprovedContentHandler(dir, []platform.MapRevision{revision}, 1024)
	if err != nil {
		t.Fatalf("create handler: %v", err)
	}

	request := httptest.NewRequest(http.MethodGet, "/v1/content/"+revision.SHA256, nil)
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusOK || response.Body.String() != string(data) {
		t.Fatalf("GET response status=%d body=%q", response.Code, response.Body.String())
	}
	if got := response.Header().Get("Content-Type"); got != "text/csv; charset=utf-8" {
		t.Fatalf("content type=%q", got)
	}
	if response.Header().Get("ETag") != `"`+revision.SHA256+`"` || response.Header().Get("Cache-Control") != "public, max-age=31536000, immutable" || response.Header().Get("X-Content-Type-Options") != "nosniff" {
		t.Fatalf("unexpected response headers: %#v", response.Header())
	}
	if err := os.WriteFile(filepath.Join(dir, revision.SHA256), []byte("changed"), 0o600); err != nil {
		t.Fatal(err)
	}
	frozen := httptest.NewRecorder()
	handler.ServeHTTP(frozen, httptest.NewRequest(http.MethodGet, "/v1/content/"+revision.SHA256, nil))
	if frozen.Body.String() != string(data) {
		t.Fatalf("content changed after startup: %q", frozen.Body.String())
	}
	head := httptest.NewRecorder()
	handler.ServeHTTP(head, httptest.NewRequest(http.MethodHead, "/v1/content/"+revision.SHA256, nil))
	if head.Code != http.StatusOK || head.Body.Len() != 0 || head.Header().Get("Content-Length") != strconv.Itoa(len(data)) {
		t.Fatalf("HEAD status=%d body=%q headers=%#v", head.Code, head.Body.String(), head.Header())
	}
}

func TestApprovedContentRejectsTraversalUnknownAndMethods(t *testing.T) {
	dir := t.TempDir()
	revision := writeApprovedContent(t, dir, []byte("a,b\n"), 4)
	handler, err := newApprovedContentHandler(dir, []platform.MapRevision{revision}, 1024)
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"/v1/content/../" + revision.SHA256, "/v1/content/" + strings.Repeat("0", 64), "/v1/content/" + revision.SHA256 + "/extra"} {
		response := httptest.NewRecorder()
		handler.ServeHTTP(response, httptest.NewRequest(http.MethodGet, path, nil))
		if response.Code != http.StatusNotFound {
			t.Errorf("GET %q status=%d, want 404", path, response.Code)
		}
	}
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, httptest.NewRequest(http.MethodPost, "/v1/content/"+revision.SHA256, nil))
	if response.Code != http.StatusMethodNotAllowed || response.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST status=%d allow=%q", response.Code, response.Header().Get("Allow"))
	}
}

func TestApprovedContentRejectsBadMissingSymlinkAndDirectoryFiles(t *testing.T) {
	t.Run("bad configured hash", func(t *testing.T) {
		_, err := newApprovedContentHandler(t.TempDir(), []platform.MapRevision{{ID: "map", Revision: "1", CustomContent: true, SHA256: strings.Repeat("A", 64), MaxBytes: 1}}, 1024)
		if err == nil {
			t.Fatal("uppercase configured hash was accepted")
		}
	})
	t.Run("missing file", func(t *testing.T) {
		revision := approvedRevision([]byte("x"), 1)
		_, err := newApprovedContentHandler(t.TempDir(), []platform.MapRevision{revision}, 1024)
		if err == nil {
			t.Fatal("missing approved content was accepted")
		}
	})
	t.Run("directory file", func(t *testing.T) {
		dir := t.TempDir()
		revision := approvedRevision([]byte("x"), 1)
		if err := os.Mkdir(filepath.Join(dir, revision.SHA256), 0o700); err != nil {
			t.Fatal(err)
		}
		if _, err := newApprovedContentHandler(dir, []platform.MapRevision{revision}, 1024); err == nil {
			t.Fatal("directory content was accepted")
		}
	})
	t.Run("symlink file", func(t *testing.T) {
		dir := t.TempDir()
		revision := approvedRevision([]byte("x"), 1)
		target := filepath.Join(dir, "target")
		if err := os.WriteFile(target, []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(target, filepath.Join(dir, revision.SHA256)); err != nil {
			t.Skipf("symlink unavailable on this test host: %v", err)
		}
		if _, err := newApprovedContentHandler(dir, []platform.MapRevision{revision}, 1024); err == nil {
			t.Fatal("symlink content was accepted")
		}
	})
	t.Run("symlink directory", func(t *testing.T) {
		target := t.TempDir()
		link := filepath.Join(t.TempDir(), "content")
		if err := os.Symlink(target, link); err != nil {
			t.Skipf("symlink unavailable on this test host: %v", err)
		}
		if _, err := newApprovedContentHandler(link, nil, 1024); err == nil {
			t.Fatal("symlink content directory was accepted")
		}
	})
}

func TestApprovedContentHonorsEverySharedHashLimitAndBudget(t *testing.T) {
	dir := t.TempDir()
	data := []byte("four")
	revision := writeApprovedContent(t, dir, data, int64(len(data)))
	tighter := revision
	tighter.Revision = "rev-2"
	tighter.MaxBytes = int64(len(data) - 1)
	if _, err := newApprovedContentHandler(dir, []platform.MapRevision{revision, tighter}, 1024); err == nil {
		t.Fatal("shared hash ignored a tighter revision limit")
	}
	if _, err := newApprovedContentHandler(dir, []platform.MapRevision{revision}, int64(len(data)-1)); err == nil {
		t.Fatal("content exceeding configured aggregate budget was accepted")
	}
}

func TestMasterHandlerLeavesContentDisabledWithControlHandler(t *testing.T) {
	control := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { http.Error(w, "control", http.StatusTeapot) })
	response := httptest.NewRecorder()
	masterHandler(control, nil).ServeHTTP(response, httptest.NewRequest(http.MethodGet, "/v1/content/"+strings.Repeat("0", 64), nil))
	if response.Code != http.StatusTeapot {
		t.Fatalf("disabled content route status=%d, want control handler", response.Code)
	}
}
