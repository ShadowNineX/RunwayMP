package main

import (
	"fmt"
	"log"
	"time"

	"github.com/codecat/go-enet"
)

type enetServer struct {
	host                    enet.Host
	state                   *ServerState
	stop                    chan struct{}
	done                    chan struct{}
	reliableBatchDepth      int
	drainingReliableFailure bool
	reliableFailures        map[enet.Peer]struct{}
	lastClockBroadcast      time.Time
}

func newENetServer(config ServerConfig, state *ServerState) (*enetServer, error) {
	enet.Initialize()
	host, err := enet.NewHost(
		enet.NewListenAddress(config.ENetPort),
		uint64(config.MaxPlayers), 2, 0, 0,
	)
	if err != nil {
		enet.Deinitialize()
		return nil, fmt.Errorf("create ENet host: %w", err)
	}
	log.Printf("[RunwayMP Server] ENet multiplayer host listening on :%d", config.ENetPort)
	return &enetServer{
		host:  host,
		state: state,
		stop:  make(chan struct{}),
		done:  make(chan struct{}),
	}, nil
}

func (server *enetServer) Start() {
	go server.run()
}

func (server *enetServer) Close() {
	close(server.stop)
	<-server.done
	server.host.Destroy()
	enet.Deinitialize()
}

func (server *enetServer) run() {
	defer close(server.done)
	for {
		select {
		case <-server.stop:
			return
		default:
		}

		event := server.host.Service(10)
		if event == nil {
			if time.Since(server.lastClockBroadcast) < 250*time.Millisecond {
				continue
			}
		} else {
			server.handleEvent(event)
		}
		if time.Since(server.lastClockBroadcast) >= 250*time.Millisecond {
			server.broadcastLevelClock()
		}
	}
}

func (server *enetServer) handleEvent(event enet.Event) {
	peer := event.GetPeer()
	switch event.GetType() {
	case enet.EventConnect:
		if event.GetData() != uint32(protocolVersion) {
			peer.DisconnectNow(0)
			return
		}
		server.handleConnect(peer)

	case enet.EventDisconnect:
		server.handleDisconnect(peer)

	case enet.EventReceive:
		packet := event.GetPacket()
		// Packet.Destroy releases ENet-owned storage, so copy before parsing it.
		data := append([]byte(nil), packet.GetData()...)
		packet.Destroy()
		server.handleReceive(peer, event.GetChannelID(), data)
	}
}

func (server *enetServer) handleConnect(peer enet.Peer) {
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	playerID, playerCount, others, existingIDs, existingNames, existingAppearances, session := server.state.addPeer(peer)
	server.sendReliable(peer, encodeWelcome(playerID, playerCount))
	server.sendReliable(peer, encodePlayerName(playerID, defaultDisplayName(playerID)))

	// ENet keeps reliable channel ordering, so a new client always receives its
	// identity before this complete roster. Reuse PlayerJoined to avoid a wire
	// format change while making pre-existing sessions discoverable immediately.
	for index, existingID := range existingIDs {
		server.sendReliable(peer, encodePlayerEvent(packetPlayerJoined, existingID, playerCount))
		server.sendReliable(peer, encodePlayerName(existingNames[index].PlayerID, existingNames[index].Name))
	}
	for _, appearance := range existingAppearances {
		server.sendReliable(peer, encodePlayerAppearance(appearance.PlayerID, appearance.Appearance))
	}
	server.sendReliable(peer, encodeSessionState(session))
	server.sendLevelClock(peer)
	joined := encodePlayerEvent(packetPlayerJoined, playerID, playerCount)
	for _, other := range others {
		server.sendReliable(other, joined)
		server.sendReliable(other, encodePlayerName(playerID, defaultDisplayName(playerID)))
	}
	log.Printf("[ENet] Player %d connected from %s", playerID, peer.GetAddress().String())
}

func (server *enetServer) handleDisconnect(peer enet.Peer) {
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	playerID, playerCount, remaining, session, sessionChanged, ok := server.state.removePeer(peer)
	if !ok {
		return
	}
	left := encodePlayerEvent(packetPlayerLeft, playerID, playerCount)
	for _, other := range remaining {
		server.sendReliable(other, left)
	}
	if sessionChanged {
		state := encodeSessionState(session)
		for _, other := range remaining {
			server.sendReliable(other, state)
		}
	}
	log.Printf("[ENet] Player %d disconnected", playerID)
}

