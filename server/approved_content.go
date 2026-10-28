package main

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"

	"github.com/ShadowNine/runwaymp/platform"
)

// maxApprovedContentBytes matches the platform's operator-catalogue maximum.
const maxApprovedContentBytes int64 = 128 << 20

type approvedContentHandler struct {
	content map[string][]byte
}

// newApprovedContentHandler admits only hashes attached to operator-approved
// custom-content revisions. It reads validated bytes once, so later filesystem
// changes cannot change an already-approved response.
func newApprovedContentHandler(contentDir string, catalog []platform.MapRevision, budgetBytes int64) (http.Handler, error) {
	dir := strings.TrimSpace(contentDir)
	if dir == "" {
		return nil, errors.New("content directory is empty")
	}
	if budgetBytes <= 0 {
		return nil, errors.New("content budget must be positive")
	}
	absDir, err := filepath.Abs(dir)
	if err != nil {
		return nil, fmt.Errorf("resolve content directory: %w", err)
	}
	dirInfo, err := os.Lstat(absDir)
	if err != nil {
		return nil, fmt.Errorf("inspect content directory: %w", err)
	}
	if !dirInfo.IsDir() || dirInfo.Mode()&os.ModeSymlink != 0 {
		return nil, errors.New("content directory must be a non-symlink directory")
	}

	limits := make(map[string]int64)
	for _, revision := range catalog {
		if !revision.CustomContent {
			continue
		}
		hash := revision.SHA256
		if !isLowerSHA256(hash) || revision.MaxBytes <= 0 || revision.MaxBytes > maxApprovedContentBytes {
			return nil, fmt.Errorf("invalid approved custom-content revision %q@%q", revision.ID, revision.Revision)
		}
		if current, exists := limits[hash]; !exists || revision.MaxBytes < current {
			limits[hash] = revision.MaxBytes
		}
	}

	content := make(map[string][]byte, len(limits))
	var total int64
	for hash, limit := range limits {
		data, err := readApprovedContentFile(absDir, hash, limit, budgetBytes-total)
		if err != nil {
			return nil, err
		}
		total += int64(len(data))
		content[hash] = data
	}
	return approvedContentHandler{content: content}, nil
}

func readApprovedContentFile(contentDir, hash string, maxBytes, remainingBudget int64) ([]byte, error) {
	path := filepath.Join(contentDir, hash)
	before, err := os.Lstat(path)
	if err != nil {
		return nil, fmt.Errorf("inspect approved content %s: %w", hash, err)
	}
	if !before.Mode().IsRegular() || before.Mode()&os.ModeSymlink != 0 || before.Size() > maxBytes || before.Size() > remainingBudget {
		return nil, fmt.Errorf("approved content %s is not a bounded regular file", hash)
	}
	file, err := os.Open(path)
	if err != nil {
		return nil, fmt.Errorf("open approved content %s: %w", hash, err)
	}
	defer file.Close()
	after, err := file.Stat()
	if err != nil || !after.Mode().IsRegular() || !os.SameFile(before, after) || after.Size() != before.Size() || after.Size() > maxBytes || after.Size() > remainingBudget {
		return nil, fmt.Errorf("approved content %s changed while opening", hash)
	}
	data := make([]byte, after.Size())
	if _, err = io.ReadFull(file, data); err != nil {
		return nil, fmt.Errorf("read approved content %s: %w", hash, err)
	}
	var extra [1]byte
	if n, readErr := file.Read(extra[:]); n != 0 || (readErr != nil && !errors.Is(readErr, io.EOF)) {
		return nil, fmt.Errorf("approved content %s changed while reading", hash)
	}
	actual := sha256.Sum256(data)
	if hex.EncodeToString(actual[:]) != hash {
		return nil, fmt.Errorf("approved content %s hash does not match", hash)
	}
	return data, nil
}

func isLowerSHA256(value string) bool {
	if len(value) != 64 || value != strings.ToLower(value) {
		return false
	}
	_, err := hex.DecodeString(value)
	return err == nil
}

func (handler approvedContentHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		w.Header().Set("Allow", "GET, HEAD")
		http.Error(w, "GET or HEAD required", http.StatusMethodNotAllowed)
		return
	}
	hash := strings.TrimPrefix(r.URL.Path, "/v1/content/")
	if !isLowerSHA256(hash) || strings.Contains(hash, "/") {
		http.NotFound(w, r)
		return
	}
	data, ok := handler.content[hash]
	if !ok {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", "text/csv; charset=utf-8")
	w.Header().Set("Content-Length", fmt.Sprint(len(data)))
	w.Header().Set("ETag", `"`+hash+`"`)
	w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.WriteHeader(http.StatusOK)
	if r.Method == http.MethodGet {
		_, _ = w.Write(data)
	}
}

// masterHandler adds the immutable content endpoint without changing the
// platform control handler or the TLS policy selected by runMaster.
func masterHandler(control http.Handler, content http.Handler) http.Handler {
	if content == nil {
		return control
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(r.URL.Path, "/v1/content/") {
			content.ServeHTTP(w, r)
			return
		}
		control.ServeHTTP(w, r)
	})
}
