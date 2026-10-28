// Package platform provides the operated control plane used to allocate and
// admit RunwayMP match workers.  It deliberately does not simulate the game.
package platform

import (
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"math"
	"net"
	"net/http"
	"net/url"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode"
	"unicode/utf8"
)

const (
	maxPlayersPerRoom = 8
	maxPartySize      = 4
	maxRequestBytes   = 64 << 10
	maxMapBytes       = 128 << 20
	maxCatalogEntries = 8192
	sessionLifetime   = 15 * time.Minute
	failedTicketTTL   = 5 * time.Second
	PhaseWaiting      = "waiting"
	PhasePreparing    = "preparing"
	PhaseLoading      = "loading"
	PhaseStaging      = "staging"
	PhaseCountdown    = "countdown"
	PhaseRacing       = "racing"
	PhaseResults      = "results"
)

type MapRevision struct {
	ID              string     `json:"id"`
	Revision        string     `json:"revision"`
	BuildIdentifier string     `json:"build_identifier"`
	SHA256          string     `json:"sha256"`
	DisplayName     string     `json:"display_name"`
	DownloadURL     string     `json:"download_url"`
	CustomContent   bool       `json:"custom_content"`
	MaxBytes        int64      `json:"max_bytes"`
	Start           [3]float64 `json:"start"`
	Rotation        [3]float32 `json:"rotation"`
	FinishMin       [3]float64 `json:"finish_min"`
	FinishMax       [3]float64 `json:"finish_max"`
	Modes           []string   `json:"modes"`
}

type RoomSettings struct {
	Name     string        `json:"name"`
	Custom   bool          `json:"custom"`
	Public   bool          `json:"public"`
	Mode     string        `json:"mode"`
	Playlist []MapRevision `json:"playlist"`
}

type WorkerAssignment struct {
	Endpoint   string `json:"endpoint"`
	IP         string `json:"ip"`
	Port       uint16 `json:"port"`
	InstanceID string `json:"instance_id"`
}

type Verifier interface {
	Verify(context.Context, []byte, string) (string, error)
}

type Workers interface {
	Allocate(context.Context, string, RoomSettings) (WorkerAssignment, error)
	Release(context.Context, string) error
}

// WorkerCommander is intentionally optional: the original worker allocation
// interface remains sufficient for directory-only deployments.
type WorkerCommander interface {
	Command(context.Context, string, WorkerCommand) error
}

// WorkerCommitter closes the allocation/publication race for managed worker
// pools. It is optional so directory-only test and relay implementations keep
// the original Workers contract.
type WorkerCommitter interface {
	Commit(string) error
}

type WorkerCommand struct {
	Kind        string        `json:"kind"`
	PlayerID    string        `json:"player_id,omitempty"`
	Ready       bool          `json:"ready,omitempty"`
	Settings    *RoomSettings `json:"settings,omitempty"`
	SelectedMap *MapRevision  `json:"selected_map,omitempty"`
}

type WorkerSnapshot struct {
	Phase           string `json:"phase"`
	RoundGeneration uint64 `json:"round_generation"`
	ReadyPlayers    int    `json:"ready_players"`
	DeadlineUnixMS  uint64 `json:"deadline_unix_ms,omitempty"`
	MapID           string `json:"map_id,omitempty"`
	Message         string `json:"message,omitempty"`
}

type Config struct {
	Region       string
	MaxRooms     int
	Catalog      []MapRevision
	Verifier     Verifier
	Workers      Workers
	AdmissionKey []byte
	// MaxConcurrentAuth bounds requests before calling the configured verifier.
	// Native Steam helpers own one game-server runtime and therefore use one.
	MaxConcurrentAuth int
	// AllowLoopbackContent is a local-development-only exception for HTTP
	// content URLs on literal loopback IP addresses. Production remains HTTPS.
	AllowLoopbackContent bool
	Now                  func() time.Time
}

type Platform struct {
	mu              sync.Mutex
	cfg             Config
	maps            map[string]MapRevision
	catalogOnce     sync.Once
	catalogEntries  []catalogEntry
	catalogSnapshot string
	rooms           map[string]*room
	parties         map[string]*party
	partyByPlayer   map[string]string
	playerRoom      map[string]string
	pendingRooms    int
	sessions        map[string]session
	sessionByPlayer map[string]string
	usedTickets     map[string]time.Time
	failedTickets   map[string]time.Time
	authInflight    chan struct{}
	queued          map[string]queueEntry
	usedNonces      map[string]time.Time
	rate            map[string]rateBucket
}

type room struct {
	ID, Owner, InviteCode string
	Settings              RoomSettings
	Players               map[string]bool
	Reservations          map[string]time.Time
	Admitted              map[string]bool
	AdmissionTokens       map[string]string
	AdmissionNonces       map[string]string
	LobbyReady            map[string]bool
	Votes                 map[string]string
	Worker                WorkerAssignment
	Snapshot              WorkerSnapshot
	Created               time.Time
}
type party struct {
	ID, Leader, Code string
	Players          map[string]bool
	Ready            map[string]bool
}
type session struct {
	PlayerID string
	Expires  time.Time
}
type queueEntry struct {
	PartyID, PlayerID string
	Added             time.Time
}
type rateBucket struct {
	Start time.Time
	Count int
}

func New(cfg Config) *Platform {
	if strings.TrimSpace(cfg.Region) == "" {
		cfg.Region = "eu"
	}
	if cfg.MaxRooms <= 0 {
		cfg.MaxRooms = 64
	}
	if cfg.MaxRooms > 1024 {
		cfg.MaxRooms = 1024
	}
	if cfg.Now == nil {
		cfg.Now = time.Now
	}
	if cfg.MaxConcurrentAuth <= 0 {
		cfg.MaxConcurrentAuth = 8
	}
	if cfg.MaxConcurrentAuth > 64 {
		cfg.MaxConcurrentAuth = 64
	}
	p := &Platform{cfg: cfg, maps: make(map[string]MapRevision), rooms: make(map[string]*room), parties: make(map[string]*party), partyByPlayer: make(map[string]string), playerRoom: make(map[string]string), sessions: make(map[string]session), sessionByPlayer: make(map[string]string), usedTickets: make(map[string]time.Time), failedTickets: make(map[string]time.Time), authInflight: make(chan struct{}, cfg.MaxConcurrentAuth), queued: make(map[string]queueEntry), usedNonces: make(map[string]time.Time), rate: make(map[string]rateBucket)}
	for _, m := range cfg.Catalog {
		if validMapWithPolicy(m, cfg.AllowLoopbackContent) {
			p.maps[mapKey(m.ID, m.Revision)] = cloneMap(m)
		}
	}
	return p
}

func (p *Platform) Handler() http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("/v1/auth", p.auth)
	mux.HandleFunc("/v1/me", p.me)
	mux.HandleFunc("/v1/session", p.sessionHandler)
	mux.HandleFunc("/v1/directory", p.directory)
	mux.HandleFunc("/v1/catalog", p.catalogPage)
	mux.HandleFunc("/v1/parties", p.partiesHandler)
	mux.HandleFunc("/v1/parties/", p.partiesHandler)
	mux.HandleFunc("/v1/queue", p.queueHandler)
	mux.HandleFunc("/v1/rooms", p.roomsHandler)
	mux.HandleFunc("/v1/rooms/", p.roomsHandler)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost || r.Method == http.MethodPut || r.Method == http.MethodDelete {
			if !p.allow(r.RemoteAddr) {
				writeError(w, http.StatusTooManyRequests, "rate limited")
				return
			}
		}
		mux.ServeHTTP(w, r)
	})
}

