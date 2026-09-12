package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strings"
	"time"

	"github.com/ShadowNine/runwaymp/platform"
	"github.com/ShadowNine/runwaymp/steamauth"
)

func runMaster(config ServerConfig) error {
	key, err := readPrivateKey(config.AdmissionKeyPath)
	if err != nil {
		return err
	}
	catalog, err := loadApprovedCatalog(config.CatalogPath)
	if err != nil {
		return err
	}
	if config.LocalDevAuth {
		host, _, splitErr := net.SplitHostPort(config.HTTPAddress)
		if splitErr != nil || (host != "127.0.0.1" && host != "::1" && host != "localhost") || config.TLSCertPath != "" || config.TLSKeyPath != "" {
			return errors.New("local development authentication requires loopback HTTP without TLS")
		}
	}
	if !config.LocalDevAuth && strings.TrimSpace(config.SteamHelperPath) == "" {
		return errors.New("master requires --steam-helper; public authentication fails closed without it")
	}
	pool, err := newWorkerPool(config, key)
	if err != nil {
		return err
	}
	defer pool.Close()
	var verifier platform.Verifier = steamauth.NativeHelperVerifier{HelperPath: config.SteamHelperPath}
	if config.LocalDevAuth {
		verifier = steamauth.LocalDevVerifier{}
	}
	control := platform.New(platform.Config{Region: "eu", MaxRooms: config.MaxRooms, Catalog: catalog, Verifier: verifier, Workers: pool, AdmissionKey: key, MaxConcurrentAuth: 8})
	pool.setPlatform(control)
	server := &http.Server{Addr: config.HTTPAddress, Handler: control.Handler(), ReadHeaderTimeout: 3 * time.Second, ReadTimeout: 15 * time.Second, WriteTimeout: 15 * time.Second, IdleTimeout: 30 * time.Second}
	go func() {
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		for now := range ticker.C {
			control.Tick(now)
		}
	}()
	if strings.TrimSpace(config.TLSCertPath) != "" || strings.TrimSpace(config.TLSKeyPath) != "" {
		if config.TLSCertPath == "" || config.TLSKeyPath == "" {
			return errors.New("master TLS requires both certificate and key")
		}
		return server.ListenAndServeTLS(config.TLSCertPath, config.TLSKeyPath)
	}
	host, _, err := net.SplitHostPort(config.HTTPAddress)
	if err != nil {
		return err
	}
	if host != "127.0.0.1" && host != "::1" && host != "localhost" {
		return errors.New("public master control API requires TLS; use a loopback reverse proxy or configure --tls-cert and --tls-key")
	}
	return server.ListenAndServe()
}
func readPrivateKey(path string) ([]byte, error) {
	if strings.TrimSpace(path) == "" {
		return nil, errors.New("master requires --admission-key-file")
	}
	info, err := os.Stat(path)
	if err != nil {
		return nil, fmt.Errorf("read admission key: %w", err)
	}
	if info.Size() < 32 || info.Size() > 4096 {
		return nil, errors.New("admission key file must contain 32 to 4096 bytes")
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	data = []byte(strings.TrimSpace(string(data)))
	if len(data) < 32 {
		return nil, errors.New("admission key must contain at least 32 bytes")
	}
	return data, nil
}
func loadApprovedCatalog(path string) ([]platform.MapRevision, error) {
	if strings.TrimSpace(path) == "" {
		return nil, errors.New("master requires --catalog")
	}
	info, err := os.Stat(path)
	if err != nil {
		return nil, fmt.Errorf("read catalog: %w", err)
	}
	if info.Size() < 2 || info.Size() > 1<<20 {
		return nil, errors.New("catalog must be between 2 bytes and 1 MiB")
	}
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	var catalog []platform.MapRevision
	d := json.NewDecoder(io.LimitReader(file, 1<<20))
	d.DisallowUnknownFields()
	if err = d.Decode(&catalog); err != nil || len(catalog) == 0 {
		if err == nil {
			err = errors.New("catalog is empty")
		}
		return nil, fmt.Errorf("invalid approved catalog: %w", err)
	}
	if err = platform.ValidateCatalog(catalog); err != nil {
		return nil, fmt.Errorf("invalid approved catalog: %w", err)
	}
	return catalog, nil
}

func runWorker(_ ServerConfig) error {
	var boot workerBootstrap
	decoder := json.NewDecoder(io.LimitReader(os.Stdin, 64<<10))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&boot); err != nil {
		return fmt.Errorf("read managed worker bootstrap: %w", err)
	}
	if len(boot.AdmissionKey) < 32 || boot.RoomID == "" || boot.WorkerID == "" || len(boot.Settings.Playlist) == 0 || boot.MasterURL == "" || boot.MasterSecret == "" {
		return errors.New("invalid managed worker bootstrap")
	}
	managed := managedConfigFor(boot.RoomID, boot.WorkerID, boot.Settings, boot.Settings.Playlist[0], 1)
	state := newServerState(boot.Config.rules())
	enet, err := newENetServer(boot.Config, state)
	if err != nil {
		return err
	}
	defer enet.Close()
	guard := platform.NewAdmissionReplayGuard()
	validator := func(token string) (string, error) {
		claims, err := platform.ValidateWorkerAdmission(boot.AdmissionKey, token, boot.RoomID, boot.WorkerID, time.Now())
		if err != nil {
			return "", err
		}
		return claims.PlayerID, nil
	}
	commit := func(token string) error {
		claims, err := guard.Consume(boot.AdmissionKey, token, boot.RoomID, boot.WorkerID, time.Now())
		if err != nil {
			return err
		}
		return postInternal(context.Background(), boot.MasterURL, boot.MasterSecret, "/internal/confirm", map[string]string{"room_id": claims.RoomID, "player_id": claims.PlayerID, "worker_id": claims.WorkerID, "nonce": claims.Nonce})
	}
	if err = enet.ConfigureManaged(managed, validator, commit); err != nil {
		return err
	}
	snapshots := make(chan platform.WorkerSnapshot, 8)
	enet.SetManagedReporter(func(phase matchPhase, round uint32, deadline time.Time, mapID string) {
		deadlineMS := uint64(0)
		if !deadline.IsZero() {
			deadlineMS = uint64(deadline.UnixMilli())
		}
		snapshot := platform.WorkerSnapshot{Phase: platformPhase(phase), RoundGeneration: uint64(round), DeadlineUnixMS: deadlineMS, MapID: mapID}
		select {
		case snapshots <- snapshot:
		default:
		}
	})
	go func() {
		for snapshot := range snapshots {
			_ = postInternal(context.Background(), boot.MasterURL, boot.MasterSecret, "/internal/snapshot", map[string]interface{}{"room_id": boot.RoomID, "snapshot": snapshot})
		}
	}()
	enet.Start()
	listener, err := listenWorkerControl(enet, boot)
	if err != nil {
		return err
	}
	defer listener.Close()
	ready := workerReady{ControlURL: "http://" + listener.Addr().String(), Endpoint: boot.Config.AdvertiseHost + ":" + fmt.Sprint(boot.Config.ENetPort), InstanceID: boot.WorkerID}
	if err = json.NewEncoder(os.Stdout).Encode(ready); err != nil {
		return err
	}
	return http.Serve(listener, workerControlHandler(enet, boot))
}
func platformPhase(phase matchPhase) string {
	switch phase {
	case matchWaiting:
		return platform.PhaseWaiting
	case matchPreparing:
		return platform.PhasePreparing
	case matchLoading:
		return platform.PhaseLoading
	case matchStaging:
		return platform.PhaseStaging
	case matchCountdown:
		return platform.PhaseCountdown
	case matchRacing:
		return platform.PhaseRacing
	case matchResults:
		return platform.PhaseResults
	}
	return platform.PhaseWaiting
}
func listenWorkerControl(_ *enetServer, _ workerBootstrap) (net.Listener, error) {
	return net.Listen("tcp", "127.0.0.1:0")
}
func managedConfigFor(roomID, workerID string, settings platform.RoomSettings, mapInfo platform.MapRevision, epoch uint32) ManagedMatchConfig {
	min := 2
	if settings.Custom {
		min = 1
	}
	return ManagedMatchConfig{RoomID: roomID, WorkerID: workerID, Mode: settings.Mode, MapID: mapInfo.ID, MapEpoch: epoch, Start: clientTransform{Pos: [3]float32{float32(mapInfo.Start[0]), float32(mapInfo.Start[1]), float32(mapInfo.Start[2])}, Rot: mapInfo.Rotation}, HasFinishBounds: true, FinishMin: mapInfo.FinishMin, FinishMax: mapInfo.FinishMax, ManualStart: settings.Custom, MinPlayers: min, MaxPlayers: 8}
}
func workerControlHandler(enet *enetServer, boot workerBootstrap) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("X-RunwayMP-Control") != boot.MasterSecret {
			http.Error(w, "forbidden", 403)
			return
		}
		if r.Method != http.MethodPost || r.URL.Path != "/command" {
			http.NotFound(w, r)
			return
		}
		r.Body = http.MaxBytesReader(w, r.Body, 4096)
		defer r.Body.Close()
		var command platform.WorkerCommand
		if json.NewDecoder(r.Body).Decode(&command) != nil {
			http.Error(w, "invalid", 400)
			return
		}
		switch command.Kind {
		case "set_next_map":
			if command.SelectedMap == nil {
				http.Error(w, "missing selected map", 400)
				return
			}
			if command.Settings == nil || (command.Settings.Mode != "retry" && command.Settings.Mode != "one_life") {
				http.Error(w, "missing managed settings", 400)
				return
			}
			if err := enet.ApplyManagedMap(managedConfigFor(boot.RoomID, boot.WorkerID, *command.Settings, *command.SelectedMap, 0)); err != nil {
				http.Error(w, "map not ready", 409)
				return
			}
		case "settings":
			if command.Settings == nil || len(command.Settings.Playlist) == 0 ||
				(command.Settings.Mode != "retry" && command.Settings.Mode != "one_life") {
				http.Error(w, "missing managed settings", 400)
				return
			}
			if err := enet.ApplyManagedMap(managedConfigFor(boot.RoomID, boot.WorkerID, *command.Settings, command.Settings.Playlist[0], 0)); err != nil {
				http.Error(w, "settings not ready", 409)
				return
			}
		case "prepare", "start", "cancel_start", "leave", "suggest":
			enet.ApplyManagedCommand(command.Kind)
		default:
			http.Error(w, "invalid command", 400)
			return
		}
		w.WriteHeader(http.StatusAccepted)
	})
}
func postInternal(ctx context.Context, base, secret, path string, value any) error {
	data, err := json.Marshal(value)
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, base+path, strings.NewReader(string(data)))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-RunwayMP-Control", secret)
	res, err := (&http.Client{Timeout: 3 * time.Second}).Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	io.Copy(io.Discard, io.LimitReader(res.Body, 4096))
	if res.StatusCode < 200 || res.StatusCode >= 300 {
		return fmt.Errorf("private master endpoint returned %d", res.StatusCode)
	}
	return nil
}
