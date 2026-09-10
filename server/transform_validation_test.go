package main

import (
	"errors"
	"fmt"
	"math"
	"testing"
	"time"
)

func validationFixture(t *testing.T) (*ServerState, time.Time, clientTransform) {
	t.Helper()
	state := newServerState()
	state.addPeer(&testPeer{})
	state.selectMap(1, "level1-01")
	now := time.Unix(100, 0)
	packet := clientTransform{Sequence: 1, MapEpoch: 1, Progress: 0.5}
	if _, result := state.applyTransformAt(1, packet, now); result != transformAccepted {
		t.Fatal("initial transform rejected")
	}
	return state, now, packet
}

func TestTransformMovementEnvelope(t *testing.T) {
	for _, tc := range []struct {
		name  string
		delay time.Duration
		step  float32
		want  transformResult
	}{
		{"threshold", 100 * time.Millisecond, 11750, transformAccepted},
		{"over threshold", 100 * time.Millisecond, 11751, transformRejected},
		{"forward teleport", time.Millisecond, 100000, transformRejected},
		{"backward teleport", time.Millisecond, -100000, transformRejected},
		{"negative elapsed", -time.Millisecond, 1, transformRejected},
		{"gap cannot reset", time.Second, 100000, transformRejected},
		{"long stall cannot reset", time.Hour, 100000, transformRejected},
		{"jitter burst", 0, 4250, transformAccepted},
	} {
		t.Run(tc.name, func(t *testing.T) {
			state, now, packet := validationFixture(t)
			packet.Sequence++
			packet.Pos[0] = tc.step
			if _, got := state.applyTransformAt(1, packet, now.Add(tc.delay)); got != tc.want {
				t.Fatalf("result = %v, want %v", got, tc.want)
			}
			if tc.want == transformRejected && (state.Players[1].Pos[0] != 0 || state.Players[1].LastSeen != now) {
				t.Fatal("rejection changed accepted pose or timestamp")
			}
		})
	}
}

func TestTransformSameTimestampCannotMultiplyAllowance(t *testing.T) {
	state, now, packet := validationFixture(t)
	for i := 1; i <= 5; i++ {
		packet.Sequence++
		packet.Pos[0] = float32(i * 1000)
		_, got := state.applyTransformAt(1, packet, now)
		want := transformAccepted
		if i == 5 {
			want = transformRejected
		}
		if got != want {
			t.Fatalf("step %d: got %v want %v", i, got, want)
		}
	}
	// A clock rollback must not refill the remaining allowance either.
	packet.Sequence++
	if _, got := state.applyTransformAt(1, packet, now.Add(-time.Second)); got != transformRejected {
		t.Fatal("clock rollback bypassed validation")
	}
}

func TestTransformProgressBoundsAndUnknownSamples(t *testing.T) {
	for _, progress := range []float32{0, 1} {
		state, now, packet := validationFixture(t)
		packet.Sequence++
		packet.Progress = progress
		if _, got := state.applyTransformAt(1, packet, now.Add(time.Hour)); got != transformRejected {
			t.Fatalf("progress jump to %v accepted after stall", progress)
		}
	}
	state, now, packet := validationFixture(t)
	for _, progress := range []float32{0.75, -1, 1} {
		packet.Sequence++
		packet.Progress = progress
		_, got := state.applyTransformAt(1, packet, now)
		want := transformAccepted
		if progress == 1 {
			want = transformRejected
		}
		if got != want {
			t.Fatalf("progress %v: got %v want %v", progress, got, want)
		}
	}
}