func (p *Platform) Now() time.Time { return p.cfg.Now().UTC() }
func (p *Platform) Tick(now time.Time) {
	p.mu.Lock()
	toRelease := make([]string, 0)
	for n, expiry := range p.usedNonces {
		if !expiry.After(now) {
			delete(p.usedNonces, n)
		}
	}
	for t, s := range p.sessions {
		if !s.Expires.After(now) {
			delete(p.sessions, t)
			if p.sessionByPlayer[s.PlayerID] == t {
				delete(p.sessionByPlayer, s.PlayerID)
				delete(p.queued, s.PlayerID)
				if partyID := p.partyByPlayer[s.PlayerID]; partyID != "" {
					p.leavePartyLocked(s.PlayerID)
				}
				for id, room := range p.rooms {
					if !room.Players[s.PlayerID] {
						continue
					}
					delete(room.Players, s.PlayerID)
					delete(room.Reservations, s.PlayerID)
					delete(room.Admitted, s.PlayerID)
					delete(room.AdmissionTokens, s.PlayerID)
					delete(room.AdmissionNonces, s.PlayerID)
					delete(room.LobbyReady, s.PlayerID)
					delete(room.Votes, s.PlayerID)
					if p.playerRoom[s.PlayerID] == id {
						delete(p.playerRoom, s.PlayerID)
					}
					if room.Owner == s.PlayerID {
						for candidate := range room.Players {
							room.Owner = candidate
							break
						}
					}
					if len(room.Players) == 0 {
						delete(p.rooms, id)
						toRelease = append(toRelease, id)
					}
				}
			}
		}
	}
	for digest, expiry := range p.usedTickets {
		if !expiry.After(now) {
			delete(p.usedTickets, digest)
		}
	}
	for digest, expiry := range p.failedTickets {
		if !expiry.After(now) {
			delete(p.failedTickets, digest)
		}
	}
	for key, e := range p.queued {
		if now.Sub(e.Added) > 2*time.Minute {
			delete(p.queued, key)
		}
	}
	for remote, bucket := range p.rate {
		if now.Sub(bucket.Start) > time.Minute {
			delete(p.rate, remote)
		}
	}
	for _, room := range p.rooms {
		for player, expiry := range room.Reservations {
			if !room.Admitted[player] && !expiry.After(now) {
				delete(room.Reservations, player)
				delete(room.AdmissionTokens, player)
				delete(room.AdmissionNonces, player)
				delete(room.Players, player)
				delete(room.Votes, player)
				if p.playerRoom[player] == room.ID {
					delete(p.playerRoom, player)
				}
			}
		}
		if len(room.Players) == 0 {
			for player := range room.Players {
				if p.playerRoom[player] == room.ID {
					delete(p.playerRoom, player)
				}
			}
			delete(p.rooms, room.ID)
			toRelease = append(toRelease, room.ID)
			continue
		}
		if !room.Players[room.Owner] {
			for player := range room.Players {
				room.Owner = player
				break
			}
		}
	}
	p.mu.Unlock()
	for _, roomID := range toRelease {
		if p.cfg.Workers != nil {
			_ = p.cfg.Workers.Release(context.Background(), roomID)
		}
	}
}

// UpdateWorker records worker-owned race state. The master owns membership,
// settings and votes, while a match worker owns live round progression.
func (p *Platform) UpdateWorker(roomID string, snapshot WorkerSnapshot) error {
	if !validPhase(snapshot.Phase) {
		return errors.New("invalid worker phase")
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	r := p.rooms[roomID]
	if r == nil {
		return errors.New("room not found")
	}
	previous := r.Snapshot.Phase
	r.Snapshot = snapshot
	if snapshot.MapID != "" {
		for index, mapInfo := range r.Settings.Playlist {
			if mapInfo.ID == snapshot.MapID {
				if index > 0 {
					r.Settings.Playlist = append([]MapRevision{mapInfo}, append(r.Settings.Playlist[:index], r.Settings.Playlist[index+1:]...)...)
				}
				break
			}
		}
	}
	if previous == PhaseResults && snapshot.Phase == PhasePreparing && len(r.Settings.Playlist) > 0 {
		selected := selectVotedMap(r)
		r.Votes = make(map[string]string)
		r.LobbyReady = make(map[string]bool)
		if workers, ok := p.cfg.Workers.(WorkerCommander); ok {
			settings := r.Settings
			go workers.Command(context.Background(), roomID, WorkerCommand{Kind: "set_next_map", Settings: &settings, SelectedMap: &selected})
		}
	}
	return nil
}

// selectVotedMap only considers the room's server-approved playlist. It is
// deterministic: ties sort by map ID then immutable revision, then fall back
// to the first playlist entry when nobody voted.
func selectVotedMap(r *room) MapRevision {
	counts := make(map[string]int)
	for _, key := range r.Votes {
		counts[key]++
	}
	candidates := append([]MapRevision(nil), r.Settings.Playlist...)
	sort.Slice(candidates, func(i, j int) bool {
		if candidates[i].ID == candidates[j].ID {
			return candidates[i].Revision < candidates[j].Revision
		}
		return candidates[i].ID < candidates[j].ID
	})
	best := candidates[0]
	bestCount := counts[mapKey(best.ID, best.Revision)]
	for _, candidate := range candidates[1:] {
		if count := counts[mapKey(candidate.ID, candidate.Revision)]; count > bestCount {
			best, bestCount = candidate, count
		}
	}
	return cloneMap(best)
}

// AbortRoom removes a room whose managed worker exited. It intentionally does
// not call Workers.Release because the worker process is already gone.
func (p *Platform) AbortRoom(roomID string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if room := p.rooms[roomID]; room != nil {
		for player := range room.Players {
			if p.playerRoom[player] == roomID {
				delete(p.playerRoom, player)
			}
		}
	}
	delete(p.rooms, roomID)
}
func validPhase(phase string) bool {
	switch phase {
	case PhaseWaiting, PhasePreparing, PhaseLoading, PhaseStaging, PhaseCountdown, PhaseRacing, PhaseResults:
		return true
	}
	return false
}

// ConfirmAdmission is called by the worker after its reliable ENet handshake.
// It turns a short-lived seat reservation into active room membership.
func (p *Platform) ConfirmAdmission(roomID, playerID, workerID, nonce string) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	r := p.rooms[roomID]
	if r == nil || r.Worker.InstanceID != workerID || !r.Players[playerID] || !r.Reservations[playerID].After(p.Now()) || r.AdmissionNonces[playerID] != nonce {
		return errors.New("room membership not found")
	}
	r.Admitted[playerID] = true
	delete(r.Reservations, playerID)
	delete(r.AdmissionTokens, playerID)
	delete(r.AdmissionNonces, playerID)
	return nil
}

