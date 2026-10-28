package main

import (
	"context"
	"net"
	"os"
	"testing"
	"time"

	"github.com/ShadowNine/runwaymp/platform"
)

// TestMain turns the test binary into the same worker executable that the
// pool launches in production. No Steam helper or external process is needed.
func TestMain(m *testing.M) {
	if os.Getenv("RUNWAYMP_TEST_WORKER") == "1" {
		if err := runWorker(defaultServerConfig()); err != nil {
			os.Exit(2)
		}
		os.Exit(0)
	}
	os.Exit(m.Run())
}

func freeUDPPort(t *testing.T) uint16 {
	t.Helper()
	listener, err := net.ListenUDP("udp", &net.UDPAddr{IP: net.ParseIP("127.0.0.1"), Port: 0})
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	return uint16(listener.LocalAddr().(*net.UDPAddr).Port)
}

func TestWorkerPoolKeepsChildAfterAllocationContextEnds(t *testing.T) {
	port := freeUDPPort(t)
	config := defaultServerConfig()
	config.MaxRooms = 1
	config.MaxPlayers = 8
	config.WorkerBasePort = port
	config.AdvertiseHost = "127.0.0.1"
	os.Setenv("RUNWAYMP_TEST_WORKER", "1")
	defer os.Unsetenv("RUNWAYMP_TEST_WORKER")
	key := []byte("01234567890123456789012345678901")
	pool, err := newWorkerPool(config, key)
	if err != nil {
		t.Fatal(err)
	}
	defer pool.Close()
	control := platform.New(platform.Config{AdmissionKey: key, Workers: pool})
	pool.setPlatform(control)
	ctx, cancel := context.WithCancel(context.Background())
	settings := platform.RoomSettings{Public: true, Mode: "retry", Playlist: []platform.MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry"}}}}
	assignment, err := pool.Allocate(ctx, "room_test", settings)
	if err != nil {
		t.Fatal(err)
	}
	cancel()
	if assignment.Endpoint != "127.0.0.1:"+itoa(port) {
		t.Fatalf("advertised endpoint=%q", assignment.Endpoint)
	}
	deadline := time.Now().Add(2 * time.Second)
	for {
		err = pool.Command(context.Background(), "room_test", platform.WorkerCommand{Kind: "prepare"})
		if err == nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("worker died after allocation context cancellation: %v", err)
		}
		time.Sleep(20 * time.Millisecond)
	}
	if err := pool.Release(context.Background(), "room_test"); err != nil {
		t.Fatal(err)
	}
}

func TestWorkerPoolWorkerStopsWhenParentLeaseCloses(t *testing.T) {
	port := freeUDPPort(t)
	config := defaultServerConfig()
	config.MaxRooms = 1
	config.MaxPlayers = 8
	config.WorkerBasePort = port
	config.AdvertiseHost = "127.0.0.1"
	os.Setenv("RUNWAYMP_TEST_WORKER", "1")
	defer os.Unsetenv("RUNWAYMP_TEST_WORKER")
	key := []byte("01234567890123456789012345678901")
	pool, err := newWorkerPool(config, key)
	if err != nil {
		t.Fatal(err)
	}
	defer pool.Close()
	pool.setPlatform(platform.New(platform.Config{AdmissionKey: key, Workers: pool}))
	settings := platform.RoomSettings{Public: true, Mode: "retry", Playlist: []platform.MapRevision{{ID: "map", Revision: "1", Modes: []string{"retry"}}}}
	if _, err = pool.Allocate(context.Background(), "room_owner_loss", settings); err != nil {
		t.Fatal(err)
	}
	pool.mu.Lock()
	worker := pool.workers["room_owner_loss"]
	pool.mu.Unlock()
	if worker == nil || worker.stdin == nil {
		t.Fatal("worker did not retain its parent lifetime lease")
	}
	// This deliberately does not call Release, Close, or Kill. Closing only
	// the retained stdin lease simulates abrupt parent loss at the OS pipe.
	if err = worker.stdin.Close(); err != nil {
		t.Fatalf("close worker parent lease: %v", err)
	}
	select {
	case err = <-worker.done:
		if err != nil {
			t.Fatalf("worker did not exit cleanly after parent lease EOF: %v", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("worker remained alive after parent lease EOF")
	}
	deadline := time.Now().Add(2 * time.Second)
	for {
		listener, bindErr := net.ListenUDP("udp", &net.UDPAddr{IP: net.ParseIP("127.0.0.1"), Port: int(port)})
		if bindErr == nil {
			listener.Close()
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("worker UDP port %d remained bound after parent lease EOF: %v", port, bindErr)
		}
		time.Sleep(20 * time.Millisecond)
	}
}

func itoa(v uint16) string {
	if v == 0 {
		return "0"
	}
	b := [5]byte{}
	i := len(b)
	for v > 0 {
		i--
		b[i] = byte('0' + v%10)
		v /= 10
	}
	return string(b[i:])
}
