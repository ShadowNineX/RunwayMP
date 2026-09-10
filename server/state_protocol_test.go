package main

import (
	"encoding/binary"
	"errors"
	"math"
	"testing"
	"time"

	"github.com/codecat/go-enet"
)

type sentPacket struct {
	data    []byte
	channel uint8
	flags   enet.PacketFlags
}

type testPeer struct {
	data              []byte
	sent              []sentPacket
	disconnectNowCall int
	sendErr           error
}

func (*testPeer) GetAddress() enet.Address    { return enet.NewAddress("127.0.0.1", 0) }
func (*testPeer) GetConnectId() uint          { return 0 }
func (*testPeer) GetIncomingPeerId() uint16   { return 0 }
func (*testPeer) GetIncomingSessionId() uint8 { return 0 }
func (*testPeer) Disconnect(uint32)           {}
func (peer *testPeer) DisconnectNow(uint32)   { peer.disconnectNowCall++ }
func (*testPeer) DisconnectLater(uint32)      {}
func (peer *testPeer) SendBytes(data []byte, channel uint8, flags enet.PacketFlags) error {
	peer.sent = append(peer.sent, sentPacket{append([]byte(nil), data...), channel, flags})
	return peer.sendErr
}
func (*testPeer) SendString(string, uint8, enet.PacketFlags) error { return nil }
func (*testPeer) SendPacket(enet.Packet, uint8) error              { return nil }
func (peer *testPeer) SetData(data []byte)                         { peer.data = data }
func (peer *testPeer) GetData() []byte                             { return peer.data }
func (*testPeer) GetRoundTripTime() uint32                         { return 0 }
func (*testPeer) GetLastRoundTripTime() uint32                     { return 0 }
func (*testPeer) GetLowestRoundTripTime() uint32                   { return 0 }
func (*testPeer) GetRoundTripTimeVariance() uint32                 { return 0 }
func (*testPeer) GetLastRoundTripTimeVariance() uint32             { return 0 }
func (*testPeer) GetHighestRoundTripTimeVariance() uint32          { return 0 }

func clientTransformBytes(packet clientTransform) []byte {
	data := make([]byte, clientTransformSize)
	putHeader(data, packetClientTransform)
	binary.LittleEndian.PutUint32(data[8:12], packet.Sequence)
	binary.LittleEndian.PutUint32(data[12:16], packet.MapEpoch)
	for i := range 3 {
		binary.LittleEndian.PutUint32(data[16+i*4:20+i*4], uint32(packet.Origin[i]))
		binary.LittleEndian.PutUint32(data[28+i*4:32+i*4], math.Float32bits(packet.Pos[i]))
		binary.LittleEndian.PutUint32(data[40+i*4:44+i*4], math.Float32bits(packet.Rot[i]))
	}
	binary.LittleEndian.PutUint32(data[52:56], math.Float32bits(packet.Progress))
	encodeVehicleAnimation(data[56:132], packet.Animation)
	return data
}

func mapSelectBytes(mapID string) []byte {
	data := make([]byte, mapSelectPacketSize)
	putHeader(data, packetMapSelect)
	data[8] = byte(len(mapID))
	copy(data[12:], mapID)
	return data
}

func setRulesBytes(rules byte) []byte {
	data := make([]byte, setRulesPacketSize)
	putHeader(data, packetSetRules)
	data[8] = rules
	return data
}

func setNameBytes(name string) []byte {
	data := make([]byte, setNamePacketSize)
	putHeader(data, packetSetName)
	data[8] = byte(len(name))
	copy(data[12:], name)
	return data
}

