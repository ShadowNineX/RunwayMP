package main

// This test binary mode is intentionally separate from production startup. It
// drives the ordinary platform signer, worker bootstrap, and worker-to-master
// admission confirmation so the Rust smoke can exercise a managed session
// without a test-only ENet or authentication bypass.

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"testing"

	"github.com/ShadowNine/runwaymp/platform"
	"github.com/ShadowNine/runwaymp/steamauth"
)

type managedSmokeFixtureReady struct {
	IP           string `json:"ip"`
	Port         uint16 `json:"port"`
	HostToken    string `json:"host_token"`
	GuestToken   string `json:"guest_token"`
	PlatformURL  string `json:"platform_url"`
	HostSession  string `json:"host_session"`
	GuestSession string `json:"guest_session"`
	RoomID       string `json:"room_id"`
}

type managedSmokeAdmission struct {
	raw  []byte
	Room struct {
		ID     string `json:"id"`
		Worker struct {
			IP   string `json:"ip"`
			Port uint16 `json:"port"`
		} `json:"worker"`
	} `json:"room"`
	AdmissionToken string `json:"admission_token"`
}

func TestManagedSmokeFixture(t *testing.T) {
	if os.Getenv("RUNWAYMP_MANAGED_SMOKE_FIXTURE") != "1" {
		return
	}
	runManagedSmokeFixture(t)
}

func runManagedSmokeFixture(t *testing.T) {
	t.Helper()
	key := []byte("01234567890123456789012345678901")
	config := defaultServerConfig()
	config.MaxRooms = 1
	config.MaxPlayers = 8
	config.WorkerBasePort = freeUDPPort(t)
	config.AdvertiseHost = "127.0.0.1"
	// workerPool launches this same test binary. Its TestMain enters runWorker
	// before the Go test flag parser when this explicit child-only mode is set.
	t.Setenv("RUNWAYMP_TEST_WORKER", "1")
	pool, err := newWorkerPool(config, key)
	if err != nil {
		t.Fatal("create worker pool")
	}
	defer pool.Close()
	control := platform.New(platform.Config{
		Region:       "smoke",
		AdmissionKey: key,
		Verifier:     steamauth.LocalDevVerifier{},
		Workers:      pool,
		Catalog: []platform.MapRevision{{
			ID:        "level1-01",
			Revision:  "smoke",
			Modes:     []string{"retry"},
			FinishMin: [3]float64{-100, -100, -100},
			FinishMax: [3]float64{100, 100, 100},
		}},
	})
	pool.setPlatform(control)
	api := httptest.NewServer(control.Handler())
	defer api.Close()

	hostSession := fixtureAuthenticate(t, api.URL, "local-host")
	guestSession := fixtureAuthenticate(t, api.URL, "local-guest")
	host := fixtureRequest(t, api.URL, hostSession, http.MethodPost, "/v1/rooms", []byte(`{"name":"Managed smoke","public":true,"mode":"retry","playlist":[{"id":"level1-01","revision":"smoke"}]}`))
	guest := fixtureRequest(t, api.URL, guestSession, http.MethodPost, "/v1/rooms/"+host.Room.ID+"/join", []byte(`{}`))
	if host.Room.ID == "" || host.Room.Worker.IP != "127.0.0.1" || host.Room.Worker.Port == 0 || host.AdmissionToken == "" || guest.AdmissionToken == "" {
		t.Fatal("fixture did not receive bounded managed admissions")
	}
	// Keep the public master-owned room so its authenticated owner controls
	// Start, but require both real Rust clients at the worker. This makes the
	// native-readiness revocation assertion meaningful rather than letting one
	// ready custom-room member begin a countdown by itself.
	settings := platform.RoomSettings{Name: "Managed smoke", Public: true, Mode: "retry", Playlist: []platform.MapRevision{{ID: "level1-01", Revision: "smoke", Modes: []string{"retry"}}}}
	if err := pool.Command(context.Background(), host.Room.ID, platform.WorkerCommand{Kind: "settings", Settings: &settings}); err != nil {
		t.Fatal("set two-player worker fixture settings")
	}
	// The platform's lobby readiness is a real master command. The Rust smoke
	// sends Start after both ENet admissions have reached this worker.
	// The Rust smoke still supplies the worker's native-ready packets after
	// simulated client-side content/anchor verification.
	fixtureRequest(t, api.URL, hostSession, http.MethodPost, "/v1/rooms/"+host.Room.ID+"/ready", []byte(`{"ready":true}`))
	fixtureRequest(t, api.URL, guestSession, http.MethodPost, "/v1/rooms/"+host.Room.ID+"/ready", []byte(`{"ready":true}`))

	ready, err := json.Marshal(managedSmokeFixtureReady{
		IP:           host.Room.Worker.IP,
		Port:         host.Room.Worker.Port,
		HostToken:    host.AdmissionToken,
		GuestToken:   guest.AdmissionToken,
		PlatformURL:  api.URL,
		HostSession:  hostSession,
		GuestSession: guestSession,
		RoomID:       host.Room.ID,
	})
	if err != nil {
		t.Fatal("encode fixture handoff")
	}
	// stdout is the sole bounded handoff channel for ephemeral fixture tokens.
	if _, err = os.Stdout.Write(append(ready, '\n')); err != nil {
		t.Fatal("write fixture handoff")
	}
	_, _ = io.Copy(io.Discard, os.Stdin)
}

func fixtureAuthenticate(t *testing.T, url, id string) string {
	t.Helper()
	proof := "runwaymp-local:" + id + ":1"
	data, err := json.Marshal(map[string]string{"ticket": hex.EncodeToString([]byte(proof)), "steam_id": id})
	if err != nil {
		t.Fatal("encode local development proof")
	}
	response := fixtureRequest(t, url, "", http.MethodPost, "/v1/auth", data)
	var token struct {
		AccessToken string `json:"access_token"`
	}
	if err = json.Unmarshal(response.raw, &token); err != nil || token.AccessToken == "" {
		t.Fatal("invalid local development session response")
	}
	return token.AccessToken
}

func fixtureRequest(t *testing.T, base, bearer, method, path string, body []byte) managedSmokeAdmission {
	t.Helper()
	req, err := http.NewRequest(method, base+path, bytes.NewReader(body))
	if err != nil {
		t.Fatal("create fixture request")
	}
	if bearer != "" {
		req.Header.Set("Authorization", "Bearer "+bearer)
	}
	req.Header.Set("Content-Type", "application/json")
	response, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal("run fixture request")
	}
	defer response.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(response.Body, 4096))
	if err != nil || response.StatusCode < 200 || response.StatusCode >= 300 {
		t.Fatalf("fixture platform request rejected: path=%s status=%d", path, response.StatusCode)
	}
	result := managedSmokeAdmission{raw: raw}
	if len(raw) != 0 && json.Unmarshal(raw, &result) != nil {
		t.Fatal("invalid fixture platform response")
	}
	return result
}
