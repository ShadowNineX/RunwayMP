package main

import (
	"errors"
	"math"
	"sync"
	"time"
)

// ManagedMatchConfig is supplied by the master service. Its map and spawn pose
// are catalog data; no connected client is allowed to choose either value.
type ManagedMatchConfig struct {
	RoomID, WorkerID, Mode, MapID           string
	MapEpoch                                uint32
	Start                                   clientTransform
	FinishMin, FinishMax                    [3]float64
	HasFinishBounds                         bool
	ManualStart                             bool
	MinPlayers, MaxPlayers                  int
	RaceLimit, FinishGrace, ResultsDuration time.Duration
}

func (c *ManagedMatchConfig) normalize() error {
	if c.RoomID == "" || c.WorkerID == "" || !validMapID(c.MapID) || !validTransform(c.Start) {
		return errors.New("invalid managed match configuration")
	}
	if c.MinPlayers < 1 {
		c.MinPlayers = 2
	}
	if c.MaxPlayers == 0 {
		c.MaxPlayers = 8
	}
	if c.HasFinishBounds {
		for i := range 3 {
			if math.IsNaN(c.FinishMin[i]) || math.IsNaN(c.FinishMax[i]) || math.IsInf(c.FinishMin[i], 0) || math.IsInf(c.FinishMax[i], 0) || c.FinishMin[i] > c.FinishMax[i] || math.Abs(c.FinishMin[i]) > maxAbsolutePositionCM || math.Abs(c.FinishMax[i]) > maxAbsolutePositionCM {
				return errors.New("invalid finish bounds")
			}
		}
	}
	if c.MaxPlayers < c.MinPlayers || c.MaxPlayers > 8 {
		return errors.New("invalid managed player capacity")
	}
	if c.RaceLimit <= 0 {
		c.RaceLimit = 180 * time.Second
	}
	if c.FinishGrace <= 0 {
		c.FinishGrace = 30 * time.Second
	}
	if c.ResultsDuration <= 0 {
		c.ResultsDuration = 15 * time.Second
	}
	if c.MapEpoch == 0 {
		c.MapEpoch = 1
	}
	c.Start.MapEpoch = c.MapEpoch
	return nil
}

type managedPlayer struct {
	SteamID                                             string
	Ready, Finished, Eliminated, Connected, WaitingNext bool
	SpawnGeneration                                     uint32
}
type managedCommand struct {
	Kind string
	At   time.Time
}

// MatchRuntime contains no ENet calls. enetServer invokes it only from its run
// goroutine, so phase changes and packet fan-out remain serialized with ENet.
type MatchRuntime struct {
	config         ManagedMatchConfig
	phase          matchPhase
	roundID        uint32
	deadline       time.Time
	raceStarted    time.Time
	players        map[uint32]*managedPlayer
	commands       []managedCommand
	pendingMap     *ManagedMatchConfig
	startRequested bool
	mapChanged     bool
	configured     bool
	mu             sync.Mutex
}