func TestProtocolV3TransformMapAndNameValidation(t *testing.T) {
	original := clientTransform{
		Sequence: 42,
		MapEpoch: 7,
		Origin:   [3]int32{-100, 200, 300},
		Pos:      [3]float32{1.5, 2.5, 3.5},
		Rot:      [3]float32{4.5, 5.5, 6.5},
		Progress: -1,
	}
	decoded, err := decodeClientTransform(clientTransformBytes(original))
	if err != nil || decoded != original {
		t.Fatalf("transform round trip failed: decoded=%+v err=%v", decoded, err)
	}

	nonFinite := original
	nonFinite.Pos[0] = float32(math.Inf(1))
	if _, err := decodeClientTransform(clientTransformBytes(nonFinite)); err == nil {
		t.Fatal("non-finite transform was accepted")
	}
	for _, invalidTransform := range []clientTransform{
		func() clientTransform { packet := original; packet.Pos[0] = 100000008; return packet }(),
		func() clientTransform { packet := original; packet.Rot[1] = 360001; return packet }(),
		func() clientTransform {
			packet := original
			packet.Origin[2] = math.MaxInt32
			packet.Pos[2] = 100000000
			return packet
		}(),
	} {
		if _, err := decodeClientTransform(clientTransformBytes(invalidTransform)); err == nil {
			t.Fatalf("out-of-bounds transform was accepted: %+v", invalidTransform)
		}
	}
	if len(encodeServerTransform(9, original)) != serverTransformSize {
		t.Fatal("server transform does not use the v3 fixed layout")
	}
	invalidProgress := original
	invalidProgress.Progress = 1.1
	if _, err := decodeClientTransform(clientTransformBytes(invalidProgress)); err == nil {
		t.Fatal("out-of-range progress was accepted")
	}

	mapID, err := decodeMapSelect(mapSelectBytes("Campaign/Stage-01"))
	if err != nil || mapID != "Campaign/Stage-01" {
		t.Fatalf("map selection round trip failed: map=%q err=%v", mapID, err)
	}
	invalid := mapSelectBytes("bad map")
	if _, err := decodeMapSelect(invalid); err == nil {
		t.Fatal("non-canonical map identifier was accepted")
	}
	invalid = mapSelectBytes("map")
	invalid[9] = 1
	if _, err := decodeMapSelect(invalid); err == nil {
		t.Fatal("nonzero map selection reserved byte was accepted")
	}
	for rules := byte(0); rules <= validRulesMask; rules++ {
		decodedRules, err := decodeSetRules(setRulesBytes(rules))
		if err != nil || decodedRules != rules {
			t.Fatalf("rules packet round trip failed: rules=%d decoded=%d err=%v", rules, decodedRules, err)
		}
	}
	if rules, err := decodeSetRules(setRulesBytes(ruleDeleterEnabled)); err != nil || rules != ruleDeleterEnabled {
		t.Fatalf("rules packet round trip failed: rules=%d err=%v", rules, err)
	}
	invalidRules := setRulesBytes(1 << 7)
	if _, err := decodeSetRules(invalidRules); err == nil {
		t.Fatal("unknown rule bit was accepted")
	}
	if name, err := decodeSetName(setNameBytes("T\u00e4ils")); err != nil || name != "T\u00e4ils" {
		t.Fatalf("name packet round trip failed: name=%q err=%v", name, err)
	}
	if _, err := decodeSetName(setNameBytes("   ")); err == nil {
		t.Fatal("whitespace-only name was accepted")
	}
	if _, err := decodeSetName(setNameBytes("bad\nname")); err == nil {
		t.Fatal("control character in name was accepted")
	}
}

