package main

import (
	"math"
	"sort"
	"strconv"
	"sync"
	"time"

	"github.com/codecat/go-enet"
)

type PlayerState struct {
	appearanceRate appearanceRate
	ID             uint32           `json:"id"`
	DisplayName    string           `json:"display_name"`
	Appearance     string           `json:"appearance"`
	MapEpoch       uint32           `json:"map_epoch"`
	Origin         [3]int32         `json:"origin"`
	Pos            [3]float32       `json:"pos"`
	Rot            [3]float32       `json:"rot"`
	Progress       float32          `json:"progress"`
	Animation      vehicleAnimation `json:"animation"`
	LastSeen       time.Time        `json:"-"`
	LastSequence   uint32           `json:"last_sequence"`
	HasTransform   bool             `json:"has_transform"`
	PreviousWorld  [3]float64       `json:"-"`
	World          [3]float64       `json:"-"`
	Velocity       [3]float64       `json:"-"`
	HasPrevious    bool             `json:"-"`
	BumpCoherent   bool             `json:"-"`
	BumpEligibleAt time.Time        `json:"-"`
	BumpWindowAt   time.Time        `json:"-"`
	BumpWindowCMPS float32          `json:"-"`
}

type playerNameSnapshot struct {
	PlayerID uint32
	Name     string
}
type playerAppearanceSnapshot struct {
	PlayerID   uint32
	Appearance string
}

type Lobby struct {
	ID          string   `json:"id"`
	Name        string   `json:"name"`
	HostID      uint32   `json:"host_id"`
	MapName     string   `json:"map_name"`
	MapEpoch    uint32   `json:"map_epoch"`
	MaxPlayers  int      `json:"max_players"`
	PlayerCount int      `json:"player_count"`
	PlayerIDs   []uint32 `json:"player_ids"`
}

type ServerState struct {
	mu             sync.RWMutex
	Players        map[uint32]*PlayerState
	peers          map[uint32]enet.Peer
	peerIDs        map[enet.Peer]uint32
	nextID         uint32
	hostID         uint32
	activeMapID    string
	mapEpoch       uint32
	mapStarted     time.Time
	rules          byte
	nextBumpEvent  uint32
	nextClockEvent uint32
	bumpPairs      map[[2]uint32]time.Time
}

func newServerState(configuredRules ...byte) *ServerState {
	rules := defaultRules
	if len(configuredRules) > 0 {
		rules = configuredRules[0]
	}
	return &ServerState{
		Players:   make(map[uint32]*PlayerState),
		peers:     make(map[uint32]enet.Peer),
		peerIDs:   make(map[enet.Peer]uint32),
		nextID:    1,
		rules:     rules,
		bumpPairs: make(map[[2]uint32]time.Time),
	}
}

func (state *ServerState) addPeer(peer enet.Peer) (uint32, uint32, []enet.Peer, []uint32, []playerNameSnapshot, []playerAppearanceSnapshot, sessionState) {
	state.mu.Lock()
	defer state.mu.Unlock()

	playerID := state.nextID
	for playerID == 0 || state.Players[playerID] != nil {
		playerID++
	}
	state.nextID = playerID + 1
	now := time.Now()
	state.Players[playerID] = &PlayerState{ID: playerID, DisplayName: defaultDisplayName(playerID), Progress: -1, LastSeen: now, BumpEligibleAt: now.Add(750 * time.Millisecond)}
	state.peers[playerID] = peer
	state.peerIDs[peer] = playerID
	if state.hostID == 0 {
		state.hostID = playerID
	}

	otherIDs := make([]uint32, 0, len(state.peers)-1)
	for id := range state.peers {
		if id != playerID {
			otherIDs = append(otherIDs, id)
		}
	}
	sort.Slice(otherIDs, func(i, j int) bool { return otherIDs[i] < otherIDs[j] })
	others := make([]enet.Peer, 0, len(otherIDs))
	for _, id := range otherIDs {
		others = append(others, state.peers[id])
	}
	names := make([]playerNameSnapshot, 0, len(otherIDs))
	appearances := make([]playerAppearanceSnapshot, 0, len(otherIDs))
	for _, id := range otherIDs {
		names = append(names, playerNameSnapshot{PlayerID: id, Name: state.Players[id].DisplayName})
		if state.Players[id].Appearance != "" {
			appearances = append(appearances, playerAppearanceSnapshot{PlayerID: id, Appearance: state.Players[id].Appearance})
		}
	}
	return playerID, uint32(len(state.Players)), others, otherIDs, names, appearances, state.sessionLocked()
}

func (state *ServerState) playerID(peer enet.Peer) (uint32, bool) {
	state.mu.RLock()
	defer state.mu.RUnlock()
	playerID, ok := state.peerIDs[peer]
	return playerID, ok
}