func (p *Platform) allow(remote string) bool {
	if host, _, err := net.SplitHostPort(remote); err == nil {
		remote = host
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	now := p.Now()
	b, exists := p.rate[remote]
	if now.Sub(b.Start) >= time.Minute {
		b = rateBucket{Start: now}
	}
	if !exists && len(p.rate) >= 4096 {
		return false
	}
	b.Count++
	p.rate[remote] = b
	return b.Count <= 120
}

func validMap(m MapRevision) bool {
	return validMapWithPolicy(m, false)
}

func validMapWithPolicy(m MapRevision, allowLoopbackContent bool) bool {
	if len(m.ID) == 0 || len(m.ID) > 64 || !validWireMapID(m.ID) || len(m.Revision) == 0 || len(m.Revision) > 128 ||
		(m.BuildIdentifier != "" && (len(m.BuildIdentifier) > 128 || !validWireMapID(m.BuildIdentifier))) || len(m.DisplayName) > 256 || !utf8.ValidString(m.DisplayName) || containsControl(m.DisplayName) || len(m.Modes) == 0 || m.MaxBytes < 0 {
		return false
	}
	if m.SHA256 != "" {
		_, err := hex.DecodeString(m.SHA256)
		if err != nil || len(m.SHA256) != 64 {
			return false
		}
	}
	for axis := 0; axis < 3; axis++ {
		if !finiteCoordinate(m.Start[axis]) || !finiteCoordinate(m.FinishMin[axis]) || !finiteCoordinate(m.FinishMax[axis]) || m.FinishMin[axis] > m.FinishMax[axis] || math.IsNaN(float64(m.Rotation[axis])) || math.IsInf(float64(m.Rotation[axis]), 0) || math.Abs(float64(m.Rotation[axis])) > 36000 {
			return false
		}
	}
	for _, mode := range m.Modes {
		if mode != "retry" && mode != "one_life" {
			return false
		}
	}
	if m.CustomContent != (m.DownloadURL != "") {
		return false
	}
	if m.CustomContent {
		u, err := url.Parse(m.DownloadURL)
		if err != nil || len(m.DownloadURL) > 2048 || strings.ContainsAny(m.DownloadURL, "\r\n\t#") || u.Host == "" || u.User != nil || u.Fragment != "" || m.SHA256 == "" || m.MaxBytes <= 0 || m.MaxBytes > maxMapBytes || !validContentURL(u, allowLoopbackContent) {
			return false
		}
	}
	return true
}

// ValidateCatalog is the stricter admission gate for operator-supplied
// catalog files. Platform.New intentionally remains tolerant for small unit
// fixtures and directory-only callers, while a master must never start with a
// revision that its clients cannot verify and load.
func ValidateCatalog(catalog []MapRevision) error {
	return validateCatalog(catalog, false)
}

// ValidateCatalogForLocalDev permits the narrowly-scoped loopback HTTP
// exception used by the local two-client prototype. It must never be used for
// a public master.
func ValidateCatalogForLocalDev(catalog []MapRevision) error {
	return validateCatalog(catalog, true)
}

func validateCatalog(catalog []MapRevision, allowLoopbackContent bool) error {
	if len(catalog) == 0 {
		return errors.New("catalog is empty")
	}
	if len(catalog) > maxCatalogEntries {
		return fmt.Errorf("catalog contains more than %d revisions", maxCatalogEntries)
	}
	seen := make(map[string]struct{}, len(catalog))
	for _, m := range catalog {
		if !validMapWithPolicy(m, allowLoopbackContent) || !validCatalogMapID(m.ID) || m.SHA256 == "" || m.MaxBytes <= 0 || m.MaxBytes > maxMapBytes {
			return fmt.Errorf("invalid immutable map revision %q@%q", m.ID, m.Revision)
		}
		key := mapKey(m.ID, m.Revision)
		if _, exists := seen[key]; exists {
			return fmt.Errorf("duplicate map revision %q@%q", m.ID, m.Revision)
		}
		seen[key] = struct{}{}
	}
	return nil
}

func validContentURL(u *url.URL, allowLoopbackContent bool) bool {
	if u.Scheme == "https" {
		return true
	}
	if !allowLoopbackContent || u.Scheme != "http" || u.RawQuery != "" {
		return false
	}
	host := net.ParseIP(u.Hostname())
	return host != nil && host.IsLoopback()
}

func containsControl(value string) bool {
	for _, r := range value {
		if unicode.IsControl(r) {
			return true
		}
	}
	return false
}

// Catalog IDs are used by the native client as filenames under the game's
// levels directory. Keep this narrower than the legacy wire identifier: no
// dots or path separators, and within the 64-byte match packet field.
func validCatalogMapID(value string) bool {
	if len(value) == 0 || len(value) > 64 {
		return false
	}
	for i := 0; i < len(value); i++ {
		ch := value[i]
		if !(ch >= 'a' && ch <= 'z' || ch >= 'A' && ch <= 'Z' || ch >= '0' && ch <= '9' || ch == '_' || ch == '-') {
			return false
		}
	}
	return true
}
func validWireMapID(value string) bool {
	for _, ch := range value {
		if !(ch >= 'a' && ch <= 'z' || ch >= 'A' && ch <= 'Z' || ch >= '0' && ch <= '9' || ch == '_' || ch == '-' || ch == '/' || ch == '.') {
			return false
		}
	}
	return true
}
func finiteCoordinate(v float64) bool {
	return !math.IsNaN(v) && !math.IsInf(v, 0) && math.Abs(v) <= 10_000_000
}
func cloneMap(m MapRevision) MapRevision { m.Modes = append([]string(nil), m.Modes...); return m }
func mapKey(id, rev string) string       { return id + "\x00" + rev }
func (p *Platform) mapFor(id, rev, mode string) (MapRevision, bool) {
	m, ok := p.maps[mapKey(id, rev)]
	if !ok {
		return MapRevision{}, false
	}
	for _, v := range m.Modes {
		if v == mode {
			return cloneMap(m), true
		}
	}
	return MapRevision{}, false
}

func randomID(prefix string) string {
	b := make([]byte, 12)
	if _, err := rand.Read(b); err != nil {
		panic(err)
	}
	return prefix + base64.RawURLEncoding.EncodeToString(b)
}
func randomCode() string {
	b := make([]byte, 5)
	if _, err := rand.Read(b); err != nil {
		panic(err)
	}
	return strings.ToUpper(base64.RawURLEncoding.EncodeToString(b))
}

type AdmissionClaims struct {
	PlayerID    string `json:"p"`
	RoomID      string `json:"r"`
	WorkerID    string `json:"w"`
	Nonce       string `json:"n"`
	ExpiresUnix int64  `json:"e"`
}

func IssueAdmissionToken(key []byte, claims AdmissionClaims) (string, error) {
	if len(key) < 32 || claims.PlayerID == "" || claims.RoomID == "" || claims.WorkerID == "" || claims.Nonce == "" || claims.ExpiresUnix <= 0 {
		return "", errors.New("invalid admission claims or key")
	}
	b, err := json.Marshal(claims)
	if err != nil {
		return "", err
	}
	payload := base64.RawURLEncoding.EncodeToString(b)
	mac := hmac.New(sha256.New, key)
	mac.Write([]byte(payload))
	return payload + "." + base64.RawURLEncoding.EncodeToString(mac.Sum(nil)), nil
}
func ValidateAdmissionToken(key []byte, token string, now time.Time) (AdmissionClaims, error) {
	var c AdmissionClaims
	parts := strings.Split(token, ".")
	if len(parts) != 2 || len(key) < 32 {
		return c, errors.New("invalid admission token")
	}
	mac := hmac.New(sha256.New, key)
	mac.Write([]byte(parts[0]))
	got, err := base64.RawURLEncoding.DecodeString(parts[1])
	if err != nil || !hmac.Equal(got, mac.Sum(nil)) {
		return c, errors.New("invalid admission signature")
	}
	b, err := base64.RawURLEncoding.DecodeString(parts[0])
	if err != nil || json.Unmarshal(b, &c) != nil || c.PlayerID == "" || c.RoomID == "" || c.WorkerID == "" || c.Nonce == "" || c.ExpiresUnix <= now.Unix() {
		return AdmissionClaims{}, errors.New("expired or malformed admission token")
	}
	return c, nil
}

// ValidateWorkerAdmission verifies that a ticket was allocated for this exact
// worker. A worker must additionally consume it through AdmissionReplayGuard.
func ValidateWorkerAdmission(key []byte, token, roomID, workerID string, now time.Time) (AdmissionClaims, error) {
	c, err := ValidateAdmissionToken(key, token, now)
	if err != nil || c.RoomID != roomID || c.WorkerID != workerID {
		return AdmissionClaims{}, errors.New("admission token is not assigned to this worker")
	}
	return c, nil
}

// AdmissionReplayGuard is the worker-side single-use check for the reliable
// ENet admission handshake. Call Tick during the worker maintenance loop.
type AdmissionReplayGuard struct {
	mu   sync.Mutex
	used map[string]time.Time
}

func NewAdmissionReplayGuard() *AdmissionReplayGuard {
	return &AdmissionReplayGuard{used: make(map[string]time.Time)}
}
func (g *AdmissionReplayGuard) Consume(key []byte, token, roomID, workerID string, now time.Time) (AdmissionClaims, error) {
	c, err := ValidateWorkerAdmission(key, token, roomID, workerID, now)
	if err != nil {
		return c, err
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	for nonce, expiry := range g.used {
		if !expiry.After(now) {
			delete(g.used, nonce)
		}
	}
	if _, exists := g.used[c.Nonce]; exists {
		return c, errors.New("admission token already used")
	}
	g.used[c.Nonce] = time.Unix(c.ExpiresUnix, 0)
	return c, nil
}
func (g *AdmissionReplayGuard) Tick(now time.Time) {
	g.mu.Lock()
	defer g.mu.Unlock()
	for nonce, expiry := range g.used {
		if !expiry.After(now) {
			delete(g.used, nonce)
		}
	}
}
func (p *Platform) ConsumeAdmissionToken(token string, now time.Time) (AdmissionClaims, error) {
	c, err := ValidateAdmissionToken(p.cfg.AdmissionKey, token, now)
	if err != nil {
		return c, err
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if _, used := p.usedNonces[c.Nonce]; used {
		return c, errors.New("admission token already used")
	}
	p.usedNonces[c.Nonce] = time.Unix(c.ExpiresUnix, 0)
	return c, nil
}

func writeJSON(w http.ResponseWriter, status int, v interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}
func writeError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]string{"error": msg})
}
func decode(w http.ResponseWriter, r *http.Request, out interface{}) bool {
	r.Body = http.MaxBytesReader(w, r.Body, maxRequestBytes)
	defer r.Body.Close()
	d := json.NewDecoder(r.Body)
	d.DisallowUnknownFields()
	if d.Decode(out) != nil || d.Decode(&struct{}{}) != io.EOF {
		writeError(w, http.StatusBadRequest, "invalid JSON request")
		return false
	}
	return true
}