func TestAuthoritativeMapHostTransferAndEpochEnforcement(t *testing.T) {
	server := &enetServer{state: newServerState()}
	host := &testPeer{}
	member := &testPeer{}
	server.handleConnect(host)
	server.handleConnect(member)

	assertReliablePacket(t, host.sent[0], packetWelcome, 1, 1)
	assertPlayerNamePacket(t, host.sent[1], 1, "Player 1")
	assertSessionPacket(t, host.sent[2], sessionState{HostID: 1, PlayerCount: 1, Rules: defaultRules})
	assertReliablePacket(t, member.sent[0], packetWelcome, 2, 2)
	assertPlayerNamePacket(t, member.sent[1], 2, "Player 2")
	assertReliablePacket(t, member.sent[2], packetPlayerJoined, 1, 2)
	assertPlayerNamePacket(t, member.sent[3], 1, "Player 1")
	assertSessionPacket(t, member.sent[4], sessionState{HostID: 1, PlayerCount: 2, Rules: defaultRules})

	server.handleReceive(host, 1, mapSelectBytes("Campaign/Stage-01"))
	active := sessionState{HostID: 1, PlayerCount: 2, MapEpoch: 1, Rules: defaultRules, MapID: "Campaign/Stage-01"}
	assertSessionPacket(t, host.sent[5], active)
	assertSessionPacket(t, member.sent[5], active)
	assertLevelClockPacket(t, host.sent[6], 1)
	assertLevelClockPacket(t, member.sent[6], 1)

	server.handleReceive(member, 1, mapSelectBytes("OtherMap"))
	if got := server.state.sessionSnapshot(); got != active {
		t.Fatalf("non-host replaced active map: got %+v want %+v", got, active)
	}
	assertSessionPacket(t, member.sent[7], active)

	server.handleReceive(member, 1, setRulesBytes(0))
	if got := server.state.sessionSnapshot(); got != active {
		t.Fatalf("non-host changed authoritative rules: got %+v want %+v", got, active)
	}
	assertSessionPacket(t, member.sent[8], active)

	server.handleReceive(host, 1, setRulesBytes(ruleTimerEnabled))
	rulesUpdated := active
	rulesUpdated.Rules = ruleTimerEnabled
	assertSessionPacket(t, host.sent[7], rulesUpdated)
	assertSessionPacket(t, member.sent[9], rulesUpdated)

	server.handleReceive(host, 0, clientTransformBytes(clientTransform{Sequence: 1, MapEpoch: 1, Pos: [3]float32{10}}))
	server.handleReceive(member, 0, clientTransformBytes(clientTransform{Sequence: 1, MapEpoch: 1, Pos: [3]float32{20}}))
	if got := len(host.sent); got != 9 {
		t.Fatalf("host did not receive matching member transform: %d packets", got)
	}
	if server.state.Players[2].Pos[0] != 20 || server.state.Players[2].Progress != 0 {
		t.Fatal("accepted transform was not stored")
	}

	server.handleReceive(member, 0, clientTransformBytes(clientTransform{Sequence: 2, MapEpoch: 2, Pos: [3]float32{999}}))
	if server.state.Players[2].Pos[0] != 20 || len(host.sent) != 9 {
		t.Fatal("wrong epoch changed state or created a separate map relay")
	}

	server.handleDisconnect(host)
	handoff := sessionState{HostID: 2, PlayerCount: 1, MapEpoch: 1, Rules: ruleTimerEnabled, MapID: "Campaign/Stage-01"}
	assertReliablePacket(t, member.sent[10], packetPlayerLeft, 1, 1)
	assertSessionPacket(t, member.sent[11], handoff)

	server.handleReceive(member, 1, mapSelectBytes(""))
	cleared := sessionState{HostID: 2, PlayerCount: 1, MapEpoch: 2, Rules: ruleTimerEnabled}
	assertSessionPacket(t, member.sent[12], cleared)
	if server.state.Players[2].HasTransform {
		t.Fatal("clearing active map left a transform eligible for relay")
	}

	server.handleDisconnect(member)
	if got := server.state.sessionSnapshot(); got != (sessionState{Rules: ruleTimerEnabled}) {
		t.Fatalf("last disconnect did not reset session: %+v", got)
	}
}

