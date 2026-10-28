package platform

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"net/http"
	"sort"
	"strconv"
)

const catalogPageLimit = 128

// catalogEntry deliberately excludes manifest and download details. Clients use
// the full immutable manifest supplied with their selected room, not this
// browser listing.
type catalogEntry struct {
	ID          string `json:"id"`
	Revision    string `json:"revision"`
	DisplayName string `json:"display_name"`
}

type catalogPage struct {
	Maps       []catalogEntry `json:"maps"`
	NextOffset *int           `json:"next_offset"`
	Total      int            `json:"total"`
	Snapshot   string         `json:"snapshot"`
}

func (p *Platform) catalogPage(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, http.StatusMethodNotAllowed, "GET required")
		return
	}
	offset, limit, ok := catalogPageQuery(w, r)
	if !ok {
		return
	}
	p.mu.Lock()
	oversized := len(p.maps) > maxCatalogEntries
	p.mu.Unlock()
	if oversized {
		writeError(w, http.StatusServiceUnavailable, "catalog exceeds supported revision limit")
		return
	}

	entries, snapshot := p.compactCatalog()
	if offset > len(entries) {
		writeError(w, http.StatusBadRequest, "offset exceeds catalog")
		return
	}
	end := offset + limit
	if end > len(entries) {
		end = len(entries)
	}
	page := catalogPage{Maps: entries[offset:end], Total: len(entries), Snapshot: snapshot}
	if end < len(entries) {
		page.NextOffset = &end
	}
	writeJSON(w, http.StatusOK, page)
}

func (p *Platform) compactCatalog() ([]catalogEntry, string) {
	p.catalogOnce.Do(func() {
		p.mu.Lock()
		entries := make([]catalogEntry, 0, len(p.maps))
		for _, m := range p.maps {
			entries = append(entries, catalogEntry{ID: m.ID, Revision: m.Revision, DisplayName: m.DisplayName})
		}
		p.mu.Unlock()
		sort.Slice(entries, func(i, j int) bool {
			if entries[i].ID == entries[j].ID {
				return entries[i].Revision < entries[j].Revision
			}
			return entries[i].ID < entries[j].ID
		})
		canonical, err := json.Marshal(entries)
		if err == nil {
			digest := sha256.Sum256(canonical)
			p.catalogSnapshot = hex.EncodeToString(digest[:])
		}
		p.catalogEntries = entries
	})
	return p.catalogEntries, p.catalogSnapshot
}

func catalogPageQuery(w http.ResponseWriter, r *http.Request) (int, int, bool) {
	query := r.URL.Query()
	if len(query["offset"]) > 1 || len(query["limit"]) > 1 {
		writeError(w, http.StatusBadRequest, "duplicate pagination parameter")
		return 0, 0, false
	}
	offset, ok := catalogPageNumber(w, query.Get("offset"), 0, "offset")
	if !ok {
		return 0, 0, false
	}
	limit, ok := catalogPageNumber(w, query.Get("limit"), catalogPageLimit, "limit")
	if !ok || limit < 1 || limit > catalogPageLimit {
		if ok {
			writeError(w, http.StatusBadRequest, "limit must be between 1 and 128")
		}
		return 0, 0, false
	}
	return offset, limit, true
}

func catalogPageNumber(w http.ResponseWriter, raw string, fallback int, name string) (int, bool) {
	if raw == "" {
		return fallback, true
	}
	value, err := strconv.Atoi(raw)
	if err != nil || value < 0 || value > maxCatalogEntries {
		writeError(w, http.StatusBadRequest, "invalid "+name)
		return 0, false
	}
	return value, true
}
