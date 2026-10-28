package platform

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
)

type testVerifier struct{}

func (testVerifier) Verify(_ context.Context, _ []byte, id string) (string, error) { return id, nil }

type diagnosticVerifierError string

func (e diagnosticVerifierError) Error() string      { return string(e) }
func (e diagnosticVerifierError) Diagnostic() string { return string(e) }

type blockingVerifier struct {
	started chan struct{}
	release chan struct{}
}

func (v *blockingVerifier) Verify(ctx context.Context, _ []byte, id string) (string, error) {
	select {
	case v.started <- struct{}{}:
	case <-ctx.Done():
		return "", ctx.Err()
	}
	select {
	case <-v.release:
		return id, nil
	case <-ctx.Done():
		return "", ctx.Err()
	}
}

type testWorkers struct {
	mu        sync.Mutex
	allocated int
}

func (w *testWorkers) Allocate(_ context.Context, id string, _ RoomSettings) (WorkerAssignment, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.allocated++
	return WorkerAssignment{Endpoint: "127.0.0.1:7777", IP: "127.0.0.1", Port: 7777, InstanceID: id + "-worker"}, nil
}
func (w *testWorkers) Release(context.Context, string) error { return nil }

type managedTestWorkers struct {
	mu       sync.Mutex
	commands []WorkerCommand
	released []string
}

func (w *managedTestWorkers) Allocate(_ context.Context, id string, _ RoomSettings) (WorkerAssignment, error) {
	return WorkerAssignment{Endpoint: "127.0.0.1:7777", IP: "127.0.0.1", Port: 7777, InstanceID: id + "-worker"}, nil
}
func (w *managedTestWorkers) Release(_ context.Context, id string) error {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.released = append(w.released, id)
	return nil
}
func (w *managedTestWorkers) Command(_ context.Context, _ string, command WorkerCommand) error {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.commands = append(w.commands, command)
	return nil
}
func (w *managedTestWorkers) commandsOf(kind string) int {
	w.mu.Lock()
	defer w.mu.Unlock()
	n := 0
	for _, command := range w.commands {
		if command.Kind == kind {
			n++
		}
	}
	return n
}

