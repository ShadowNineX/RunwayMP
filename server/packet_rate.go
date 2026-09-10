package main

import "time"

// Well above the client's 30 Hz send rate, with room for queued network bursts.
// The budget covers control packets too, which can amplify into reliable fanout.
type packetRate struct {
	tokens  float64
	updated time.Time
}

func (rate *packetRate) allow(now time.Time) bool {
	return rate.allowBudget(now, 480, 240)
}

func (rate *packetRate) allowBudget(now time.Time, burst, perSecond float64) bool {
	if rate.updated.IsZero() {
		rate.tokens = burst
		rate.updated = now
	} else if elapsed := now.Sub(rate.updated).Seconds(); elapsed > 0 {
		rate.tokens = min(burst, rate.tokens+perSecond*elapsed)
		rate.updated = now
	}
	if rate.tokens < 1 {
		return false
	}
	rate.tokens--
	return true
}

func (state *ServerState) allowPacket(playerID uint32, control bool, now time.Time) bool {
	state.mu.Lock()
	defer state.mu.Unlock()
	player := state.Players[playerID]
	return player != nil && player.packetRate.allow(now) &&
		(!control || player.controlRate.allowBudget(now, 20, 5))
}