func (p *Platform) authenticated(w http.ResponseWriter, r *http.Request) (string, bool) {
	t := strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer ")
	if t == "" {
		writeError(w, http.StatusUnauthorized, "missing access token")
		return "", false
	}
	now := p.Now()
	p.mu.Lock()
	s, ok := p.sessions[t]
	if ok && s.Expires.After(now) {
		s.Expires = now.Add(sessionLifetime)
		p.sessions[t] = s
	}
	p.mu.Unlock()
	if !ok || !s.Expires.After(now) {
		writeError(w, http.StatusUnauthorized, "invalid access token")
		return "", false
	}
	return s.PlayerID, true
}

func bearer(r *http.Request) string {
	return strings.TrimSpace(strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer "))
}

// sessionHandler is the clean multiplayer exit boundary. It is idempotent so
// the native UI can time out locally without leaving a usable bearer behind.
func (p *Platform) sessionHandler(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodDelete {
		writeError(w, http.StatusMethodNotAllowed, "DELETE required")
		return
	}
	token := bearer(r)
	if token == "" {
		writeJSON(w, http.StatusOK, map[string]bool{"closed": true})
		return
	}
	p.mu.Lock()
	s, ok := p.sessions[token]
	if ok {
		delete(p.sessions, token)
		if p.sessionByPlayer[s.PlayerID] == token {
			delete(p.sessionByPlayer, s.PlayerID)
		}
	}
	if !ok {
		p.mu.Unlock()
		writeJSON(w, http.StatusOK, map[string]bool{"closed": true})
		return
	}
	delete(p.queued, s.PlayerID)
	if partyID := p.partyByPlayer[s.PlayerID]; partyID != "" {
		p.leavePartyLocked(s.PlayerID)
	}
	toRelease := make([]string, 0)
	for id, room := range p.rooms {
		if !room.Players[s.PlayerID] {
			continue
		}
		delete(room.Players, s.PlayerID)
		delete(room.Reservations, s.PlayerID)
		delete(room.Admitted, s.PlayerID)
		delete(room.AdmissionTokens, s.PlayerID)
		delete(room.AdmissionNonces, s.PlayerID)
		delete(room.LobbyReady, s.PlayerID)
		delete(room.Votes, s.PlayerID)
		if p.playerRoom[s.PlayerID] == id {
			delete(p.playerRoom, s.PlayerID)
		}
		if room.Owner == s.PlayerID {
			for candidate := range room.Players {
				room.Owner = candidate
				break
			}
		}
		if len(room.Players) == 0 {
			delete(p.rooms, id)
			toRelease = append(toRelease, id)
		}
	}
	p.mu.Unlock()
	for _, id := range toRelease {
		if p.cfg.Workers != nil {
			_ = p.cfg.Workers.Release(r.Context(), id)
		}
	}
	writeJSON(w, http.StatusOK, map[string]bool{"closed": true})
}

func (p *Platform) auth(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "POST required")
		return
	}
	if p.cfg.Verifier == nil {
		writeError(w, http.StatusServiceUnavailable, "Steam ticket verification is not configured")
		return
	}
	var q struct {
		Ticket  string `json:"ticket"`
		SteamID string `json:"steam_id"`
	}
	if !decode(w, r, &q) {
		return
	}
	ticket, err := hex.DecodeString(q.Ticket)
	if err != nil || len(ticket) == 0 || len(ticket) > 8192 || q.SteamID == "" || len(q.SteamID) > 32 {
		writeError(w, http.StatusBadRequest, "invalid Steam ticket")
		return
	}
	digest := fmt.Sprintf("%x", sha256.Sum256(ticket))
	p.mu.Lock()
	if len(p.sessions) >= 4096 || p.usedTickets[digest].After(p.Now()) {
		p.mu.Unlock()
		writeError(w, http.StatusTooManyRequests, "ticket already used or authentication capacity reached")
		return
	}
	if p.failedTickets[digest].After(p.Now()) {
		p.mu.Unlock()
		writeError(w, http.StatusUnauthorized, "Steam ticket rejected")
		return
	}
	p.usedTickets[digest] = p.Now().Add(15 * time.Minute)
	p.mu.Unlock()
	select {
	case p.authInflight <- struct{}{}:
	default:
		p.mu.Lock()
		delete(p.usedTickets, digest)
		p.mu.Unlock()
		writeError(w, http.StatusTooManyRequests, "authentication busy")
		return
	}
	defer func() { <-p.authInflight }()
	ctx, cancel := context.WithTimeout(r.Context(), 12*time.Second)
	defer cancel()
	id, err := p.cfg.Verifier.Verify(ctx, ticket, q.SteamID)
	if err != nil || id == "" || id != q.SteamID {
		if err != nil {
			log.Printf("RunwayMP Steam ticket verification failed: %s", verifierDiagnostic(err))
		} else {
			log.Printf("RunwayMP Steam ticket verification failed: verification_identity_mismatch")
		}
		p.mu.Lock()
		delete(p.usedTickets, digest)
		if len(p.failedTickets) < 4096 {
			p.failedTickets[digest] = p.Now().Add(failedTicketTTL)
		}
		p.mu.Unlock()
		writeError(w, http.StatusUnauthorized, "Steam ticket rejected")
		return
	}
	token := randomID("at_")
	p.mu.Lock()
	if previous := p.sessionByPlayer[id]; previous != "" {
		delete(p.sessions, previous)
	}
	p.sessions[token] = session{PlayerID: id, Expires: p.Now().Add(sessionLifetime)}
	p.sessionByPlayer[id] = token
	p.mu.Unlock()
	writeJSON(w, http.StatusOK, map[string]interface{}{"access_token": token, "player_id": id, "expires_in": 900})
}

