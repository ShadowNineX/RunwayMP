package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"strings"
	"sync"
	"time"

	"github.com/ShadowNine/runwaymp/platform"
)

// workerPool starts isolated match workers from the same executable. Secrets
// are provided only through the child's stdin bootstrap document, never argv.
type workerPool struct {
	mu          sync.Mutex
	config      ServerConfig
	key         []byte
	secret      string
	listener    net.Listener
	server      *http.Server
	controlURL  string
	control     *platform.Platform
	workers     map[string]*workerProcess
	allocating  int
	advertiseIP string
	nextPort    uint16
}
type workerProcess struct {
	command     *exec.Cmd
	stdin       io.Closer
	assignment  platform.WorkerAssignment
	controlURL  string
	secret      string
	processDone chan error
	published   bool
	done        chan error
}

const workerShutdownGrace = 2 * time.Second

type workerBootstrap struct {
	Config       ServerConfig          `json:"config"`
	RoomID       string                `json:"room_id"`
	WorkerID     string                `json:"worker_id"`
	Settings     platform.RoomSettings `json:"settings"`
	AdmissionKey []byte                `json:"admission_key"`
	MasterURL    string                `json:"master_url"`
	MasterSecret string                `json:"master_secret"`
}
type workerReady struct {
	ControlURL string `json:"control_url"`
	Endpoint   string `json:"endpoint"`
	InstanceID string `json:"instance_id"`
}

