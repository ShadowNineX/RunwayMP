package main

import "time"

// Small bursts allow joining and changing a loadout, while sustained updates
// cannot flood reliable broadcasts or force every client to keep loading assets.
type appearanceRate struct {
	tokens  float64
	updated time.Time
}

func (rate *appearanceRate) allow(now time.Time) bool {
	if rate.updated.IsZero() {
		rate.tokens = 5
	} else if elapsed := now.Sub(rate.updated).Seconds(); elapsed > 0 {
		rate.tokens = min(5, rate.tokens+elapsed)
	}
	rate.updated = now
	if rate.tokens < 1 {
		return false
	}
	rate.tokens--
	return true
}

func (state *ServerState) allowAppearance(playerID uint32) bool {
	state.mu.Lock()
	defer state.mu.Unlock()
	player := state.Players[playerID]
	return player != nil && player.appearanceRate.allow(time.Now())
}