func TestTransformSequenceOrderingAndEpochReset(t *testing.T) {
	state, now, packet := validationFixture(t)
	for _, seq := range []uint32{1, 0, math.MaxUint32, 0x80000001} {
		packet.Sequence = seq
		if _, got := state.applyTransformAt(1, packet, now); got != transformIgnored {
			t.Fatalf("stale/ambiguous sequence %d accepted", seq)
		}
	}
	packet.Sequence, packet.Pos[0] = 3, 100000
	state.applyTransformAt(1, packet, now)
	packet.Sequence, packet.Pos[0] = 2, 0
	if _, got := state.applyTransformAt(1, packet, now); got != transformIgnored {
		t.Fatal("out-of-order report after rejection accepted")
	}
	state.selectMap(1, "level1-02")
	if _, got := state.applyTransformAt(1, packet, now); got != transformIgnored {
		t.Fatal("previous map report accepted")
	}
	if _, ok := state.correctionTransform(1, 1, now); ok {
		t.Fatal("old map correction available")
	}
	packet.Sequence, packet.MapEpoch = math.MaxUint32, 2
	if _, got := state.applyTransformAt(1, packet, now); got != transformAccepted {
		t.Fatal("new map baseline rejected")
	}
	packet.Sequence = 0
	if _, got := state.applyTransformAt(1, packet, now); got != transformAccepted {
		t.Fatal("sequence wrap rejected")
	}
}

func TestTransformRebasingUsesWideWorldCoordinates(t *testing.T) {
	state, now, packet := validationFixture(t)
	packet.Sequence++
	packet.Origin = [3]int32{1000000, -1000000, 1000000}
	packet.Pos = [3]float32{-1000000, 1000000, -1000000}
	if _, got := state.applyTransformAt(1, packet, now); got != transformAccepted {
		t.Fatal("same world position with rebased origin rejected")
	}
	packet.Sequence++
	packet.Origin[0], packet.Pos[0] = math.MaxInt32, 0
	if _, got := state.applyTransformAt(1, packet, now); got != transformRejected {
		t.Fatal("large origin change bypassed speed validation")
	}
	world := worldPosition([3]int32{math.MaxInt32, math.MinInt32}, [3]float32{10000000, -10000000})
	if world[0] != float64(math.MaxInt32)+10000000 || world[1] != float64(math.MinInt32)-10000000 {
		t.Fatal("world position overflow or precision loss")
	}
}

func TestInvalidTransformsNeverCorrect(t *testing.T) {
	for _, field := range []string{"position", "rotation", "progress", "animation"} {
		for _, value := range []float32{float32(math.NaN()), float32(math.Inf(1)), float32(math.Inf(-1)), math.MaxFloat32} {
			t.Run(fmt.Sprintf("%s/%v", field, value), func(t *testing.T) {
				server := &enetServer{state: newServerState()}
				peer := &testPeer{}
				server.handleConnect(peer)
				server.state.selectMap(1, "level1-01")
				packet := clientTransform{Sequence: 1, MapEpoch: 1}
				server.handleReceive(peer, 0, clientTransformBytes(packet))
				before := len(peer.sent)
				packet.Sequence++
				switch field {
				case "position":
					packet.Pos[0] = value
				case "rotation":
					packet.Rot[0] = value
				case "progress":
					packet.Progress = value
				case "animation":
					packet.Animation.BodyPitch = value
				}
				if _, err := decodeClientTransform(clientTransformBytes(packet)); err == nil {
					t.Fatal("invalid numeric input decoded")
				}
				if _, got := server.state.applyTransformAt(1, packet, time.Now()); got != transformIgnored {
					t.Fatal("state accepted invalid numeric input")
				}
				server.handleReceive(peer, 0, clientTransformBytes(packet))
				if len(peer.sent) != before || peer.disconnectNowCall != 1 || len(server.state.Players) != 0 {
					t.Fatal("malformed transform corrected or left a connected peer")
				}
			})
		}
	}
}

func TestTransformDecodeBounds(t *testing.T) {
	packet := clientTransformBytes(clientTransform{})
	for size := 0; size < len(packet); size++ {
		if _, err := decodeClientTransform(packet[:size]); err == nil {
			t.Fatalf("truncated size %d accepted", size)
		}
	}
	if _, err := decodeClientTransform(append(packet, 0)); err == nil {
		t.Fatal("oversized transform accepted")
	}
}