func TestServerAdmissionRejectsImpossibleSharedState(t *testing.T) {
	server := &enetServer{state: newServerState()}
	server.handleConnect(&testPeer{})
	server.state.selectMap(1, "Campaign/Stage-01")

	if _, accepted := server.state.applyTransform(1, clientTransform{
		Sequence: 1, MapEpoch: 1, Progress: 0,
	}); !accepted {
		t.Fatal("initial transform was rejected")
	}

	if _, accepted := server.state.applyTransform(1, clientTransform{
		Sequence: 2, MapEpoch: 1, Pos: [3]float32{100000}, Progress: 0,
	}); accepted {
		t.Fatal("impossible position jump was accepted")
	}
	if got := server.state.Players[1].Pos[0]; got != 0 {
		t.Fatalf("rejected position changed canonical state: %v", got)
	}

	if _, accepted := server.state.applyTransform(1, clientTransform{
		Sequence: 3, MapEpoch: 1, Pos: [3]float32{1}, Progress: 0.25,
	}); !accepted {
		t.Fatal("normal progress update was rejected")
	}
	if got := server.state.Players[1].Progress; got != 0.25 {
		t.Fatalf("accepted progress did not update canonical state: %v", got)
	}
	server.state.Players[1].LastSeen = time.Now().Add(-250 * time.Millisecond)
	if _, accepted := server.state.applyTransform(1, clientTransform{
		Sequence: 4, MapEpoch: 1, Pos: [3]float32{1.5}, Progress: 0.5,
	}); !accepted {
		t.Fatal("normal forward progress update was rejected")
	}
	if _, accepted := server.state.applyTransform(1, clientTransform{
		Sequence: 5, MapEpoch: 1, Pos: [3]float32{2}, Progress: 0,
	}); accepted {
		t.Fatal("impossible backward progress jump was accepted")
	}
	if got := server.state.Players[1].Progress; got != 0.5 {
		t.Fatalf("rejected backward progress changed canonical state: %v", got)
	}
}

func TestRejectedTransformSendsLastAcceptedCorrection(t *testing.T) {
	server := &enetServer{state: newServerState()}
	peer := &testPeer{}
	server.handleConnect(peer)
	server.state.selectMap(1, "Campaign/Stage-01")
	server.handleReceive(peer, 0, clientTransformBytes(clientTransform{
		Sequence: 1, MapEpoch: 1, Pos: [3]float32{10, 20, 30}, Progress: 0,
	}))
	packetCount := len(peer.sent)

	server.handleReceive(peer, 0, clientTransformBytes(clientTransform{
		Sequence: 2, MapEpoch: 1, Pos: [3]float32{100000, 20, 30}, Progress: 0,
	}))
	if len(peer.sent) != packetCount+1 {
		t.Fatalf("rejected transform did not produce one correction: got %d want %d", len(peer.sent), packetCount+1)
	}
	correction := peer.sent[len(peer.sent)-1]
	want := encodeServerTransform(1, clientTransform{Sequence: 1, MapEpoch: 1, Pos: [3]float32{10, 20, 30}, Progress: 0})
	if string(correction.data) != string(want) {
		t.Fatal("correction did not preserve the complete last accepted transform")
	}
	if correction.channel != 0 || correction.flags != enet.PacketFlagReliable || len(correction.data) != serverTransformSize ||
		correction.data[5] != packetServerTransform || binary.LittleEndian.Uint32(correction.data[8:12]) != 1 {
		t.Fatalf("unexpected correction packet: channel=%d flags=%d type=%d size=%d sequence=%d",
			correction.channel, correction.flags, correction.data[5], len(correction.data), binary.LittleEndian.Uint32(correction.data[8:12]))
	}
}

func TestCarBumpsRemainHostControlledAcrossTransfer(t *testing.T) {
	server := &enetServer{state: newServerState()}
	host := &testPeer{}
	guest := &testPeer{}
	server.handleConnect(host)
	server.handleConnect(guest)

	server.handleReceive(guest, 1, setRulesBytes(ruleCarBumpsEnabled))
	if got := server.state.sessionSnapshot().Rules; got != defaultRules {
		t.Fatalf("guest changed rules: got %d want %d", got, defaultRules)
	}
	server.handleReceive(host, 1, setRulesBytes(defaultRules|ruleCarBumpsEnabled))
	if got := server.state.sessionSnapshot().Rules; got != defaultRules|ruleCarBumpsEnabled {
		t.Fatalf("host did not enable car bumps: got %d", got)
	}
	server.handleDisconnect(host)
	if got := server.state.sessionSnapshot(); got.Rules != defaultRules|ruleCarBumpsEnabled || got.HostID != 2 {
		t.Fatalf("host transfer lost rules: %+v", got)
	}
}

