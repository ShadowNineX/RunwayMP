package platform

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strconv"
	"testing"
)

func TestCatalogPageIsStableCompactAndReachablePastOldLimit(t *testing.T) {
	catalog := make([]MapRevision, 0, 4682)
	for i := 0; i != 4682; i++ {
		catalog = append(catalog, MapRevision{ID: "map-" + padCatalogNumber(i), Revision: "rev", DisplayName: "Map", Modes: []string{"retry"}})
	}
	p := New(Config{Catalog: catalog})
	page := func(offset int) catalogPage {
		recorder := httptest.NewRecorder()
		request := httptest.NewRequest(http.MethodGet, "/v1/catalog?offset="+strconv.Itoa(offset)+"&limit=128", nil)
		p.catalogPage(recorder, request)
		if recorder.Code != http.StatusOK {
			t.Fatalf("offset %d: %d %s", offset, recorder.Code, recorder.Body.String())
		}
		var out catalogPage
		if err := json.Unmarshal(recorder.Body.Bytes(), &out); err != nil {
			t.Fatal(err)
		}
		return out
	}
	first := page(0)
	if first.Total != 4682 || len(first.Maps) != 128 || first.NextOffset == nil || *first.NextOffset != 128 || first.Snapshot == "" {
		t.Fatalf("first page=%+v", first)
	}
	if got := page(512).Maps[0].ID; got != "map-00512" {
		t.Fatalf("513th map=%q", got)
	}
	last := page(4608)
	if got := last.Maps[72].ID; got != "map-04680" || last.NextOffset != nil || last.Snapshot != first.Snapshot {
		t.Fatalf("last page=%+v map=%q", last, got)
	}
}

func TestCatalogPageRejectsInvalidQueryAndMethod(t *testing.T) {
	p := New(Config{Catalog: []MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry"}}}})
	for _, target := range []string{"/v1/catalog?offset=-1", "/v1/catalog?limit=129", "/v1/catalog?offset=abc", "/v1/catalog?offset=999", "/v1/catalog?offset=0&offset=1"} {
		w := httptest.NewRecorder()
		p.catalogPage(w, httptest.NewRequest(http.MethodGet, target, nil))
		if w.Code != http.StatusBadRequest {
			t.Fatalf("%s=%d", target, w.Code)
		}
	}
	w := httptest.NewRecorder()
	p.catalogPage(w, httptest.NewRequest(http.MethodPost, "/v1/catalog", nil))
	if w.Code != http.StatusMethodNotAllowed {
		t.Fatalf("method=%d", w.Code)
	}
}

func padCatalogNumber(n int) string { return fmt.Sprintf("%05d", n) }

func TestCatalogPageRejectsOversizedConfigurationWithoutTruncating(t *testing.T) {
	catalog := make([]MapRevision, maxCatalogEntries+1)
	for i := range catalog {
		catalog[i] = MapRevision{ID: "map-" + padCatalogNumber(i), Revision: "1", Modes: []string{"retry"}}
	}
	p := New(Config{Catalog: catalog})
	w := httptest.NewRecorder()
	p.catalogPage(w, httptest.NewRequest(http.MethodGet, "/v1/catalog", nil))
	if w.Code != http.StatusServiceUnavailable {
		t.Fatalf("oversized catalog served as a successful subset: %d", w.Code)
	}
}