func TestCorrectionIgnoresStaleWrongMapAndBoundsStorm(t *testing.T) {
	server := &enetServer{state: newServerState()}
	peer := &testPeer{}
	server.handleConnect(peer)
	server.state.selectMap(1, "level1-01")
	packet := clientTransform{Sequence: 1, MapEpoch: 1}
	server.handleReceive(peer, 0, clientTransformBytes(packet))
	before := len(peer.sent)
	for _, report := range []clientTransform{
		packet, {Sequence: 0, MapEpoch: 1}, {Sequence: 100, MapEpoch: 2}, {Sequence: 100, MapEpoch: 0},
	} {
		server.handleReceive(peer, 0, clientTransformBytes(report))
	}
	if len(peer.sent) != before {
		t.Fatal("stale or wrong-map packet caused snap-back")
	}
	packet.Sequence, packet.Pos[0] = 2, 100000
	server.handleReceive(peer, 0, clientTransformBytes(packet))
	if len(peer.sent) != before+1 {
		t.Fatal("current-map rejection not corrected")
	}
	// Exercise the cooldown with a deterministic clock, including rollback.
	last := server.state.Players[1].lastCorrection
	for _, delay := range []time.Duration{-time.Second, 0, 249 * time.Millisecond} {
		if _, ok := server.state.correctionTransform(1, 1, last.Add(delay)); ok {
			t.Fatal("correction storm allowed")
		}
	}
	if _, ok := server.state.correctionTransform(1, 1, last.Add(250*time.Millisecond)); !ok {
		t.Fatal("correction cooldown never recovers")
	}
}

func TestCorrectionSendFailureDisconnects(t *testing.T) {
	server := &enetServer{state: newServerState()}
	peer := &testPeer{}
	server.handleConnect(peer)
	server.state.selectMap(1, "level1-01")
	server.handleReceive(peer, 0, clientTransformBytes(clientTransform{Sequence: 1, MapEpoch: 1}))
	peer.sendErr = errors.New("cannot queue correction")
	server.handleReceive(peer, 0, clientTransformBytes(clientTransform{Sequence: 2, MapEpoch: 1, Pos: [3]float32{100000}}))
	if peer.disconnectNowCall != 1 || len(server.state.Players) != 0 {
		t.Fatal("failed correction left stale peer")
	}
}

func TestPacketRateAndDisconnectCleanup(t *testing.T) {
	var rate packetRate
	now := time.Unix(100, 0)
	for range 480 {
		if !rate.allow(now) {
			t.Fatal("burst rejected early")
		}
	}
	if rate.allow(now) || rate.allow(now.Add(-time.Second)) {
		t.Fatal("flood or rollback allowed")
	}
	if !rate.allow(now.Add(time.Second/240 + time.Nanosecond)) {
		t.Fatal("rate did not refill")
	}
	server := &enetServer{state: newServerState()}
	peer := &testPeer{}
	server.handleConnect(peer)
	server.state.Players[1].packetRate = packetRate{updated: time.Now().Add(time.Hour)}
	server.handleReceive(peer, 0, clientTransformBytes(clientTransform{}))
	if peer.disconnectNowCall != 1 || len(server.state.Players) != 0 || len(server.state.peers) != 0 || len(server.state.peerIDs) != 0 {
		t.Fatal("flood disconnect leaked player state")
	}
	server.handleDisconnect(peer)
	server.handleConnect(peer)
	if server.state.Players[2] == nil || server.state.Players[2].HasTransform {
		t.Fatal("reconnect retained stale pose")
	}
}

func TestControlRateBoundsReliableFanout(t *testing.T) {
	state, now, _ := validationFixture(t)
	for range 20 {
		if !state.allowPacket(1, true, now) {
			t.Fatal("control burst rejected early")
		}
	}
	if state.allowPacket(1, true, now) {
		t.Fatal("control flood allowed")
	}
	if !state.allowPacket(1, false, now) {
		t.Fatal("control budget consumed movement budget")
	}
	if !state.allowPacket(1, true, now.Add(200*time.Millisecond)) {
		t.Fatal("control budget did not refill")
	}
	server := &enetServer{state: state}
	peer := state.peers[1].(*testPeer)
	state.Players[1].controlRate = packetRate{updated: time.Now().Add(time.Hour)}
	server.handleReceive(peer, 1, setNameBytes("Flood"))
	if peer.disconnectNowCall != 1 || len(peer.sent) != 0 || len(state.Players) != 0 {
		t.Fatal("control flood fanned out or retained peer")
	}
}