type verifierDiagnosticError interface {
	Diagnostic() string
}

var steamVerifierCodeDiagnostic = regexp.MustCompile(`^ticket_(begin|response)_([0-9]{1,3})$`)

func verifierDiagnostic(err error) string {
	var diagnostic verifierDiagnosticError
	if !errors.As(err, &diagnostic) {
		return "verification_failed"
	}
	switch diagnostic.Diagnostic() {
	case "runtime_unavailable", "runtime_initialization_failed", "runtime_interface_mismatch", "runtime_app_id_mismatch", "login_failed",
		"ticket_begin_rejected", "ticket_callback_failed", "ticket_timeout", "ticket_rejected",
		"helper_rejected", "protocol_output_too_large", "protocol_successful_response_with_failed_exit",
		"protocol_identity_mismatch", "helper_exit_without_valid_response", "protocol_invalid_response",
		"context_deadline_exceeded", "context_canceled":
		return diagnostic.Diagnostic()
	default:
		if matches := steamVerifierCodeDiagnostic.FindStringSubmatch(diagnostic.Diagnostic()); len(matches) == 3 {
			if code, err := strconv.Atoi(matches[2]); err == nil && code <= 127 {
				return diagnostic.Diagnostic()
			}
		}
		return "verification_failed"
	}
}

// me is the polling endpoint for the native UI.  It only ever returns an
// admission credential for the requesting player, never its party members.
func (p *Platform) me(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, http.StatusMethodNotAllowed, "GET required")
		return
	}
	player, ok := p.authenticated(w, r)
	if !ok {
		return
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	result := map[string]interface{}{"player_id": player}
	if id := p.partyByPlayer[player]; id != "" && p.parties[id] != nil {
		result["party"] = partyView(p.parties[id])
	}
	for _, room := range p.rooms {
		if room.Players[player] {
			for key, value := range p.ownRoomView(room, player) {
				result[key] = value
			}
			break
		}
	}
	writeJSON(w, http.StatusOK, result)
}

func (p *Platform) catalog(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, 405, "GET required")
		return
	}
	p.mu.Lock()
	out := make([]MapRevision, 0, len(p.maps))
	for _, m := range p.maps {
		out = append(out, cloneMap(m))
	}
	p.mu.Unlock()
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	writeJSON(w, 200, map[string]interface{}{"region": p.cfg.Region, "maps": out})
}
func (p *Platform) directory(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, 405, "GET required")
		return
	}
	p.mu.Lock()
	out := make([]RoomSnapshot, 0, len(p.rooms))
	for _, r := range p.rooms {
		if r.Settings.Public {
			out = append(out, roomView(r))
		}
	}
	p.mu.Unlock()
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	writeJSON(w, 200, map[string]interface{}{"region": p.cfg.Region, "rooms": out})
}

type RoomSnapshot struct {
	ID              string           `json:"id"`
	Name            string           `json:"name"`
	Public          bool             `json:"public"`
	Mode            string           `json:"mode"`
	Players         int              `json:"players"`
	Capacity        int              `json:"capacity"`
	Worker          WorkerAssignment `json:"worker"`
	Phase           string           `json:"phase"`
	RoundGeneration uint64           `json:"round_generation"`
	Playlist        []MapRevision    `json:"playlist"`
}

func roomView(r *room) RoomSnapshot {
	return RoomSnapshot{ID: r.ID, Name: r.Settings.Name, Public: r.Settings.Public, Mode: r.Settings.Mode, Players: len(r.Players), Capacity: maxPlayersPerRoom, Worker: r.Worker, Phase: r.Snapshot.Phase, RoundGeneration: r.Snapshot.RoundGeneration, Playlist: append([]MapRevision(nil), r.Settings.Playlist...)}
}

func (p *Platform) partiesHandler(w http.ResponseWriter, r *http.Request) {
	player, ok := p.authenticated(w, r)
	if !ok {
		return
	}
	path := strings.TrimPrefix(r.URL.Path, "/v1/parties")
	if r.Method == http.MethodPost && path == "" {
		p.mu.Lock()
		defer p.mu.Unlock()
		if _, exists := p.partyByPlayer[player]; exists {
			writeError(w, 409, "already in a party")
			return
		}
		x := &party{ID: randomID("party_"), Leader: player, Code: randomCode(), Players: map[string]bool{player: true}, Ready: map[string]bool{player: true}}
		p.parties[x.ID] = x
		p.partyByPlayer[player] = x.ID
		writeJSON(w, 201, partyView(x))
		return
	}
	if r.Method == http.MethodPost && path == "/join" {
		var q struct {
			Code string `json:"code"`
		}
		if !decode(w, r, &q) {
			return
		}
		p.mu.Lock()
		defer p.mu.Unlock()
		if _, yes := p.partyByPlayer[player]; yes {
			writeError(w, 409, "already in a party")
			return
		}
		for _, x := range p.parties {
			if x.Code == strings.ToUpper(q.Code) {
				if len(x.Players) >= maxPartySize {
					writeError(w, 409, "party full")
					return
				}
				x.Players[player] = true
				x.Ready[player] = false
				p.partyByPlayer[player] = x.ID
				writeJSON(w, 200, partyView(x))
				return
			}
		}
		writeError(w, 404, "party not found")
		return
	}
	if r.Method == http.MethodDelete && path == "/leave" {
		p.leaveParty(player)
		writeJSON(w, 200, map[string]bool{"left": true})
		return
	}
	if r.Method == http.MethodPost && path == "/ready" {
		var q struct {
			Ready bool `json:"ready"`
		}
		if !decode(w, r, &q) {
			return
		}
		p.mu.Lock()
		id := p.partyByPlayer[player]
		x := p.parties[id]
		if x == nil {
			p.mu.Unlock()
			writeError(w, 404, "party not found")
			return
		}
		x.Ready[player] = q.Ready
		p.mu.Unlock()
		writeJSON(w, 200, partyView(x))
		return
	}
	writeError(w, 404, "unknown party route")
}
func partyView(x *party) map[string]interface{} {
	players := make([]string, 0, len(x.Players))
	for id := range x.Players {
		players = append(players, id)
	}
	sort.Strings(players)
	return map[string]interface{}{"id": x.ID, "leader": x.Leader, "invite_code": x.Code, "players": players, "ready": x.Ready, "capacity": maxPartySize}
}
func (p *Platform) leaveParty(player string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.leavePartyLocked(player)
}
func (p *Platform) leavePartyLocked(player string) {
	id := p.partyByPlayer[player]
	x := p.parties[id]
	if x == nil {
		return
	}
	delete(x.Players, player)
	delete(x.Ready, player)
	delete(p.partyByPlayer, player)
	if len(x.Players) == 0 {
		delete(p.parties, id)
		return
	}
	if x.Leader == player {
		for n := range x.Players {
			x.Leader = n
			break
		}
	}
}