func newWorkerPool(config ServerConfig, key []byte) (*workerPool, error) {
	if len(key) < 32 {
		return nil, errors.New("master admission key must contain at least 32 bytes")
	}
	advertiseIP, err := resolveAdvertiseIPv4(config.AdvertiseHost)
	if err != nil {
		return nil, err
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return nil, fmt.Errorf("listen for private master control: %w", err)
	}
	b := make([]byte, 32)
	if _, err = rand.Read(b); err != nil {
		listener.Close()
		return nil, err
	}
	p := &workerPool{config: config, key: append([]byte(nil), key...), secret: base64.RawURLEncoding.EncodeToString(b), listener: listener, controlURL: "http://" + listener.Addr().String(), workers: make(map[string]*workerProcess), advertiseIP: advertiseIP, nextPort: config.WorkerBasePort}
	p.server = &http.Server{Handler: http.HandlerFunc(p.handleInternal), ReadHeaderTimeout: 2 * time.Second, ReadTimeout: 3 * time.Second, WriteTimeout: 3 * time.Second, IdleTimeout: 10 * time.Second}
	go p.server.Serve(listener)
	return p, nil
}
func (p *workerPool) setPlatform(control *platform.Platform) {
	p.mu.Lock()
	p.control = control
	p.mu.Unlock()
}
func (p *workerPool) Close() error {
	p.mu.Lock()
	list := make([]*workerProcess, 0, len(p.workers))
	for _, w := range p.workers {
		list = append(list, w)
	}
	p.workers = map[string]*workerProcess{}
	p.mu.Unlock()
	for _, w := range list {
		_ = stopWorker(w)
	}
	return p.server.Close()
}
func (p *workerPool) Allocate(ctx context.Context, roomID string, settings platform.RoomSettings) (platform.WorkerAssignment, error) {
	p.mu.Lock()
	if len(p.workers)+p.allocating >= p.config.MaxRooms {
		p.mu.Unlock()
		return platform.WorkerAssignment{}, errors.New("worker pool is full")
	}
	p.allocating++
	port := p.nextPort
	p.nextPort++
	if p.nextPort == 0 {
		p.allocating--
		p.mu.Unlock()
		return platform.WorkerAssignment{}, errors.New("worker port range exhausted")
	}
	p.mu.Unlock()
	decrementAllocating := func() {
		p.mu.Lock()
		p.allocating--
		p.mu.Unlock()
	}
	exe, err := os.Executable()
	if err != nil {
		decrementAllocating()
		return platform.WorkerAssignment{}, err
	}
	workerID := randomWorkerID()
	// A request context only bounds startup waiting. It must never own the
	// worker lifetime, otherwise net/http cancels the child after Allocate.
	cmd := exec.Command(exe, "--role", "worker")
	stdin, err := cmd.StdinPipe()
	if err != nil {
		decrementAllocating()
		return platform.WorkerAssignment{}, err
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		_ = stdin.Close()
		decrementAllocating()
		return platform.WorkerAssignment{}, err
	}
	cmd.Stderr = os.Stderr
	childConfig := p.config
	childConfig.Role = "worker"
	childConfig.ENetPort = port
	childConfig.HTTPAddress = "127.0.0.1:0"
	childConfig.AdvertiseHost = p.advertiseIP
	boot := workerBootstrap{Config: childConfig, RoomID: roomID, WorkerID: workerID, Settings: settings, AdmissionKey: p.key, MasterURL: p.controlURL, MasterSecret: p.secret}
	if err = cmd.Start(); err != nil {
		_ = stdin.Close()
		decrementAllocating()
		return platform.WorkerAssignment{}, err
	}
	processDone := make(chan error, 1)
	go func() { processDone <- cmd.Wait() }()
	worker := &workerProcess{command: cmd, stdin: stdin, processDone: processDone, done: make(chan error, 1)}
	if err = json.NewEncoder(stdin).Encode(boot); err != nil {
		_ = stdin.Close()
		if cmd.Process != nil {
			_ = cmd.Process.Kill()
		}
		<-processDone
		decrementAllocating()
		return platform.WorkerAssignment{}, err
	}
	var ready workerReady
	done := make(chan error, 1)
	go func() { done <- json.NewDecoder(io.LimitReader(stdout, 4096)).Decode(&ready) }()
	select {
	case err = <-done:
	case <-time.After(5 * time.Second):
		err = errors.New("worker startup timed out")
	case <-ctx.Done():
		err = ctx.Err()
	}
	if err != nil || ready.ControlURL == "" || ready.InstanceID != workerID {
		_ = stdin.Close()
		_ = cmd.Process.Kill()
		<-processDone
		decrementAllocating()
		if err == nil {
			err = errors.New("invalid worker startup response")
		}
		return platform.WorkerAssignment{}, err
	}
	select {
	case err = <-processDone:
		_ = stdin.Close()
		decrementAllocating()
		if err == nil {
			err = errors.New("worker exited during startup")
		}
		return platform.WorkerAssignment{}, err
	default:
	}
	a := platform.WorkerAssignment{Endpoint: ready.Endpoint, IP: p.advertiseIP, Port: port, InstanceID: workerID}
	p.mu.Lock()
	p.allocating--
	worker.assignment = a
	worker.controlURL = ready.ControlURL
	worker.secret = p.secret
	p.workers[roomID] = worker
	p.mu.Unlock()
	go p.monitor(roomID, worker)
	return a, nil
}

func resolveAdvertiseIPv4(host string) (string, error) {
	host = strings.TrimSpace(host)
	if host == "localhost" {
		return "127.0.0.1", nil
	}
	if ip := net.ParseIP(host); ip != nil {
		if ipv4 := ip.To4(); ipv4 != nil {
			return ipv4.String(), nil
		}
		return "", errors.New("advertise host must resolve to an IPv4 address")
	}
	if host == "" {
		return "", errors.New("master requires advertise_host for remote managed workers")
	}
	ips, err := net.LookupIP(host)
	if err != nil {
		return "", fmt.Errorf("resolve advertise host: %w", err)
	}
	for _, ip := range ips {
		if ipv4 := ip.To4(); ipv4 != nil {
			return ipv4.String(), nil
		}
	}
	return "", errors.New("advertise host has no IPv4 address")
}
func (p *workerPool) monitor(roomID string, worker *workerProcess) {
	err := <-worker.processDone
	p.mu.Lock()
	active := p.workers[roomID] == worker
	published := worker.published
	if active {
		delete(p.workers, roomID)
	}
	control := p.control
	p.mu.Unlock()
	worker.done <- err
	if active && published && control != nil {
		control.AbortRoom(roomID)
	}
}