func TestCarBumpEventsAreReliableAndServerIssued(t *testing.T) {
	server := &enetServer{state: newServerState()}
	host := &testPeer{}
	guest := &testPeer{}
	server.handleConnect(host)
	server.handleConnect(guest)
	server.handleReceive(host, 1, mapSelectBytes("level1-01"))
	server.handleReceive(host, 1, setRulesBytes(defaultRules|ruleCarBumpsEnabled))
	for _, player := range server.state.Players {
		player.BumpEligibleAt = time.Now().Add(-time.Second)
	}
	eligible := vehicleAnimation{Flags: 17}
	server.handleReceive(host, 0, clientTransformBytes(clientTransform{Sequence: 1, MapEpoch: 1, Pos: [3]float32{0}, Animation: eligible}))
	server.handleReceive(guest, 0, clientTransformBytes(clientTransform{Sequence: 1, MapEpoch: 1, Pos: [3]float32{100}, Animation: eligible}))
	time.Sleep(10 * time.Millisecond)
	server.handleReceive(host, 0, clientTransformBytes(clientTransform{Sequence: 2, MapEpoch: 1, Pos: [3]float32{0}, Animation: eligible}))
	time.Sleep(10 * time.Millisecond)
	server.handleReceive(guest, 0, clientTransformBytes(clientTransform{Sequence: 2, MapEpoch: 1, Pos: [3]float32{100}, Animation: eligible}))
	if len(host.sent) == 0 || len(guest.sent) == 0 {
		t.Fatal("server did not issue bump events")
	}
	assertCarBumpPacket(t, host.sent[len(host.sent)-1])
	assertCarBumpPacket(t, guest.sent[len(guest.sent)-1])
}

func TestMalformedPacketRemovesPeerAndBroadcastsLeave(t *testing.T) {
	server := &enetServer{state: newServerState()}
	other := &testPeer{}
	peer := &testPeer{}
	server.handleConnect(other)
	server.handleConnect(peer)

	server.handleReceive(peer, 0, []byte{0, 1, 2})
	if peer.disconnectNowCall != 1 {
		t.Fatalf("malformed packet disconnected peer %d times, want 1", peer.disconnectNowCall)
	}
	if server.state.Players[2] != nil || server.state.Players[1] == nil {
		t.Fatal("malformed peer was not removed without affecting other sessions")
	}
	assertReliablePacket(t, other.sent[5], packetPlayerLeft, 2, 1)
}

func TestPlayerNamesAreReplayedAndBroadcast(t *testing.T) {
	server := &enetServer{state: newServerState()}
	first := &testPeer{}
	second := &testPeer{}
	server.handleConnect(first)
	server.handleConnect(second)

	assertPlayerNamePacket(t, first.sent[4], 2, "Player 2")
	assertPlayerNamePacket(t, second.sent[3], 1, "Player 1")
	server.handleReceive(second, 1, setNameBytes("T\u00e4ils"))
	if got := server.state.Players[2].DisplayName; got != "T\u00e4ils" {
		t.Fatalf("stored player name = %q, want T\u00e4ils", got)
	}
	assertPlayerNamePacket(t, first.sent[5], 2, "T\u00e4ils")
	assertPlayerNamePacket(t, second.sent[5], 2, "T\u00e4ils")
}

func TestReliableSendFailureRemovesPeerAfterBroadcast(t *testing.T) {
	server := &enetServer{state: newServerState()}
	host := &testPeer{}
	failingMember := &testPeer{}
	server.handleConnect(host)
	server.handleConnect(failingMember)

	failingMember.sendErr = errors.New("test reliable failure")
	server.handleReceive(host, 1, mapSelectBytes("Campaign/Stage-01"))

	if failingMember.disconnectNowCall != 1 || server.state.Players[2] != nil {
		t.Fatal("reliable send failure left a stale member session")
	}
	if got := server.state.sessionSnapshot(); got != (sessionState{
		HostID: 1, PlayerCount: 1, MapEpoch: 1, Rules: defaultRules, MapID: "Campaign/Stage-01",
	}) {
		t.Fatalf("unexpected state after reliable failure: %+v", got)
	}
	if len(host.sent) != 8 {
		t.Fatalf("host received %d packets, want welcome, join, map state, and leave", len(host.sent))
	}
	assertSessionPacket(t, host.sent[5], sessionState{
		HostID: 1, PlayerCount: 2, MapEpoch: 1, Rules: defaultRules, MapID: "Campaign/Stage-01",
	})
	assertLevelClockPacket(t, host.sent[6], 1)
	assertReliablePacket(t, host.sent[7], packetPlayerLeft, 2, 1)
}