func (server *enetServer) handleReceive(peer enet.Peer, channel uint8, data []byte) {
	playerID, ok := server.state.playerID(peer)
	if !ok {
		return
	}
	if len(data) >= headerSize && data[5] == packetMapSelect {
		if channel != 1 {
			server.rejectPeer(peer)
			return
		}
		mapID, err := decodeMapSelect(data)
		if err != nil {
			server.rejectPeer(peer)
			return
		}
		server.handleMapSelect(peer, playerID, mapID)
		return
	}
	if len(data) >= headerSize && data[5] == packetSetRules {
		if channel != 1 {
			server.rejectPeer(peer)
			return
		}
		rules, err := decodeSetRules(data)
		if err != nil {
			server.rejectPeer(peer)
			return
		}
		server.handleSetRules(peer, playerID, rules)
		return
	}
	if len(data) >= headerSize && data[5] == packetSetName {
		if channel != 1 {
			server.rejectPeer(peer)
			return
		}
		name, err := decodeSetName(data)
		if err != nil {
			server.rejectPeer(peer)
			return
		}
		server.handleSetName(peer, playerID, name)
		return
	}
	if len(data) >= headerSize && data[5] == packetSetAppearance {
		if channel != 1 {
			server.rejectPeer(peer)
			return
		}
		appearance, err := decodeSetAppearance(data)
		if err != nil {
			server.rejectPeer(peer)
			return
		}
		server.handleSetAppearance(peer, playerID, appearance)
		return
	}
	if channel != 0 {
		server.rejectPeer(peer)
		return
	}
	transform, err := decodeClientTransform(data)
	if err != nil {
		server.rejectPeer(peer)
		return
	}
	bumps, accepted := server.state.applyTransform(playerID, transform)
	if !accepted {
		return
	}

	if !server.state.collisionEligible(playerID, transform.MapEpoch) {
		transform.Animation.Flags &^= 16
	}
	payload := encodeServerTransform(playerID, transform)
	recipientIDs := server.state.matchingPlayerIDs(playerID, transform.MapEpoch)
	for _, recipient := range server.state.peersForIDs(recipientIDs) {
		if err := recipient.SendBytes(payload, 0, enet.PacketFlags(0)); err != nil {
			log.Printf("[ENet] Transform send failed: %v", err)
		}
	}
	if len(bumps) > 0 {
		server.beginReliableBatch()
		defer server.finishReliableBatch()
	}
	for _, target := range bumps {
		server.sendReliable(target.peer, encodeCarBump(target.bump))
	}
}

func (server *enetServer) handleSetAppearance(peer enet.Peer, playerID uint32, appearance string) {
	if !server.state.allowAppearance(playerID) {
		server.rejectPeer(peer)
		return
	}
	server.beginReliableBatch()
	defer server.finishReliableBatch()
	if _, changed := server.state.setAppearance(playerID, appearance); !changed {
		server.sendReliable(peer, encodePlayerAppearance(playerID, appearance))
		return
	}
	payload := encodePlayerAppearance(playerID, appearance)
	for _, recipient := range server.state.allPeers() {
		server.sendReliable(recipient, payload)
	}
}

func (server *enetServer) handleMapSelect(peer enet.Peer, playerID uint32, mapID string) {
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	session, changed, allowed := server.state.selectMap(playerID, mapID)
	if !allowed || !changed {
		server.sendReliable(peer, encodeSessionState(session))
		return
	}
	state := encodeSessionState(session)
	for _, recipient := range server.state.allPeers() {
		server.sendReliable(recipient, state)
	}
	server.broadcastLevelClock()
}

func (server *enetServer) sendLevelClock(peer enet.Peer) {
	clock, _, active := server.state.levelClock(time.Now())
	if active {
		server.sendReliable(peer, encodeLevelClock(clock))
	}
}

func (server *enetServer) broadcastLevelClock() {
	clock, peers, active := server.state.levelClock(time.Now())
	if !active {
		return
	}
	server.lastClockBroadcast = time.Now()
	payload := encodeLevelClock(clock)
	server.beginReliableBatch()
	defer server.finishReliableBatch()
	for _, peer := range peers {
		server.sendReliable(peer, payload)
	}
}

func (server *enetServer) handleSetRules(peer enet.Peer, playerID uint32, rules byte) {
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	session, changed, allowed := server.state.setRules(playerID, rules)
	if !allowed || !changed {
		server.sendReliable(peer, encodeSessionState(session))
		return
	}
	state := encodeSessionState(session)
	for _, recipient := range server.state.allPeers() {
		server.sendReliable(recipient, state)
	}
}

func (server *enetServer) handleSetName(peer enet.Peer, playerID uint32, name string) {
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	if _, changed := server.state.setDisplayName(playerID, name); !changed {
		server.sendReliable(peer, encodePlayerName(playerID, name))
		return
	}
	payload := encodePlayerName(playerID, name)
	for _, recipient := range server.state.allPeers() {
		server.sendReliable(recipient, payload)
	}
}

func (server *enetServer) rejectPeer(peer enet.Peer) {
	// DisconnectNow resets the ENet peer immediately and does not promise a
	// later local EventDisconnect, so clean up this session explicitly first.
	server.handleDisconnect(peer)
	peer.DisconnectNow(0)
}

func (server *enetServer) sendReliable(peer enet.Peer, data []byte) {
	if err := peer.SendBytes(data, 1, enet.PacketFlagReliable); err != nil {
		log.Printf("[ENet] Reliable send failed: %v", err)
		if server.reliableFailures == nil {
			server.reliableFailures = make(map[enet.Peer]struct{})
		}
		server.reliableFailures[peer] = struct{}{}
	}
}

func (server *enetServer) beginReliableBatch() {
	server.reliableBatchDepth++
}

func (server *enetServer) finishReliableBatch() {
	server.reliableBatchDepth--
	if server.reliableBatchDepth == 0 && !server.drainingReliableFailure {
		server.drainReliableFailures()
	}
}

func (server *enetServer) drainReliableFailures() {
	if server.drainingReliableFailure {
		return
	}
	server.drainingReliableFailure = true
	defer func() { server.drainingReliableFailure = false }()

	for len(server.reliableFailures) > 0 {
		var peer enet.Peer
		for failed := range server.reliableFailures {
			peer = failed
			delete(server.reliableFailures, failed)
			break
		}
		// A reliable event that cannot be queued leaves the peer's state stale.
		// Use the normal disconnect path so the roster remains consistent.
		server.handleDisconnect(peer)
		peer.DisconnectNow(0)
	}
}