func (state *ServerState) removePeer(peer enet.Peer) (uint32, uint32, []enet.Peer, sessionState, bool, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()

	playerID, ok := state.peerIDs[peer]
	if !ok {
		return 0, uint32(len(state.Players)), nil, state.sessionLocked(), false, false
	}
	delete(state.peerIDs, peer)
	delete(state.peers, playerID)
	delete(state.Players, playerID)
	for pair := range state.bumpPairs {
		if pair[0] == playerID || pair[1] == playerID {
			delete(state.bumpPairs, pair)
		}
	}

	sessionChanged := false
	if len(state.Players) == 0 {
		state.hostID = 0
		state.activeMapID = ""
		state.mapEpoch = 0
		state.mapStarted = time.Time{}
		state.nextBumpEvent = 0
		state.bumpPairs = make(map[[2]uint32]time.Time)
		sessionChanged = true
	} else if playerID == state.hostID {
		state.hostID = smallestPlayerID(state.Players)
		sessionChanged = true
	}

	remainingIDs := make([]uint32, 0, len(state.peers))
	for id := range state.peers {
		remainingIDs = append(remainingIDs, id)
	}
	sort.Slice(remainingIDs, func(i, j int) bool { return remainingIDs[i] < remainingIDs[j] })
	remaining := make([]enet.Peer, 0, len(remainingIDs))
	for _, id := range remainingIDs {
		remaining = append(remaining, state.peers[id])
	}
	return playerID, uint32(len(state.Players)), remaining, state.sessionLocked(), sessionChanged, true
}

func (state *ServerState) selectMap(playerID uint32, mapID string) (sessionState, bool, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()

	if playerID == 0 || playerID != state.hostID {
		return state.sessionLocked(), false, false
	}
	if mapID == state.activeMapID {
		return state.sessionLocked(), false, true
	}
	state.activeMapID = mapID
	state.mapEpoch++
	if state.mapEpoch == 0 {
		state.mapEpoch = 1
	}
	if mapID == "" {
		state.mapStarted = time.Time{}
	} else {
		state.mapStarted = time.Now()
	}
	state.nextClockEvent = 0
	state.nextBumpEvent = 0
	for _, player := range state.Players {
		player.MapEpoch = 0
		player.LastSequence = 0
		player.HasTransform = false
		player.Progress = -1
		player.HasPrevious = false
		player.BumpCoherent = false
		player.BumpEligibleAt = time.Now().Add(750 * time.Millisecond)
	}
	state.bumpPairs = make(map[[2]uint32]time.Time)
	return state.sessionLocked(), true, true
}

func (state *ServerState) setRules(playerID uint32, rules byte) (sessionState, bool, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()

	if playerID == 0 || playerID != state.hostID {
		return state.sessionLocked(), false, false
	}
	if rules == state.rules {
		return state.sessionLocked(), false, true
	}
	state.rules = rules
	if rules&ruleCarBumpsEnabled == 0 {
		state.bumpPairs = make(map[[2]uint32]time.Time)
		for _, player := range state.Players {
			player.BumpWindowAt = time.Time{}
			player.BumpWindowCMPS = 0
		}
	}
	return state.sessionLocked(), true, true
}

func (state *ServerState) setDisplayName(playerID uint32, name string) (string, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()

	player := state.Players[playerID]
	if player == nil || player.DisplayName == name {
		return "", false
	}
	player.DisplayName = name
	return name, true
}

func (state *ServerState) setAppearance(playerID uint32, appearance string) (string, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()
	player := state.Players[playerID]
	if player == nil || player.Appearance == appearance {
		return "", false
	}
	player.Appearance = appearance
	return appearance, true
}

type bumpTarget struct {
	peer enet.Peer
	bump carBump
}

func (state *ServerState) applyTransform(playerID uint32, packet clientTransform) ([]bumpTarget, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()

	player := state.Players[playerID]
	if player == nil || state.activeMapID == "" || packet.MapEpoch == 0 || packet.MapEpoch != state.mapEpoch {
		return nil, false
	}
	if player.HasTransform && !sequenceIsNewer(packet.Sequence, player.LastSequence) {
		return nil, false
	}
	now := time.Now()
	world := worldPosition(packet.Origin, packet.Pos)
	if player.HasTransform {
		deltaSeconds := now.Sub(player.LastSeen).Seconds()
		step := distance3(world, player.World)
		player.BumpCoherent = deltaSeconds > 0 && deltaSeconds <= 0.2 && step <= 2500
		if player.BumpCoherent {
			for i := range 3 {
				player.Velocity[i] = (world[i] - player.World[i]) / deltaSeconds
				if math.Abs(player.Velocity[i]) > 30000 {
					player.BumpCoherent = false
				}
			}
		}
		if !player.BumpCoherent {
			// A respawn, origin correction, or implausible movement must provide
			// fresh samples and wait before it can become a collision target again.
			player.BumpEligibleAt = now.Add(750 * time.Millisecond)
		}
		player.PreviousWorld = player.World
		player.HasPrevious = true
	} else {
		player.BumpCoherent = false
	}

	player.MapEpoch = packet.MapEpoch
	player.Origin = packet.Origin
	player.Pos = packet.Pos
	player.World = world
	player.Rot = packet.Rot
	player.Progress = packet.Progress
	player.Animation = packet.Animation
	player.LastSeen = now
	player.LastSequence = packet.Sequence
	player.HasTransform = true
	if packet.Animation.Flags&17 != 17 {
		player.BumpEligibleAt = now.Add(750 * time.Millisecond)
	}
	if state.rules&ruleCarBumpsEnabled == 0 {
		return nil, true
	}
	return state.findCarBumpsLocked(playerID, now), true
}