func assertReliablePacket(t *testing.T, packet sentPacket, packetType byte, playerID, playerCount uint32) {
	t.Helper()
	if packet.channel != 1 || packet.flags != enet.PacketFlagReliable {
		t.Fatalf("packet reliability mismatch: channel=%d flags=%d", packet.channel, packet.flags)
	}
	if packetType == packetWelcome {
		if !validHeader(packet.data, packetWelcome, welcomePacketSize) ||
			binary.LittleEndian.Uint32(packet.data[8:12]) != playerID ||
			binary.LittleEndian.Uint32(packet.data[12:16]) != playerCount {
			t.Fatalf("welcome mismatch: %v", packet.data)
		}
		return
	}
	if !validHeader(packet.data, packetType, playerEventSize) ||
		binary.LittleEndian.Uint32(packet.data[8:12]) != playerID ||
		binary.LittleEndian.Uint32(packet.data[12:16]) != playerCount {
		t.Fatalf("player event mismatch: type=%d data=%v", packetType, packet.data)
	}
}

func assertSessionPacket(t *testing.T, packet sentPacket, want sessionState) {
	t.Helper()
	if packet.channel != 1 || packet.flags != enet.PacketFlagReliable ||
		!validHeader(packet.data, packetSessionState, sessionPacketSize) {
		t.Fatalf("invalid session packet: channel=%d flags=%d data=%v", packet.channel, packet.flags, packet.data)
	}
	got := sessionState{
		HostID:      binary.LittleEndian.Uint32(packet.data[8:12]),
		PlayerCount: binary.LittleEndian.Uint32(packet.data[12:16]),
		MapEpoch:    binary.LittleEndian.Uint32(packet.data[16:20]),
		Rules:       packet.data[21],
		MapID:       string(packet.data[24 : 24+int(packet.data[20])]),
	}
	if got != want {
		t.Fatalf("session mismatch: got %+v want %+v", got, want)
	}
}

func assertCarBumpPacket(t *testing.T, packet sentPacket) {
	t.Helper()
	if packet.channel != 1 || packet.flags != enet.PacketFlagReliable || !validHeader(packet.data, packetCarBump, carBumpPacketSize) {
		t.Fatalf("invalid car bump packet: channel=%d flags=%d data=%v", packet.channel, packet.flags, packet.data)
	}
	for i := range 3 {
		value := math.Float32frombits(binary.LittleEndian.Uint32(packet.data[24+i*4 : 28+i*4]))
		if math.IsNaN(float64(value)) || math.IsInf(float64(value), 0) || math.Abs(float64(value)) > float64(carBumpMaxDeltaCMPS) {
			t.Fatalf("invalid bump impulse %f", value)
		}
	}
}

func assertLevelClockPacket(t *testing.T, packet sentPacket, epoch uint32) {
	t.Helper()
	if packet.channel != 1 || packet.flags != enet.PacketFlagReliable || !validHeader(packet.data, packetLevelClock, levelClockPacketSize) ||
		binary.LittleEndian.Uint32(packet.data[8:12]) != epoch || binary.LittleEndian.Uint32(packet.data[12:16]) == 0 {
		t.Fatalf("invalid level clock packet: channel=%d flags=%d data=%v", packet.channel, packet.flags, packet.data)
	}
}

func assertPlayerNamePacket(t *testing.T, packet sentPacket, playerID uint32, want string) {
	t.Helper()
	if packet.channel != 1 || packet.flags != enet.PacketFlagReliable ||
		!validHeader(packet.data, packetPlayerName, playerNamePacketSize) {
		t.Fatalf("invalid player name packet: channel=%d flags=%d data=%v", packet.channel, packet.flags, packet.data)
	}
	if gotID := binary.LittleEndian.Uint32(packet.data[8:12]); gotID != playerID {
		t.Fatalf("player name id = %d, want %d", gotID, playerID)
	}
	if got := string(packet.data[16 : 16+int(packet.data[12])]); got != want {
		t.Fatalf("player name = %q, want %q", got, want)
	}
}