func testPlatform(now *time.Time) *Platform {
	return New(Config{Verifier: testVerifier{}, Workers: &testWorkers{}, AdmissionKey: []byte("01234567890123456789012345678901"), Now: func() time.Time { return *now }, Catalog: []MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry", "one_life"}}}})
}
func request(h http.Handler, method, path, token, body string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(method, path, strings.NewReader(body))
	r.RemoteAddr = "test"
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}
func authenticate(t *testing.T, h http.Handler, id string) string {
	t.Helper()
	w := request(h, "POST", "/v1/auth", "", `{"ticket":"`+hex.EncodeToString([]byte(id))+`","steam_id":"`+id+`"}`)
	if w.Code != 200 {
		t.Fatalf("auth=%d %s", w.Code, w.Body.String())
	}
	var v struct {
		Token string `json:"access_token"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &v); err != nil || v.Token == "" {
		t.Fatal("missing token")
	}
	return v.Token
}

func TestNilVerifierFailsClosed(t *testing.T) {
	p := New(Config{AdmissionKey: []byte("01234567890123456789012345678901")})
	w := request(p.Handler(), "POST", "/v1/auth", "", `{"ticket":"aa","steam_id":"1"}`)
	if w.Code != http.StatusServiceUnavailable {
		t.Fatalf("got %d", w.Code)
	}
}

func TestVerifierDiagnosticOnlyAcceptsKnownSafeCategories(t *testing.T) {
	if got := verifierDiagnostic(diagnosticVerifierError("ticket_callback_failed")); got != "ticket_callback_failed" {
		t.Fatalf("known diagnostic=%q", got)
	}
	if got := verifierDiagnostic(diagnosticVerifierError("runtime_app_id_mismatch")); got != "runtime_app_id_mismatch" {
		t.Fatalf("known diagnostic=%q", got)
	}
	if got := verifierDiagnostic(diagnosticVerifierError("ticket bytes: secret")); got != "verification_failed" {
		t.Fatalf("unsafe diagnostic=%q", got)
	}
	if got := verifierDiagnostic(errors.New("ticket bytes: secret")); got != "verification_failed" {
		t.Fatalf("ordinary error diagnostic=%q", got)
	}
}

func TestNativeAuthCapacityReturnsBusyWithoutRejectingQueuedTicket(t *testing.T) {
	now := time.Unix(1700000000, 0)
	verifier := &blockingVerifier{started: make(chan struct{}, 1), release: make(chan struct{})}
	p := New(Config{
		Verifier:          verifier,
		Workers:           &testWorkers{},
		AdmissionKey:      []byte("01234567890123456789012345678901"),
		MaxConcurrentAuth: 1,
		Now:               func() time.Time { return now },
	})
	h := p.Handler()
	first := httptest.NewRecorder()
	firstDone := make(chan struct{})
	go func() {
		defer close(firstDone)
		h.ServeHTTP(first, httptest.NewRequest(http.MethodPost, "/v1/auth", strings.NewReader(`{"ticket":"01","steam_id":"76561198000000000"}`)))
	}()
	select {
	case <-verifier.started:
	case <-time.After(time.Second):
		t.Fatal("first verification did not start")
	}
	secondBody := `{"ticket":"02","steam_id":"76561198000000001"}`
	if response := request(h, http.MethodPost, "/v1/auth", "", secondBody); response.Code != http.StatusTooManyRequests || !strings.Contains(response.Body.String(), "authentication busy") {
		t.Fatalf("busy response=%d %s", response.Code, response.Body.String())
	}
	close(verifier.release)
	select {
	case <-firstDone:
	case <-time.After(time.Second):
		t.Fatal("first verification did not complete")
	}
	if first.Code != http.StatusOK {
		t.Fatalf("first auth=%d %s", first.Code, first.Body.String())
	}
	if response := request(h, http.MethodPost, "/v1/auth", "", secondBody); response.Code != http.StatusOK {
		t.Fatalf("queued ticket was cached as rejected: %d %s", response.Code, response.Body.String())
	}
}
func TestPartyAllocationAndNoPeerTokenLeak(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	a := authenticate(t, h, "1")
	b := authenticate(t, h, "2")
	if w := request(h, "POST", "/v1/parties", a, `{}`); w.Code != 201 {
		t.Fatal(w.Code)
	}
	var me struct {
		Party struct {
			Code string `json:"invite_code"`
		} `json:"party"`
	}
	if err := json.Unmarshal(request(h, "GET", "/v1/me", a, "").Body.Bytes(), &me); err != nil {
		t.Fatal(err)
	}
	if w := request(h, "POST", "/v1/parties/join", b, `{"code":"`+me.Party.Code+`"}`); w.Code != 200 {
		t.Fatal(w.Code, w.Body.String())
	}
	if w := request(h, "POST", "/v1/parties/ready", b, `{"ready":true}`); w.Code != 200 {
		t.Fatal(w.Code, w.Body.String())
	}
	w := request(h, "POST", "/v1/queue", a, `{"mode":"retry"}`)
	if w.Code != 201 {
		t.Fatal(w.Code, w.Body.String())
	}
	if strings.Contains(w.Body.String(), `"2":`) {
		t.Fatalf("queue response leaked another player's admission token: %s", w.Body.String())
	}
	if !strings.Contains(w.Body.String(), "admission_token") {
		t.Fatal("missing admission token")
	}
}
func TestRoomSettingsRequireOwnerAndCatalogVote(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	a := authenticate(t, h, "1")
	b := authenticate(t, h, "2")
	created := request(h, "POST", "/v1/rooms", a, `{"name":"test","public":true,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`)
	if created.Code != 201 {
		t.Fatal(created.Code, created.Body.String())
	}
	var x struct {
		Room struct {
			ID string `json:"id"`
		} `json:"room"`
	}
	if err := json.Unmarshal(created.Body.Bytes(), &x); err != nil {
		t.Fatal(err)
	}
	if w := request(h, "POST", "/v1/rooms/"+x.Room.ID+"/join", b, `{}`); w.Code != 200 {
		t.Fatal(w.Code)
	}
	if w := request(h, "PUT", "/v1/rooms/"+x.Room.ID+"/settings", b, `{"public":true,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`); w.Code != 403 {
		t.Fatalf("settings=%d", w.Code)
	}
	if err := p.UpdateWorker(x.Room.ID, WorkerSnapshot{Phase: "results"}); err != nil {
		t.Fatal(err)
	}
	if w := request(h, "POST", "/v1/rooms/"+x.Room.ID+"/vote", b, `{"id":"unknown","revision":"1"}`); w.Code != 400 {
		t.Fatalf("vote=%d", w.Code)
	}
}
func TestAdmissionExpiryAndReplay(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	c := AdmissionClaims{PlayerID: "1", RoomID: "r", WorkerID: "w", Nonce: "n", ExpiresUnix: 1001}
	tok, err := IssueAdmissionToken(p.cfg.AdmissionKey, c)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = p.ConsumeAdmissionToken(tok, now); err != nil {
		t.Fatal(err)
	}
	if _, err = p.ConsumeAdmissionToken(tok, now); err == nil {
		t.Fatal("replay was accepted")
	}
	now = now.Add(2 * time.Second)
	if _, err = ValidateAdmissionToken(p.cfg.AdmissionKey, tok, now); err == nil {
		t.Fatal("expired token accepted")
	}
}

func TestProductionAdmissionTokenFitsENetAuthenticatePacket(t *testing.T) {
	key := []byte("01234567890123456789012345678901")
	token, err := IssueAdmissionToken(key, AdmissionClaims{PlayerID: "76561198000000000", RoomID: "room_abcdefghijklmnop", WorkerID: "worker_abcdefghijklmnop", Nonce: "n_abcdefghijklmnop", ExpiresUnix: time.Now().Add(time.Minute).Unix()})
	if err != nil {
		t.Fatal(err)
	}
	if len(token) > 252 {
		t.Fatalf("admission token is %d bytes; ENet authenticate payload allows 252", len(token))
	}
}

func TestVoteTieUsesDeterministicApprovedMap(t *testing.T) {
	r := &room{Settings: RoomSettings{Playlist: []MapRevision{{ID: "z", Revision: "1"}, {ID: "a", Revision: "2"}}}, Votes: map[string]string{"one": mapKey("z", "1"), "two": mapKey("a", "2")}}
	got := selectVotedMap(r)
	if got.ID != "a" || got.Revision != "2" {
		t.Fatalf("tie selected %+v", got)
	}
}

func TestConcurrentRoomAllocationReservesCapacityAndIdentity(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	p.cfg.MaxRooms = 1
	settings := RoomSettings{Custom: true, Mode: "retry", Playlist: []MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry"}}}}
	var wg sync.WaitGroup
	successes := 0
	var mu sync.Mutex
	for _, player := range []string{"one", "two"} {
		wg.Add(1)
		go func(player string) {
			defer wg.Done()
			if _, err := p.createRoom(context.Background(), player, settings, []string{player}); err == nil {
				mu.Lock()
				successes++
				mu.Unlock()
			}
		}(player)
	}
	wg.Wait()
	if successes != 1 {
		t.Fatalf("created %d rooms with max 1", successes)
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if len(p.rooms) != 1 || len(p.playerRoom) != 1 {
		t.Fatalf("rooms=%d player index=%d", len(p.rooms), len(p.playerRoom))
	}
}

func TestAbortRoomClearsPlayerRoomIndex(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	settings := RoomSettings{Custom: true, Mode: "retry", Playlist: []MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry"}}}}
	r, err := p.createRoom(context.Background(), "one", settings, []string{"one"})
	if err != nil {
		t.Fatal(err)
	}
	p.AbortRoom(r.ID)
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.playerRoom["one"] != "" {
		t.Fatal("aborted room retained player index")
	}
}
func TestOversizeAndMalformedInput(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	a := authenticate(t, h, "1")
	if w := request(h, "POST", "/v1/queue", a, "{"); w.Code != 400 {
		t.Fatal(w.Code)
	}
	huge := `{"mode":"` + strings.Repeat("x", maxRequestBytes) + `"}`
	if w := request(h, "POST", "/v1/queue", a, huge); w.Code != 400 {
		t.Fatal(w.Code)
	}
}
func TestConcurrentRoomReservationsNeverExceedCapacity(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	owner := authenticate(t, h, "o")
	created := request(h, "POST", "/v1/rooms", owner, `{"public":true,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`)
	var x struct {
		Room struct {
			ID string `json:"id"`
		} `json:"room"`
	}
	_ = json.Unmarshal(created.Body.Bytes(), &x)
	tokens := make([]string, 20)
	for i := range tokens {
		tokens[i] = authenticate(t, h, hex.EncodeToString([]byte{byte(i)}))
	}
	var wg sync.WaitGroup
	for i := range tokens {
		wg.Add(1)
		go func(token string) { defer wg.Done(); request(h, "POST", "/v1/rooms/"+x.Room.ID+"/join", token, `{}`) }(tokens[i])
	}
	wg.Wait()
	p.mu.Lock()
	n := len(p.rooms[x.Room.ID].Players)
	p.mu.Unlock()
	if n > maxPlayersPerRoom {
		t.Fatalf("reserved %d seats", n)
	}
}

func TestExpiredSessionReleasesAdmittedRoomMembership(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	token := authenticate(t, h, "1")
	created := request(h, "POST", "/v1/rooms", token, `{"public":false,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`)
	if created.Code != http.StatusCreated {
		t.Fatal(created.Code, created.Body.String())
	}
	var view struct {
		Room struct {
			ID string `json:"id"`
		} `json:"room"`
	}
	if err := json.Unmarshal(created.Body.Bytes(), &view); err != nil {
		t.Fatal(err)
	}
	p.mu.Lock()
	room := p.rooms[view.Room.ID]
	room.Admitted["1"] = true
	delete(room.Reservations, "1")
	p.mu.Unlock()

	now = now.Add(sessionLifetime + time.Second)
	p.Tick(now)
	p.mu.Lock()
	defer p.mu.Unlock()
	if _, ok := p.sessions[token]; ok {
		t.Fatal("expired session retained")
	}
	if _, ok := p.rooms[view.Room.ID]; ok {
		t.Fatal("expired session retained room membership")
	}
	if p.playerRoom["1"] != "" {
		t.Fatal("expired session retained player-room index")
	}
}

func TestAuthenticatedRequestsRefreshSessionLease(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	token := authenticate(t, h, "1")
	now = now.Add(sessionLifetime - time.Second)
	if w := request(h, "GET", "/v1/me", token, ""); w.Code != http.StatusOK {
		t.Fatal(w.Code, w.Body.String())
	}
	now = now.Add(2 * time.Second)
	if w := request(h, "GET", "/v1/me", token, ""); w.Code != http.StatusOK {
		t.Fatal("sliding session was not refreshed", w.Code, w.Body.String())
	}
}

func TestCustomSettingsRemainCustom(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	token := authenticate(t, h, "1")
	created := request(h, "POST", "/v1/rooms", token, `{"public":false,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`)
	var view struct {
		Room struct {
			ID string `json:"id"`
		} `json:"room"`
	}
	if err := json.Unmarshal(created.Body.Bytes(), &view); err != nil {
		t.Fatal(err)
	}
	updated := request(h, "PUT", "/v1/rooms/"+view.Room.ID+"/settings", token, `{"name":"changed","public":true,"mode":"one_life","playlist":[{"id":"map","revision":"1"}]}`)
	if updated.Code != http.StatusOK {
		t.Fatal(updated.Code, updated.Body.String())
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if !p.rooms[view.Room.ID].Settings.Custom {
		t.Fatal("settings update converted custom room into public matchmaking room")
	}
}

func TestRoomJoinAllowsLateRacingArrival(t *testing.T) {
	now := time.Unix(1000, 0)
	p := testPlatform(&now)
	h := p.Handler()
	a := authenticate(t, h, "1")
	b := authenticate(t, h, "2")
	created := request(h, "POST", "/v1/rooms", a, `{"public":true,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`)
	var view struct {
		Room struct {
			ID string `json:"id"`
		} `json:"room"`
	}
	if err := json.Unmarshal(created.Body.Bytes(), &view); err != nil {
		t.Fatal(err)
	}
	if err := p.UpdateWorker(view.Room.ID, WorkerSnapshot{Phase: PhaseRacing}); err != nil {
		t.Fatal(err)
	}
	if joined := request(h, "POST", "/v1/rooms/"+view.Room.ID+"/join", b, `{}`); joined.Code != http.StatusOK {
		t.Fatal(joined.Code, joined.Body.String())
	}
}

func TestCustomRoomLifecycleUsesInviteAdmissionWorkerCommandsAndRelease(t *testing.T) {
	now := time.Unix(1000, 0)
	workers := &managedTestWorkers{}
	p := New(Config{
		Verifier:     testVerifier{},
		Workers:      workers,
		AdmissionKey: []byte("01234567890123456789012345678901"),
		Now:          func() time.Time { return now },
		Catalog:      []MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry", "one_life"}}},
	})
	h := p.Handler()
	owner := authenticate(t, h, "1")
	member := authenticate(t, h, "2")

	created := request(h, "POST", "/v1/rooms", owner, `{"name":"private","public":false,"mode":"retry","playlist":[{"id":"map","revision":"1"}]}`)
	if created.Code != http.StatusCreated {
		t.Fatalf("create=%d %s", created.Code, created.Body.String())
	}
	var createdView struct {
		Room struct {
			ID string `json:"id"`
		} `json:"room"`
		JoinCode       string `json:"join_code"`
		AdmissionToken string `json:"admission_token"`
	}
	if err := json.Unmarshal(created.Body.Bytes(), &createdView); err != nil || createdView.Room.ID == "" || createdView.JoinCode == "" || createdView.AdmissionToken == "" {
		t.Fatalf("invalid create response: %v %s", err, created.Body.String())
	}
	if direct := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/join", member, `{}`); direct.Code != http.StatusNotFound {
		t.Fatalf("private room joined without its code: %d %s", direct.Code, direct.Body.String())
	}
	joined := request(h, "POST", "/v1/rooms/join-code", member, `{"code":"`+createdView.JoinCode+`"}`)
	if joined.Code != http.StatusOK {
		t.Fatalf("join code=%d %s", joined.Code, joined.Body.String())
	}

	p.mu.Lock()
	room := p.rooms[createdView.Room.ID]
	ownerNonce := room.AdmissionNonces["1"]
	memberNonce := room.AdmissionNonces["2"]
	workerID := room.Worker.InstanceID
	p.mu.Unlock()
	if err := p.ConfirmAdmission(createdView.Room.ID, "1", workerID, ownerNonce); err != nil {
		t.Fatalf("confirm owner: %v", err)
	}
	if err := p.ConfirmAdmission(createdView.Room.ID, "2", workerID, memberNonce); err != nil {
		t.Fatalf("confirm member: %v", err)
	}

	settings := request(h, "PUT", "/v1/rooms/"+createdView.Room.ID+"/settings", owner, `{"name":"updated","public":true,"mode":"one_life","playlist":[{"id":"map","revision":"1"}]}`)
	if settings.Code != http.StatusOK || workers.commandsOf("settings") != 1 {
		t.Fatalf("settings=%d commands=%d body=%s", settings.Code, workers.commandsOf("settings"), settings.Body.String())
	}
	if start := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/start", owner, `{}`); start.Code != http.StatusConflict {
		t.Fatalf("start before ready=%d %s", start.Code, start.Body.String())
	}
	if ready := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/ready", owner, `{"ready":true}`); ready.Code != http.StatusAccepted {
		t.Fatalf("owner ready=%d %s", ready.Code, ready.Body.String())
	}
	if unready := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/ready", owner, `{"ready":false}`); unready.Code != http.StatusAccepted || workers.commandsOf("cancel_start") != 1 {
		t.Fatalf("owner unready=%d cancellation commands=%d body=%s", unready.Code, workers.commandsOf("cancel_start"), unready.Body.String())
	}
	if ready := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/ready", owner, `{"ready":true}`); ready.Code != http.StatusAccepted {
		t.Fatalf("owner ready after cancellation=%d %s", ready.Code, ready.Body.String())
	}
	if ready := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/ready", member, `{"ready":true}`); ready.Code != http.StatusAccepted {
		t.Fatalf("member ready=%d %s", ready.Code, ready.Body.String())
	}
	var me struct {
		CanStart bool `json:"can_start"`
	}
	if current := request(h, "GET", "/v1/me", owner, ""); current.Code != http.StatusOK || json.Unmarshal(current.Body.Bytes(), &me) != nil || !me.CanStart {
		t.Fatalf("ready room did not advertise start: %d %s", current.Code, current.Body.String())
	}
	if start := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/start", owner, `{}`); start.Code != http.StatusAccepted || workers.commandsOf("start") != 1 {
		t.Fatalf("start=%d commands=%d body=%s", start.Code, workers.commandsOf("start"), start.Body.String())
	}

	reconnected := request(h, "POST", "/v1/rooms/"+createdView.Room.ID+"/reconnect", owner, `{}`)
	var reconnectView struct {
		AdmissionToken string `json:"admission_token"`
	}
	if reconnected.Code != http.StatusOK || json.Unmarshal(reconnected.Body.Bytes(), &reconnectView) != nil || reconnectView.AdmissionToken == "" || reconnectView.AdmissionToken == createdView.AdmissionToken {
		t.Fatalf("reconnect=%d %s", reconnected.Code, reconnected.Body.String())
	}
	if err := p.ConfirmAdmission(createdView.Room.ID, "1", workerID, ownerNonce); err == nil {
		t.Fatal("superseded admission nonce was accepted")
	}
	p.mu.Lock()
	replacementNonce := p.rooms[createdView.Room.ID].AdmissionNonces["1"]
	p.mu.Unlock()
	if err := p.ConfirmAdmission(createdView.Room.ID, "1", workerID, replacementNonce); err != nil {
		t.Fatalf("confirm replacement admission: %v", err)
	}
	if left := request(h, "DELETE", "/v1/rooms/"+createdView.Room.ID+"/leave", member, ""); left.Code != http.StatusOK {
		t.Fatalf("member leave=%d %s", left.Code, left.Body.String())
	}
	if workers.commandsOf("leave") != 1 {
		t.Fatalf("member leave did not cancel the worker's pending start: %d commands", workers.commandsOf("leave"))
	}
	if left := request(h, "DELETE", "/v1/rooms/"+createdView.Room.ID+"/leave", owner, ""); left.Code != http.StatusOK {
		t.Fatalf("owner leave=%d %s", left.Code, left.Body.String())
	}
	workers.mu.Lock()
	released := append([]string(nil), workers.released...)
	workers.mu.Unlock()
	if len(released) != 1 || released[0] != createdView.Room.ID {
		t.Fatalf("release calls=%v", released)
	}
}

func TestMapRevisionCustomContentMetadataIsConsistent(t *testing.T) {
	base := MapRevision{ID: "map", Revision: "1", BuildIdentifier: "1.2.3", Modes: []string{"retry"}}
	if !validMap(base) {
		t.Fatal("campaign revision with build identifier rejected")
	}
	bad := base
	bad.CustomContent = true
	if validMap(bad) {
		t.Fatal("custom revision without a verified download was accepted")
	}
	bad = base
	bad.DownloadURL = "https://example.com/map.json"
	bad.SHA256 = strings.Repeat("a", 64)
	bad.MaxBytes = 1024
	if validMap(bad) {
		t.Fatal("download revision without custom_content was accepted")
	}
	bad.CustomContent = true
	if !validMap(bad) {
		t.Fatal("valid custom revision was rejected")
	}
	bad.DownloadURL = "https://user@example.com/map.json"
	if validMap(bad) {
		t.Fatal("custom revision with URL userinfo was accepted")
	}
	bad.DownloadURL = "https://example.com/map.json"
	bad.MaxBytes = maxMapBytes + 1
	if validMap(bad) {
		t.Fatal("custom revision above the content cache limit was accepted")
	}
}

func TestLocalDevelopmentCatalogAllowsOnlyLiteralLoopbackHTTPContent(t *testing.T) {
	revision := MapRevision{ID: "map", Revision: "1", Modes: []string{"retry"}, CustomContent: true, SHA256: strings.Repeat("a", 64), MaxBytes: 1024, DownloadURL: "http://127.0.0.1:3000/v1/content/" + strings.Repeat("a", 64)}
	if err := ValidateCatalog([]MapRevision{revision}); err == nil {
		t.Fatal("production catalog accepted HTTP content")
	}
	if err := ValidateCatalogForLocalDev([]MapRevision{revision}); err != nil {
		t.Fatalf("local loopback catalog rejected: %v", err)
	}
	for _, address := range []string{"http://localhost:3000/content", "http://127.0.0.1:3000/content?token=x", "http://192.0.2.1:3000/content"} {
		bad := revision
		bad.DownloadURL = address
		if err := ValidateCatalogForLocalDev([]MapRevision{bad}); err == nil {
			t.Errorf("local catalog accepted %q", address)
		}
	}
	if _, ok := New(Config{Catalog: []MapRevision{revision}}).mapFor(revision.ID, revision.Revision, "retry"); ok {
		t.Fatal("production platform accepted HTTP content")
	}
	if _, ok := New(Config{Catalog: []MapRevision{revision}, AllowLoopbackContent: true}).mapFor(revision.ID, revision.Revision, "retry"); !ok {
		t.Fatal("local platform rejected loopback HTTP content")
	}
}

func TestCatalogBoundsDisplayNamesAndRevisionCount(t *testing.T) {
	base := MapRevision{ID: "map", Revision: "1", Modes: []string{"retry"}, SHA256: strings.Repeat("a", 64), MaxBytes: 1}
	badName := base
	badName.DisplayName = "bad\x00name"
	if err := ValidateCatalog([]MapRevision{badName}); err == nil {
		t.Fatal("catalog accepted a control character in display name")
	}
	tooMany := make([]MapRevision, maxCatalogEntries+1)
	for i := range tooMany {
		tooMany[i] = base
		tooMany[i].Revision = strconv.Itoa(i)
	}
	if err := ValidateCatalog(tooMany); err == nil {
		t.Fatal("catalog accepted more than the supported revision count")
	}
}