// The sender reports lifecycle state, but it cannot bypass the server's
// coherence, map, freshness and respawn checks to create a solid remote car.
func (state *ServerState) collisionEligible(playerID, epoch uint32) bool {
	state.mu.RLock()
	defer state.mu.RUnlock()
	return state.rules&ruleCarBumpsEnabled != 0 && epoch == state.mapEpoch &&
		canCollide(state.Players[playerID], epoch, time.Now())
}

func defaultDisplayName(playerID uint32) string {
	return "Player " + strconv.FormatUint(uint64(playerID), 10)
}

func (state *ServerState) matchingPlayerIDs(senderID, mapEpoch uint32) []uint32 {
	state.mu.RLock()
	defer state.mu.RUnlock()

	ids := make([]uint32, 0, len(state.Players))
	for id, player := range state.Players {
		if id != senderID && player.HasTransform && player.MapEpoch == mapEpoch {
			ids = append(ids, id)
		}
	}
	sort.Slice(ids, func(i, j int) bool { return ids[i] < ids[j] })
	return ids
}

func (state *ServerState) peersForIDs(ids []uint32) []enet.Peer {
	state.mu.RLock()
	defer state.mu.RUnlock()

	peers := make([]enet.Peer, 0, len(ids))
	for _, id := range ids {
		if peer := state.peers[id]; peer != nil {
			peers = append(peers, peer)
		}
	}
	return peers
}

func (state *ServerState) allPeers() []enet.Peer {
	state.mu.RLock()
	defer state.mu.RUnlock()

	ids := make([]uint32, 0, len(state.peers))
	for id := range state.peers {
		ids = append(ids, id)
	}
	sort.Slice(ids, func(i, j int) bool { return ids[i] < ids[j] })
	peers := make([]enet.Peer, 0, len(ids))
	for _, id := range ids {
		peers = append(peers, state.peers[id])
	}
	return peers
}

func (state *ServerState) sessionSnapshot() sessionState {
	state.mu.RLock()
	defer state.mu.RUnlock()
	return state.sessionLocked()
}

func (state *ServerState) levelClock(now time.Time) (levelClock, []enet.Peer, bool) {
	state.mu.Lock()
	defer state.mu.Unlock()
	if state.activeMapID == "" || state.mapEpoch == 0 || state.mapStarted.IsZero() {
		return levelClock{}, nil, false
	}
	state.nextClockEvent++
	if state.nextClockEvent == 0 {
		state.nextClockEvent = 1
	}
	ids := make([]uint32, 0, len(state.peers))
	for id := range state.peers {
		ids = append(ids, id)
	}
	sort.Slice(ids, func(i, j int) bool { return ids[i] < ids[j] })
	peers := make([]enet.Peer, 0, len(ids))
	for _, id := range ids {
		peers = append(peers, state.peers[id])
	}
	return levelClock{MapEpoch: state.mapEpoch, EventSequence: state.nextClockEvent, ElapsedMS: uint64(now.Sub(state.mapStarted).Milliseconds())}, peers, true
}

func (state *ServerState) playerSnapshot() []PlayerState {
	state.mu.RLock()
	defer state.mu.RUnlock()

	players := make([]PlayerState, 0, len(state.Players))
	for _, player := range state.Players {
		players = append(players, *player)
	}
	sort.Slice(players, func(i, j int) bool { return players[i].ID < players[j].ID })
	return players
}

func (state *ServerState) lobbySnapshot(config ServerConfig) Lobby {
	state.mu.RLock()
	defer state.mu.RUnlock()

	ids := make([]uint32, 0, len(state.Players))
	for id := range state.Players {
		ids = append(ids, id)
	}
	sort.Slice(ids, func(i, j int) bool { return ids[i] < ids[j] })
	session := state.sessionLocked()
	return Lobby{
		ID:          "default",
		Name:        config.ServerName,
		HostID:      session.HostID,
		MapName:     session.MapID,
		MapEpoch:    session.MapEpoch,
		MaxPlayers:  config.MaxPlayers,
		PlayerCount: len(ids),
		PlayerIDs:   ids,
	}
}

func (state *ServerState) sessionLocked() sessionState {
	return sessionState{
		HostID:      state.hostID,
		PlayerCount: uint32(len(state.Players)),
		MapEpoch:    state.mapEpoch,
		Rules:       state.rules,
		MapID:       state.activeMapID,
	}
}

func smallestPlayerID(players map[uint32]*PlayerState) uint32 {
	var smallest uint32
	for id := range players {
		if smallest == 0 || id < smallest {
			smallest = id
		}
	}
	return smallest
}
