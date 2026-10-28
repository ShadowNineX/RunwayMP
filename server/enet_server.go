package main

import (
	"fmt"
	"log"
	"sync"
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
	lastManagedPhase        matchPhase
	managed                 *MatchRuntime
	admissionValidator      func(string) (string, error)
	admissionCommit         func(string) error
	pendingPeers            map[enet.Peer]time.Time
	pendingTokens           map[enet.Peer]string
	managedMu               sync.Mutex
	pendingManaged          *managedSetup
	clockBase               time.Time
	clockBaseUnixMS         int64
	managedReporter         func(matchPhase, uint32, time.Time, string)
}

type managedSetup struct {
	runtime   *MatchRuntime
	validator func(string) (string, error)
	commit    func(string) error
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
		host:            host,
		state:           state,
		stop:            make(chan struct{}),
		done:            make(chan struct{}),
		pendingPeers:    make(map[enet.Peer]time.Time),
		pendingTokens:   make(map[enet.Peer]string),
		clockBase:       time.Now(),
		clockBaseUnixMS: time.Now().UnixMilli(),
	}, nil
}

func (server *enetServer) clockMS(now time.Time) uint64 {
	return uint64(server.clockBaseUnixMS + now.Sub(server.clockBase).Milliseconds())
}

// ConfigureManaged is intentionally fail-closed: without an admission
// validator a managed worker accepts nobody. The master owns configuration.
func (server *enetServer) ConfigureManaged(config ManagedMatchConfig, validator func(string) (string, error), commit ...func(string) error) error {
	if validator == nil {
		return fmt.Errorf("managed rooms require an admission validator")
	}
	runtime, err := NewMatchRuntime(config)
	if err != nil {
		return err
	}
	server.managedMu.Lock()
	setup := &managedSetup{runtime: runtime, validator: validator}
	if len(commit) > 0 {
		setup.commit = commit[0]
	}
	server.pendingManaged = setup
	server.managedMu.Unlock()
	return nil
}

func (server *enetServer) ApplyManagedCommand(command string) {
	// ENet owns runtime mutation; this only queues work for its next tick.
	server.managedMu.Lock()
	runtime := server.managed
	server.managedMu.Unlock()
	if runtime != nil {
		runtime.Queue(command)
	}
}

// ApplyManagedMap accepts only master-validated catalog metadata. It queues a
// transition; MatchRuntime applies it only between rounds.
func (server *enetServer) ApplyManagedMap(config ManagedMatchConfig) error {
	server.managedMu.Lock()
	runtime := server.managed
	server.managedMu.Unlock()
	if runtime == nil {
		return fmt.Errorf("managed worker is not configured")
	}
	return runtime.SetNextMap(config)
}

// SetManagedReporter runs on the ENet loop after managed state changes. The
// callback must be non-blocking; workers forward these snapshots off-thread.
func (server *enetServer) SetManagedReporter(reporter func(matchPhase, uint32, time.Time, string)) {
	server.managedMu.Lock()
	server.managedReporter = reporter
	server.managedMu.Unlock()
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
		// Apply master configuration before accepting the next transport peer.
		server.tickManaged(time.Now())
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
		server.tickManaged(time.Now())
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
		defer packet.Destroy()
		data := packet.GetData()
		if len(data) > setAppearancePacketSize {
			server.rejectPeer(peer)
			return
		}
		server.handleReceive(peer, event.GetChannelID(), data)
	}
}

func (server *enetServer) handleConnect(peer enet.Peer) {
	if server.managed != nil {
		server.pendingPeers[peer] = time.Now()
		return
	}
	server.acceptPeer(peer, "", "")
}