func NewMatchRuntime(config ManagedMatchConfig) (*MatchRuntime, error) {
	if err := config.normalize(); err != nil {
		return nil, err
	}
	return &MatchRuntime{config: config, phase: matchWaiting, players: make(map[uint32]*managedPlayer), configured: true}, nil
}
func (m *MatchRuntime) Queue(kind string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if len(m.commands) < 32 {
		m.commands = append(m.commands, managedCommand{kind, time.Now()})
	}
}
func (m *MatchRuntime) SetNextMap(config ManagedMatchConfig) error {
	if err := config.normalize(); err != nil {
		return err
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if config.MapEpoch <= m.config.MapEpoch {
		config.MapEpoch = m.config.MapEpoch + 1
		if config.MapEpoch == 0 {
			config.MapEpoch = 1
		}
		config.Start.MapEpoch = config.MapEpoch
	}
	m.pendingMap = &config
	return nil
}
func (m *MatchRuntime) ConsumeMapChange() (ManagedMatchConfig, bool) {
	if !m.mapChanged {
		return ManagedMatchConfig{}, false
	}
	m.mapChanged = false
	return m.config, true
}
func (m *MatchRuntime) Bind(id uint32, steamID string) bool {
	if !m.configured || steamID == "" {
		return false
	}
	for oldID, player := range m.players {
		if player.SteamID == steamID {
			if player.Connected {
				return false
			}
			delete(m.players, oldID)
			player.Connected = true
			if m.phase == matchWaiting || m.phase == matchLoading {
				player.WaitingNext = false
				player.Ready = false
			}
			m.players[id] = player
			return true
		}
	}
	if len(m.players) >= m.config.MaxPlayers {
		return false
	}
	m.players[id] = &managedPlayer{SteamID: steamID, Connected: true, WaitingNext: m.phase == matchRacing || m.phase == matchResults}
	return true
}
func (m *MatchRuntime) Remove(id uint32) {
	if p := m.players[id]; p != nil {
		p.Connected = false
		p.Ready = false
		if m.phase == matchRacing {
			p.WaitingNext = true
		}
	}
} // retain identity/round state across reconnect.
func (m *MatchRuntime) Reconnect(id uint32, steamID string) bool {
	return m.Bind(id, steamID)
}
func (m *MatchRuntime) Forget(id uint32) { delete(m.players, id) }
func (m *MatchRuntime) Ready(id uint32, round uint32) bool {
	p := m.players[id]
	if p == nil || !p.Connected || p.WaitingNext || (m.phase != matchWaiting && m.phase != matchLoading) || (round != 0 && round != m.roundID) {
		return false
	}
	p.Ready = true
	return true
}

// NativeNotReady withdraws a player's game-world readiness lease. It is safe
// to accept a pre-grant observation during staging: the authenticated peer can
// only make its own lease less permissive, and the reliable control channel
// orders this withdrawal before any later fresh Ready.
func (m *MatchRuntime) NativeNotReady(id, round, generation uint32) bool {
	p := m.players[id]
	if p == nil || !p.Connected || !p.Ready {
		return false
	}
	switch m.phase {
	case matchWaiting, matchLoading:
		if generation != 0 || (round != 0 && round != m.roundID) {
			return false
		}
		p.Ready = false
		return true
	case matchStaging:
		// A client may have loaded the previous state immediately before the
		// worker created this round, so its round/generation can still be zero.
		// Do not permit a future lease to revoke this one.
		if round > m.roundID || generation > p.SpawnGeneration {
			return false
		}
		p.Ready = false
		m.phase = matchWaiting
		m.deadline = time.Time{}
		// The owner's requested start remains pending; only a new verified
		// Ready can create a replacement round and grants.
		m.startRequested = m.config.ManualStart
		return true
	case matchRacing:
		// The worker may have advanced to racing before the client received the
		// grant. A stale observed lease can only revoke this authenticated
		// player's authority; it must not leave the server-side Ready lease live.
		if round > m.roundID || generation > p.SpawnGeneration {
			return false
		}
		p.Ready = false
		p.WaitingNext = true
		return true
	default:
		return false
	}
}
func (m *MatchRuntime) Retry(id, round, generation uint32) (uint32, bool) {
	p := m.players[id]
	if p == nil || !p.Connected || p.WaitingNext || p.Finished || p.Eliminated || m.config.Mode == "one_life" || m.phase != matchRacing || round != m.roundID || generation != p.SpawnGeneration {
		return 0, false
	}
	p.SpawnGeneration++
	return p.SpawnGeneration, true
}
func (m *MatchRuntime) Death(id, round, generation uint32) bool {
	p := m.players[id]
	if p == nil || !p.Connected || p.WaitingNext || p.Finished || p.Eliminated || m.phase != matchRacing || round != m.roundID || generation != p.SpawnGeneration {
		return false
	}
	if m.config.Mode == "one_life" {
		p.Eliminated = true
	}
	return true
}
func (m *MatchRuntime) Finish(id, round, generation uint32, now time.Time) bool {
	p := m.players[id]
	if p == nil || !p.Connected || p.WaitingNext || p.Finished || m.phase != matchRacing || round != m.roundID || generation != p.SpawnGeneration || p.Eliminated {
		return false
	}
	p.Finished = true
	grace := now.Add(m.config.FinishGrace)
	if m.deadline.IsZero() || grace.Before(m.deadline) {
		m.deadline = grace
	}
	return true
}
func (m *MatchRuntime) TransformAllowed(id, round, generation uint32) bool {
	p := m.players[id]
	return p != nil && p.Connected && !p.WaitingNext && m.phase == matchRacing && !p.Eliminated && !p.Finished && round == m.roundID && generation == p.SpawnGeneration
}
func (m *MatchRuntime) Tick(now time.Time) (changed bool, grant bool) {
	m.mu.Lock()
	commands := m.commands
	m.commands = nil
	pendingMap := m.pendingMap
	if (m.phase == matchWaiting || m.phase == matchResults || m.phase == matchPreparing) && pendingMap != nil {
		m.pendingMap = nil
	}
	m.mu.Unlock()
	if pendingMap != nil && (m.phase == matchWaiting || m.phase == matchResults || m.phase == matchPreparing) {
		m.config = *pendingMap
		m.phase = matchWaiting
		m.startRequested = false
		m.deadline = time.Time{}
		m.raceStarted = time.Time{}
		for _, p := range m.players {
			p.Ready = false
			p.Finished = false
			p.Eliminated = false
			p.WaitingNext = false
			p.SpawnGeneration = 0
		}
		m.mapChanged = true
		return true, false
	}
	for _, cmd := range commands {
		if cmd.Kind == "prepare" && m.phase == matchWaiting {
			m.phase = matchLoading
			changed = true
		}
		if cmd.Kind == "start" && (m.phase == matchWaiting || m.phase == matchLoading) {
			m.startRequested = true
		}
		if cmd.Kind == "cancel_start" || cmd.Kind == "leave" {
			m.startRequested = false
		}
	}
	if m.config.ManualStart && m.startRequested && (m.phase == matchWaiting || m.phase == matchLoading) && m.readyToStart() {
		m.beginStaging(now)
		changed = true
		grant = true
	}
	if !m.config.ManualStart && (m.phase == matchWaiting || m.phase == matchLoading) && m.readyToStart() {
		{
			m.beginStaging(now)
			changed = true
			grant = true
		}
	}
	if m.phase == matchStaging && !now.Before(m.deadline) {
		if !m.readyToStart() {
			m.phase = matchWaiting
			m.deadline = time.Time{}
			return true, false
		}
		m.phase = matchRacing
		m.deadline = now.Add(m.config.RaceLimit)
		m.raceStarted = now
		return true, grant
	}
	if m.phase == matchRacing {
		allDone := true
		hasConnected := false
		for _, p := range m.players {
			if !p.Connected || p.WaitingNext {
				continue
			}
			hasConnected = true
			allDone = allDone && (p.Finished || p.Eliminated)
		}
		if hasConnected && allDone {
			m.phase = matchResults
			m.deadline = now.Add(m.config.ResultsDuration)
			changed = true
		} else if !now.Before(m.deadline) {
			m.phase = matchResults
			m.deadline = now.Add(m.config.ResultsDuration)
			changed = true
		}
	}
	if m.phase == matchResults && !now.Before(m.deadline) {
		m.phase = matchPreparing
		for _, p := range m.players {
			if !p.Connected {
				continue
			}
			p.Ready = false
			p.WaitingNext = false
		}
		changed = true
	}
	return changed, grant
}
func (m *MatchRuntime) beginStaging(now time.Time) {
	m.phase = matchStaging
	m.startRequested = false
	m.deadline = now.Add(3 * time.Second)
	m.roundID++
	if m.roundID == 0 {
		m.roundID = 1
	}
	for _, p := range m.players {
		if !p.Connected {
			continue
		}
		if !p.Ready {
			p.WaitingNext = true
			continue
		}
		p.SpawnGeneration++
		p.Finished = false
		p.Eliminated = false
	}
}
func (m *MatchRuntime) readyToStart() bool {
	count := 0
	for _, p := range m.players {
		if p.Connected && !p.WaitingNext && p.Ready {
			count++
		}
	}
	return count >= m.config.MinPlayers
}
func (m *MatchRuntime) State() (matchPhase, uint32, time.Time, time.Time, string, uint32) {
	return m.phase, m.roundID, m.deadline, m.raceStarted, m.config.MapID, m.config.MapEpoch
}
func (m *MatchRuntime) Player(id uint32) *managedPlayer { return m.players[id] }