func (p *Platform) queueHandler(w http.ResponseWriter, r *http.Request) {
	player, ok := p.authenticated(w, r)
	if !ok {
		return
	}
	if r.Method == http.MethodGet {
		p.me(w, r)
		return
	}
	if r.Method == http.MethodDelete {
		p.mu.Lock()
		delete(p.queued, player)
		p.mu.Unlock()
		writeJSON(w, 200, map[string]bool{"cancelled": true})
		return
	}
	if r.Method != http.MethodPost {
		writeError(w, 405, "POST or DELETE required")
		return
	}
	var q struct {
		Mode string `json:"mode"`
	}
	if !decode(w, r, &q) {
		return
	}
	if q.Mode == "" {
		q.Mode = "retry"
	}
	if q.Mode != "retry" && q.Mode != "one_life" {
		writeError(w, 400, "invalid mode")
		return
	}
	p.matchmake(w, r.Context(), player, q.Mode)
}

func (p *Platform) partyPlayersLocked(player string) ([]string, string, error) {
	id := p.partyByPlayer[player]
	if id == "" {
		return []string{player}, "", nil
	}
	x := p.parties[id]
	if x == nil {
		return nil, "", errors.New("party missing")
	}
	if x.Leader != player {
		return nil, "", errors.New("only party leader can queue")
	}
	for member := range x.Players {
		if !x.Ready[member] {
			return nil, "", errors.New("all party members must be ready")
		}
	}
	a := make([]string, 0, len(x.Players))
	for n := range x.Players {
		a = append(a, n)
	}
	return a, id, nil
}
func (p *Platform) matchmake(w http.ResponseWriter, ctx context.Context, player, mode string) {
	p.mu.Lock()
	people, pid, err := p.partyPlayersLocked(player)
	if err == nil {
		for _, member := range people {
			if p.playerRoom[member] != "" {
				err = errors.New("party member is already assigned to a room")
				break
			}
		}
	}
	if err == nil {
		for _, r := range p.rooms {
			if r.Settings.Public && r.Settings.Mode == mode && len(r.Players)+len(people) <= maxPlayersPerRoom && (r.Snapshot.Phase == PhaseWaiting || r.Snapshot.Phase == PhaseLoading) {
				for _, n := range people {
					r.Players[n] = true
					p.playerRoom[n] = r.ID
					r.Reservations[n] = p.Now().Add(60 * time.Second)
				}
				p.mu.Unlock()
				writeJSON(w, 200, p.admitFor(r, player))
				return
			}
		}
		if len(p.rooms) >= p.cfg.MaxRooms {
			for _, n := range people {
				p.queued[n] = queueEntry{PartyID: pid, PlayerID: n, Added: p.Now()}
			}
			p.mu.Unlock()
			writeJSON(w, 202, map[string]string{"status": "queued"})
			return
		}
	}
	p.mu.Unlock()
	if err != nil {
		writeError(w, 403, err.Error())
		return
	}
	p.mu.Lock()
	var selected MapRevision
	for _, candidate := range p.maps {
		for _, supported := range candidate.Modes {
			if supported == mode {
				selected = cloneMap(candidate)
				break
			}
		}
		if selected.ID != "" {
			break
		}
	}
	p.mu.Unlock()
	if selected.ID == "" {
		writeError(w, 503, "no approved map is available for this mode")
		return
	}
	settings := RoomSettings{Name: "Public race", Custom: false, Public: true, Mode: mode, Playlist: []MapRevision{selected}}
	r, err := p.createRoom(ctx, player, settings, people)
	if err != nil {
		writeError(w, 503, err.Error())
		return
	}
	writeJSON(w, 201, p.admitFor(r, player))
}

func (p *Platform) roomsHandler(w http.ResponseWriter, r *http.Request) {
	player, ok := p.authenticated(w, r)
	if !ok {
		return
	}
	trim := strings.TrimPrefix(r.URL.Path, "/v1/rooms/")
	if r.URL.Path == "/v1/rooms" && r.Method == http.MethodPost {
		p.createRoomHTTP(w, r, player)
		return
	}
	if r.URL.Path == "/v1/rooms/join-code" && r.Method == http.MethodPost {
		p.joinRoomCode(w, r, player)
		return
	}
	bits := strings.Split(trim, "/")
	if len(bits) == 0 || bits[0] == "" {
		writeError(w, 404, "room not found")
		return
	}
	id := bits[0]
	action := ""
	if len(bits) > 1 {
		action = bits[1]
	}
	if r.Method == http.MethodGet && action == "" {
		p.getRoom(w, id, player)
		return
	}
	switch action {
	case "join":
		p.joinRoom(w, r, player, id, false)
	case "reconnect":
		p.reconnectRoom(w, r, player, id)
	case "settings":
		p.changeSettings(w, r, player, id)
	case "start":
		p.commandRoom(w, r, player, id, "start")
	case "ready":
		p.commandRoom(w, r, player, id, "ready")
	case "leave":
		if r.Method == http.MethodDelete {
			p.leaveRoom(w, r.Context(), player, id)
			return
		}
		fallthrough
	case "suggest":
		p.commandRoom(w, r, player, id, "suggest")
	case "vote":
		p.vote(w, r, player, id)
	default:
		writeError(w, 404, "unknown room route")
	}
}

func (p *Platform) createRoomHTTP(w http.ResponseWriter, r *http.Request, player string) {
	var q struct {
		Name     string `json:"name"`
		Public   bool   `json:"public"`
		Mode     string `json:"mode"`
		Playlist []struct {
			ID       string `json:"id"`
			Revision string `json:"revision"`
		} `json:"playlist"`
	}
	if !decode(w, r, &q) {
		return
	}
	if q.Mode == "" {
		q.Mode = "retry"
	}
	if q.Mode != "retry" && q.Mode != "one_life" {
		writeError(w, 400, "invalid mode")
		return
	}
	maps := make([]MapRevision, 0, len(q.Playlist))
	for _, ref := range q.Playlist {
		m, yes := p.mapFor(ref.ID, ref.Revision, q.Mode)
		if !yes {
			writeError(w, 400, "playlist contains unapproved map")
			return
		}
		maps = append(maps, m)
	}
	if len(maps) == 0 {
		writeError(w, 400, "playlist is required")
		return
	}
	q.Name = strings.TrimSpace(q.Name)
	if len(q.Name) == 0 {
		q.Name = "Custom match"
	}
	if len(q.Name) > 80 {
		writeError(w, 400, "room name is too long")
		return
	}
	room, err := p.createRoom(r.Context(), player, RoomSettings{Name: q.Name, Custom: true, Public: q.Public, Mode: q.Mode, Playlist: maps}, []string{player})
	if err != nil {
		writeError(w, 503, err.Error())
		return
	}
	p.mu.Lock()
	view := p.ownRoomView(room, player)
	p.mu.Unlock()
	writeJSON(w, 201, view)
}

func (p *Platform) ownRoomView(r *room, player string) map[string]interface{} {
	members := make([]map[string]interface{}, 0, len(r.Players))
	for id := range r.Players {
		members = append(members, map[string]interface{}{"player_id": id, "lobby_ready": r.LobbyReady[id], "admitted": r.Admitted[id]})
	}
	sort.Slice(members, func(i, j int) bool { return members[i]["player_id"].(string) < members[j]["player_id"].(string) })
	v := map[string]interface{}{"room": roomView(r), "owner_id": r.Owner, "join_code": r.InviteCode, "members": members, "can_start": r.Owner == player && r.Snapshot.Phase == PhaseWaiting && roomReadyToStart(r), "own_ready": r.LobbyReady[player]}
	if token := p.issueAdmissionLocked(r, player); token != "" {
		v["admission_token"] = token
	}
	return v
}
func admittedCount(r *room) int {
	n := 0
	for _, admitted := range r.Admitted {
		if admitted {
			n++
		}
	}
	return n
}