func (server *enetServer) acceptPeer(peer enet.Peer, steamID, token string) {
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	playerID, playerCount, others, existingIDs, existingNames, existingAppearances, session := server.state.addPeer(peer)
	if server.managed != nil && !server.managed.Bind(playerID, steamID) {
		server.state.removePeer(peer)
		peer.DisconnectNow(0)
		return
	}
	if server.managed != nil && server.admissionCommit != nil {
		if err := server.admissionCommit(token); err != nil {
			server.managed.Forget(playerID)
			server.state.removePeer(peer)
			peer.DisconnectNow(0)
			return
		}
	}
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
	if server.managed != nil {
		server.sendManagedState(peer)
	}
	joined := encodePlayerEvent(packetPlayerJoined, playerID, playerCount)
	for _, other := range others {
		server.sendReliable(other, joined)
		server.sendReliable(other, encodePlayerName(playerID, defaultDisplayName(playerID)))
	}
	log.Printf("[ENet] Player %d connected from %s", playerID, peer.GetAddress().String())
}

func (server *enetServer) handleDisconnect(peer enet.Peer) {
	delete(server.pendingPeers, peer)
	delete(server.pendingTokens, peer)
	server.beginReliableBatch()
	defer server.finishReliableBatch()

	playerID, playerCount, remaining, session, sessionChanged, ok := server.state.removePeer(peer)
	if !ok {
		return
	}
	if server.managed != nil {
		server.managed.Remove(playerID)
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
	if server.managed != nil {
		if len(data) < headerSize {
			server.rejectPeer(peer)
			return
		}
		if _, pending := server.pendingPeers[peer]; pending {
			if channel != 1 {
				server.rejectPeer(peer)
				return
			}
			token, err := decodeAuthenticate(data)
			if err != nil {
				server.rejectPeer(peer)
				return
			}
			steamID, err := server.admissionValidator(token)
			if err != nil || steamID == "" {
				server.rejectPeer(peer)
				return
			}
			delete(server.pendingPeers, peer)
			server.acceptPeer(peer, steamID, token)
			return
		}
	}
	playerID, ok := server.state.playerID(peer)
	if !ok {
		return
	}
	control := len(data) >= headerSize && data[5] != packetClientTransform
	if !server.state.allowPacket(playerID, control, time.Now()) {
		server.rejectPeer(peer)
		return
	}
	if server.managed != nil && len(data) >= headerSize && data[5] == packetTimePing {
		if channel != 0 {
			server.rejectPeer(peer)
			return
		}
		clientMS, err := decodeTimePing(data)
		if err != nil {
			server.rejectPeer(peer)
			return
		}
		server.sendReliable(peer, encodeTimePong(clientMS, server.clockMS(time.Now())))
		return
	}
	if server.managed != nil {
		if channel != 1 && len(data) >= headerSize && data[5] != packetClientTransform {
			server.rejectPeer(peer)
			return
		}
		switch data[5] {
		case packetMapSelect, packetSetRules:
			server.rejectPeer(peer)
			return
		case packetReady, packetRetry, packetFinish, packetDeath, packetNativeNotReady:
			round, generation, err := decodeMatchAction(data, data[5])
			if err != nil || channel != 1 {
				server.rejectPeer(peer)
				return
			}
			ok := false
			lifecycle := byte(0)
			switch data[5] {
			case packetReady:
				ok = server.managed.Ready(playerID, round)
				lifecycle = lifecycleReady
			case packetNativeNotReady:
				ok = server.managed.NativeNotReady(playerID, round, generation)
			case packetRetry:
				if generation, ok = server.managed.Retry(playerID, round, generation); ok {
					server.sendSpawnGrant(peer, playerID, generation)
				}
			case packetFinish:
				if server.managed.config.HasFinishBounds {
					now := time.Now()
					ok = server.state.managedFinishPoseValid(playerID, server.managed.config.MapEpoch, round, generation, server.managed.config.FinishMin, server.managed.config.FinishMax, now) && server.managed.Finish(playerID, round, generation, now)
				}
				lifecycle = lifecycleFinished
			case packetDeath:
				ok = server.managed.Death(playerID, round, generation)
				if server.managed.config.Mode == "one_life" {
					lifecycle = lifecycleEliminated
				}
			}
			if !ok {
				return
			}
			if lifecycle != 0 {
				for _, recipient := range server.state.allPeers() {
					server.sendReliable(recipient, encodeLifecycle(playerID, round, generation, lifecycle))
				}
			}
			server.broadcastManagedState()
			return
		}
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
	now := time.Now()
	if server.managed != nil && !server.managed.TransformAllowed(playerID, transform.RoundID, transform.SpawnGeneration) {
		return
	}
	bumps, result := server.state.applyTransformAt(playerID, transform, now)
	if result != transformAccepted {
		if result == transformRejected {
			if correction, ok := server.state.correctionTransform(playerID, transform.MapEpoch, now); ok {
				server.beginReliableBatch()
				defer server.finishReliableBatch()
				server.sendReliableOnChannel(peer, encodeServerTransform(playerID, correction), 0)
			}
		}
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

func (server *enetServer) tickManaged(now time.Time) {
	server.managedMu.Lock()
	setup := server.pendingManaged
	server.pendingManaged = nil
	server.managedMu.Unlock()
	if setup != nil {
		server.managedMu.Lock()
		server.managed, server.admissionValidator, server.admissionCommit = setup.runtime, setup.validator, setup.commit
		server.managedMu.Unlock()
		server.state.setManagedMap(setup.runtime.config.MapID, setup.runtime.config.MapEpoch)
	}
	if server.managed == nil {
		return
	}
	for peer, since := range server.pendingPeers {
		if now.Sub(since) > 10*time.Second {
			server.rejectPeer(peer)
		}
	}
	changed, grant := server.managed.Tick(now)
	if config, rotated := server.managed.ConsumeMapChange(); rotated {
		server.state.setManagedMap(config.MapID, config.MapEpoch)
		for _, peer := range server.state.allPeers() {
			server.sendReliable(peer, encodeSessionState(server.state.sessionSnapshot()))
		}
	}
	phase, _, _, _, _, _ := server.managed.State()
	if phase == matchRacing && server.lastManagedPhase != matchRacing {
		server.state.setManagedRaceClock(true, now)
	}
	if phase != matchRacing {
		server.state.setManagedRaceClock(false, now)
	}
	server.lastManagedPhase = phase
	if changed {
		server.broadcastManagedState()
		phase, round, deadline, _, _, _ := server.managed.State()
		server.managedMu.Lock()
		reporter := server.managedReporter
		server.managedMu.Unlock()
		if reporter != nil {
			reporter(phase, round, deadline, server.managed.config.MapID)
		}
	}
	if grant {
		for id, peer := range server.state.peers {
			if p := server.managed.Player(id); p != nil {
				server.sendSpawnGrant(peer, id, p.SpawnGeneration)
			}
		}
	}
}
func (server *enetServer) broadcastManagedState() {
	if server.managed == nil {
		return
	}
	for _, peer := range server.state.allPeers() {
		server.sendManagedState(peer)
	}
}
func (server *enetServer) sendManagedState(peer enet.Peer) {
	if server.managed == nil {
		return
	}
	phase, round, deadline, raceStart, mapID, epoch := server.managed.State()
	deadlineMS := uint64(0)
	if !deadline.IsZero() {
		deadlineMS = server.clockMS(deadline)
	}
	mode := byte(0)
	if server.managed.config.Mode == "one_life" {
		mode = 1
	}
	raceStartMS := uint64(0)
	if !raceStart.IsZero() {
		raceStartMS = server.clockMS(raceStart)
	}
	payload := encodeMatchState(phase, round, epoch, deadlineMS, raceStartMS, mapID, mode)
	server.sendReliable(peer, payload)
}
func (server *enetServer) sendSpawnGrant(peer enet.Peer, id, generation uint32) {
	if server.managed == nil {
		return
	}
	_, round, _, _, _, epoch := server.managed.State()
	pose := server.managed.config.Start
	pose.MapEpoch = epoch
	pose.RoundID = round
	pose.SpawnGeneration = generation
	server.state.grantManagedSpawn(id, pose)
	server.sendReliable(peer, encodeSpawnGrant(id, round, generation, epoch, pose))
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
	server.sendReliableOnChannel(peer, data, 1)
}

func (server *enetServer) sendReliableOnChannel(peer enet.Peer, data []byte, channel uint8) {
	if err := peer.SendBytes(data, channel, enet.PacketFlagReliable); err != nil {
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