// Commit marks an allocated worker as visible through its room. A process that
// exits before this point is cleaned up without aborting a room that was never
// published.
func (p *workerPool) Commit(roomID string) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	w := p.workers[roomID]
	if w == nil {
		return errors.New("worker exited before room publication")
	}
	w.published = true
	return nil
}
func (p *workerPool) Release(_ context.Context, roomID string) error {
	p.mu.Lock()
	w := p.workers[roomID]
	delete(p.workers, roomID)
	p.mu.Unlock()
	if w == nil {
		return nil
	}
	err := stopWorker(w)
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return nil
	}
	return err
}

// stopWorker first closes the parent-owned stdin lease. A worker treats EOF on
// that trusted bootstrap stream as loss of its owner and shuts down cleanly.
// Killing remains a bounded fallback for a wedged worker.
func stopWorker(w *workerProcess) error {
	if w.stdin != nil {
		_ = w.stdin.Close()
	}
	select {
	case err := <-w.done:
		return err
	case <-time.After(workerShutdownGrace):
	}
	if w.command.Process != nil {
		_ = w.command.Process.Kill()
	}
	return <-w.done
}
func (p *workerPool) Command(ctx context.Context, roomID string, command platform.WorkerCommand) error {
	p.mu.Lock()
	w := p.workers[roomID]
	p.mu.Unlock()
	if w == nil {
		return errors.New("worker not found")
	}
	b, err := json.Marshal(command)
	if err != nil {
		return err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, w.controlURL+"/command", bytes.NewReader(b))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-RunwayMP-Control", w.secret)
	client := &http.Client{Timeout: 3 * time.Second}
	resp, err := client.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))
	if resp.StatusCode != http.StatusAccepted {
		return fmt.Errorf("worker command rejected: %d", resp.StatusCode)
	}
	return nil
}
func (p *workerPool) handleInternal(w http.ResponseWriter, r *http.Request) {
	if r.Header.Get("X-RunwayMP-Control") != p.secret {
		http.Error(w, "forbidden", http.StatusForbidden)
		return
	}
	if r.Method != http.MethodPost {
		http.Error(w, "method", 405)
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, 4096)
	defer r.Body.Close()
	p.mu.Lock()
	control := p.control
	p.mu.Unlock()
	if control == nil {
		http.Error(w, "not ready", 503)
		return
	}
	switch r.URL.Path {
	case "/internal/confirm":
		var v struct {
			RoomID   string `json:"room_id"`
			PlayerID string `json:"player_id"`
			WorkerID string `json:"worker_id"`
			Nonce    string `json:"nonce"`
		}
		if json.NewDecoder(r.Body).Decode(&v) != nil || control.ConfirmAdmission(v.RoomID, v.PlayerID, v.WorkerID, v.Nonce) != nil {
			http.Error(w, "invalid", 400)
			return
		}
		w.WriteHeader(204)
	case "/internal/snapshot":
		var v struct {
			RoomID   string                  `json:"room_id"`
			Snapshot platform.WorkerSnapshot `json:"snapshot"`
		}
		if json.NewDecoder(r.Body).Decode(&v) != nil || control.UpdateWorker(v.RoomID, v.Snapshot) != nil {
			http.Error(w, "invalid", 400)
			return
		}
		w.WriteHeader(204)
	default:
		http.NotFound(w, r)
	}
}
func randomWorkerID() string {
	b := make([]byte, 12)
	_, _ = rand.Read(b)
	return "worker_" + base64.RawURLEncoding.EncodeToString(b)
}