// roomReadyToStart is the master-side lobby preflight. The worker remains the
// authority for in-game ready packets, but Start must not be offered until all
// current members reached that worker and opted in through the lobby.
func roomReadyToStart(r *room) bool {
	if len(r.Players) == 0 {
		return false
	}
	for player := range r.Players {
		if !r.Admitted[player] || !r.LobbyReady[player] {
			return false
		}
	}
	return true
}

func (p *Platform) joinRoomCode(w http.ResponseWriter, r *http.Request, player string) {
	var q struct {
		Code string `json:"code"`
	}
	if !decode(w, r, &q) {
		return
	}
	p.mu.Lock()
	var id string
	for roomID, room := range p.rooms {
		if strings.EqualFold(room.InviteCode, strings.TrimSpace(q.Code)) {
			id = roomID
			break
		}
	}
	p.mu.Unlock()
	if id == "" {
		writeError(w, http.StatusNotFound, "room not found")
		return
	}
	p.joinRoom(w, r, player, id, true)
}

func (p *Platform) joinRoom(w http.ResponseWriter, r *http.Request, player, id string, usingInviteCode bool) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "POST required")
		return
	}
	p.mu.Lock()
	room := p.rooms[id]
	if room == nil {
		p.mu.Unlock()
		writeError(w, http.StatusNotFound, "room not found")
		return
	}
	if !room.Settings.Public && !room.Players[player] && !usingInviteCode {
		p.mu.Unlock()
		writeError(w, http.StatusNotFound, "room not found")
		return
	}
	if room.Snapshot.Phase != PhaseWaiting && room.Snapshot.Phase != PhaseLoading && room.Snapshot.Phase != PhaseRacing {
		p.mu.Unlock()
		writeError(w, http.StatusConflict, "round already in progress")
		return
	}
	people, _, err := p.partyPlayersLocked(player)
	if err != nil {
		p.mu.Unlock()
		writeError(w, http.StatusForbidden, err.Error())
		return
	}
	if len(room.Players)+len(people) > maxPlayersPerRoom {
		p.mu.Unlock()
		writeError(w, http.StatusConflict, "room is full")
		return
	}
	for _, member := range people {
		if current := p.playerRoom[member]; current != "" && current != id {
			p.mu.Unlock()
			writeError(w, 409, "party member is already assigned to a room")
			return
		}
	}
	for _, member := range people {
		room.Players[member] = true
		p.playerRoom[member] = id
		room.Reservations[member] = p.Now().Add(60 * time.Second)
	}
	p.mu.Unlock()
	writeJSON(w, http.StatusOK, p.admitFor(room, player))
}

// reconnect issues one replacement admission credential for an existing room
// member. It is explicit so polling cannot create a reconnect storm.
func (p *Platform) reconnectRoom(w http.ResponseWriter, r *http.Request, player, id string) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "POST required")
		return
	}
	p.mu.Lock()
	room := p.rooms[id]
	if room == nil || !room.Players[player] {
		p.mu.Unlock()
		writeError(w, http.StatusNotFound, "room membership not found")
		return
	}
	if room.Snapshot.Phase != PhaseWaiting && room.Snapshot.Phase != PhaseLoading && room.Snapshot.Phase != PhaseRacing && room.Snapshot.Phase != PhaseResults {
		p.mu.Unlock()
		writeError(w, http.StatusConflict, "room is rotating maps")
		return
	}
	// The worker retains the Steam identity and round state. A replacement token
	// has one short reservation and invalidates any unused prior credential.
	room.Admitted[player] = false
	room.Reservations[player] = p.Now().Add(60 * time.Second)
	delete(room.AdmissionTokens, player)
	delete(room.AdmissionNonces, player)
	view := p.ownRoomView(room, player)
	p.mu.Unlock()
	writeJSON(w, http.StatusOK, view)
}
func (p *Platform) createRoom(ctx context.Context, owner string, settings RoomSettings, players []string) (*room, error) {
	if p.cfg.Workers == nil {
		return nil, errors.New("worker allocation is not configured")
	}
	if len(p.cfg.AdmissionKey) < 32 {
		return nil, errors.New("admission signing is not configured")
	}
	p.mu.Lock()
	if len(p.rooms)+p.pendingRooms >= p.cfg.MaxRooms {
		p.mu.Unlock()
		return nil, errors.New("room capacity reached")
	}
	id := randomID("room_")
	for _, player := range players {
		if p.playerRoom[player] != "" {
			p.mu.Unlock()
			return nil, errors.New("player is already assigned to a room")
		}
	}
	p.pendingRooms++
	for _, player := range players {
		p.playerRoom[player] = id
	}
	p.mu.Unlock()
	a, err := p.cfg.Workers.Allocate(ctx, id, settings)
	if err != nil {
		p.mu.Lock()
		p.pendingRooms--
		for _, player := range players {
			if p.playerRoom[player] == id {
				delete(p.playerRoom, player)
			}
		}
		p.mu.Unlock()
		return nil, fmt.Errorf("allocate match worker: %w", err)
	}
	p.mu.Lock()
	p.pendingRooms--
	if len(p.rooms) >= p.cfg.MaxRooms {
		for _, player := range players {
			if p.playerRoom[player] == id {
				delete(p.playerRoom, player)
			}
		}
		go p.cfg.Workers.Release(context.Background(), id)
		return nil, errors.New("room capacity reached")
	}
	x := &room{ID: id, Owner: owner, InviteCode: randomCode(), Settings: settings, Players: map[string]bool{}, Reservations: map[string]time.Time{}, Admitted: map[string]bool{}, AdmissionTokens: map[string]string{}, AdmissionNonces: map[string]string{}, LobbyReady: map[string]bool{}, Votes: map[string]string{}, Worker: a, Created: p.Now(), Snapshot: WorkerSnapshot{Phase: PhaseWaiting}}
	for _, n := range players {
		x.Players[n] = true
		x.Reservations[n] = p.Now().Add(60 * time.Second)
	}
	p.rooms[id] = x
	if committer, ok := p.cfg.Workers.(WorkerCommitter); ok {
		if err := committer.Commit(id); err != nil {
			delete(p.rooms, id)
			for _, player := range players {
				if p.playerRoom[player] == id {
					delete(p.playerRoom, player)
				}
			}
			p.mu.Unlock()
			_ = p.cfg.Workers.Release(context.Background(), id)
			return nil, fmt.Errorf("publish match worker: %w", err)
		}
	}
	p.mu.Unlock()
	return x, nil
}
func (p *Platform) getRoom(w http.ResponseWriter, id, player string) {
	p.mu.Lock()
	x := p.rooms[id]
	if x == nil || (!x.Settings.Public && !x.Players[player]) {
		p.mu.Unlock()
		writeError(w, 404, "room not found")
		return
	}
	v := roomView(x)
	p.mu.Unlock()
	writeJSON(w, 200, v)
}
func (p *Platform) changeSettings(w http.ResponseWriter, r *http.Request, player, id string) {
	if r.Method != http.MethodPut {
		writeError(w, 405, "PUT required")
		return
	}
	var q struct {
		Name     string                          `json:"name"`
		Public   bool                            `json:"public"`
		Mode     string                          `json:"mode"`
		Playlist []struct{ ID, Revision string } `json:"playlist"`
	}
	if !decode(w, r, &q) {
		return
	}
	p.mu.Lock()
	x := p.rooms[id]
	if x == nil {
		p.mu.Unlock()
		writeError(w, 404, "room not found")
		return
	}
	if !x.Settings.Custom || x.Owner != player {
		p.mu.Unlock()
		writeError(w, 403, "room owner required")
		return
	}
	if x.Snapshot.Phase != PhaseWaiting && x.Snapshot.Phase != PhaseResults {
		p.mu.Unlock()
		writeError(w, 409, "settings locked during a round")
		return
	}
	p.mu.Unlock()
	if q.Mode != "retry" && q.Mode != "one_life" {
		writeError(w, 400, "invalid mode")
		return
	}
	maps := []MapRevision{}
	for _, ref := range q.Playlist {
		m, yes := p.mapFor(ref.ID, ref.Revision, q.Mode)
		if !yes {
			writeError(w, 400, "playlist contains unapproved map")
			return
		}
		maps = append(maps, m)
	}
	if len(maps) == 0 {
		writeError(w, 400, "playlist required")
		return
	}
	q.Name = strings.TrimSpace(q.Name)
	if len(q.Name) == 0 || len(q.Name) > 80 {
		writeError(w, 400, "invalid room name")
		return
	}
	settings := RoomSettings{Name: q.Name, Custom: true, Public: q.Public, Mode: q.Mode, Playlist: maps}
	p.mu.Lock()
	x = p.rooms[id]
	if x == nil {
		p.mu.Unlock()
		writeError(w, 404, "room not found")
		return
	}
	if x.Owner != player {
		p.mu.Unlock()
		writeError(w, 403, "room owner required")
		return
	}
	if x.Snapshot.Phase != PhaseWaiting && x.Snapshot.Phase != PhaseResults {
		p.mu.Unlock()
		writeError(w, 409, "settings locked during a round")
		return
	}
	p.mu.Unlock()
	if commander, ok := p.cfg.Workers.(WorkerCommander); ok {
		if err := commander.Command(r.Context(), id, WorkerCommand{Kind: "settings", Settings: &settings}); err != nil {
			writeError(w, http.StatusServiceUnavailable, "worker settings update failed")
			return
		}
	}
	p.mu.Lock()
	x = p.rooms[id]
	if x == nil || x.Owner != player || (x.Snapshot.Phase != PhaseWaiting && x.Snapshot.Phase != PhaseResults) {
		p.mu.Unlock()
		writeError(w, http.StatusConflict, "room changed while applying settings")
		return
	}
	x.Settings = settings
	view := roomView(x)
	p.mu.Unlock()
	writeJSON(w, 200, view)
}
func (p *Platform) commandRoom(w http.ResponseWriter, r *http.Request, player, id, typ string) {
	if r.Method != http.MethodPost {
		writeError(w, 405, "POST required")
		return
	}
	readyValue := false
	if typ == "ready" {
		var q struct {
			Ready bool `json:"ready"`
		}
		if !decode(w, r, &q) {
			return
		}
		readyValue = q.Ready
	}
	p.mu.Lock()
	x := p.rooms[id]
	if x == nil || !x.Players[player] {
		p.mu.Unlock()
		writeError(w, 404, "room not found")
		return
	}
	if typ == "start" && (!x.Settings.Custom || x.Owner != player) {
		p.mu.Unlock()
		writeError(w, 403, "room owner required")
		return
	}
	if typ == "start" && !roomReadyToStart(x) {
		p.mu.Unlock()
		writeError(w, 409, "all room members must join and be ready")
		return
	}
	if typ == "ready" {
		x.LobbyReady[player] = readyValue
		p.mu.Unlock()
		if !readyValue {
			if commander, ok := p.cfg.Workers.(WorkerCommander); ok {
				if err := commander.Command(r.Context(), id, WorkerCommand{Kind: "cancel_start", PlayerID: player}); err != nil {
					writeError(w, http.StatusServiceUnavailable, "worker start cancellation failed")
					return
				}
			}
		}
		writeJSON(w, http.StatusAccepted, map[string]string{"status": "lobby_ready"})
		return
	}
	settings := x.Settings
	p.mu.Unlock()
	c, yes := p.cfg.Workers.(WorkerCommander)
	if !yes {
		writeError(w, 501, "worker commands are not configured")
		return
	}
	cmd := WorkerCommand{Kind: typ, PlayerID: player}
	if typ == "start" {
		cmd.Settings = &settings
	}
	if err := c.Command(r.Context(), id, cmd); err != nil {
		writeError(w, 503, "worker command failed")
		return
	}
	writeJSON(w, 202, map[string]string{"status": "accepted"})
}
func (p *Platform) vote(w http.ResponseWriter, r *http.Request, player, id string) {
	if r.Method != http.MethodPost {
		writeError(w, 405, "POST required")
		return
	}
	var q struct{ ID, Revision string }
	if !decode(w, r, &q) {
		return
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	x := p.rooms[id]
	if x == nil || !x.Players[player] {
		writeError(w, 404, "room not found")
		return
	}
	if x.Snapshot.Phase != PhaseResults {
		writeError(w, 409, "voting is not open")
		return
	}
	allowed := false
	for _, m := range x.Settings.Playlist {
		if m.ID == q.ID && m.Revision == q.Revision {
			allowed = true
		}
	}
	if !allowed {
		writeError(w, 400, "map is not in this room playlist")
		return
	}
	x.Votes[player] = mapKey(q.ID, q.Revision)
	writeJSON(w, 200, map[string]string{"status": "recorded"})
}
func (p *Platform) leaveRoom(w http.ResponseWriter, ctx context.Context, player, id string) {
	p.mu.Lock()
	x := p.rooms[id]
	if x == nil || !x.Players[player] {
		p.mu.Unlock()
		writeError(w, 404, "room not found")
		return
	}
	delete(x.Players, player)
	delete(x.Reservations, player)
	delete(x.Admitted, player)
	delete(x.AdmissionTokens, player)
	delete(x.AdmissionNonces, player)
	delete(x.LobbyReady, player)
	delete(x.Votes, player)
	if p.playerRoom[player] == id {
		delete(p.playerRoom, player)
	}
	if x.Owner == player {
		for candidate := range x.Players {
			x.Owner = candidate
			break
		}
	}
	empty := len(x.Players) == 0
	if empty {
		delete(p.rooms, id)
	}
	p.mu.Unlock()
	if empty && p.cfg.Workers != nil {
		_ = p.cfg.Workers.Release(ctx, id)
	} else if commander, ok := p.cfg.Workers.(WorkerCommander); ok {
		// A pending manual start must not survive a member leaving the room.
		// The ENet disconnect removes the player separately.
		_ = commander.Command(ctx, id, WorkerCommand{Kind: "leave", PlayerID: player})
	}
	writeJSON(w, 200, map[string]bool{"left": true})
}
func (p *Platform) issueAdmissionLocked(r *room, player string) string {
	if r.Admitted[player] {
		return ""
	}
	if token := r.AdmissionTokens[player]; token != "" {
		return token
	}
	expires := p.Now().Add(60 * time.Second)
	if reserved, ok := r.Reservations[player]; ok {
		expires = reserved
	}
	c := AdmissionClaims{PlayerID: player, RoomID: r.ID, WorkerID: r.Worker.InstanceID, Nonce: randomID("n_"), ExpiresUnix: expires.Unix()}
	t, _ := IssueAdmissionToken(p.cfg.AdmissionKey, c)
	r.AdmissionTokens[player] = t
	r.AdmissionNonces[player] = c.Nonce
	return t
}

func (p *Platform) admitFor(r *room, player string) map[string]interface{} {
	p.mu.Lock()
	defer p.mu.Unlock()
	return map[string]interface{}{"room": roomView(r), "admission_token": p.issueAdmissionLocked(r, player)}
}
