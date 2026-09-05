package main

import (
	"math"
	"time"
)

const (
	carBumpRadiusCM     float32 = 160
	carBumpVerticalCM   float32 = 180
	carBumpMaxDeltaCMPS float32 = 300
	carBumpRateCMPS     float32 = 1200
	carBumpCooldown             = 150 * time.Millisecond
	carBumpSampleFresh          = 200 * time.Millisecond
)

func worldPosition(origin [3]int32, position [3]float32) [3]float64 {
	return [3]float64{float64(origin[0]) + float64(position[0]), float64(origin[1]) + float64(position[1]), float64(origin[2]) + float64(position[2])}
}

func distance3(a, b [3]float64) float64 {
	dx, dy, dz := a[0]-b[0], a[1]-b[1], a[2]-b[2]
	return math.Sqrt(dx*dx + dy*dy + dz*dz)
}

func bumpPairKey(a, b uint32) [2]uint32 {
	if a > b {
		a, b = b, a
	}
	return [2]uint32{a, b}
}

func (state *ServerState) allowBumpLocked(player *PlayerState, requested float32, now time.Time) float32 {
	if player.BumpWindowAt.IsZero() || now.Sub(player.BumpWindowAt) >= time.Second {
		player.BumpWindowAt = now
		player.BumpWindowCMPS = 0
	}
	allowed := carBumpRateCMPS - player.BumpWindowCMPS
	if allowed <= 0 {
		return 0
	}
	if requested < allowed {
		allowed = requested
	}
	player.BumpWindowCMPS += allowed
	return allowed
}

func canCollide(player *PlayerState, epoch uint32, now time.Time) bool {
	return player != nil && player.HasTransform && player.HasPrevious && player.BumpCoherent &&
		player.MapEpoch == epoch && player.Animation.Flags&17 == 17 &&
		now.After(player.BumpEligibleAt) && now.Sub(player.LastSeen) <= carBumpSampleFresh
}

func (state *ServerState) findCarBumpsLocked(playerID uint32, now time.Time) []bumpTarget {
	if state.rules&ruleCarBumpsEnabled == 0 {
		return nil
	}
	player := state.Players[playerID]
	if !canCollide(player, state.mapEpoch, now) {
		return nil
	}
	targets := make([]bumpTarget, 0, 2)
	for otherID, other := range state.Players {
		if otherID == playerID || !canCollide(other, state.mapEpoch, now) {
			continue
		}
		key := bumpPairKey(playerID, otherID)
		if last := state.bumpPairs[key]; !last.IsZero() && now.Sub(last) < carBumpCooldown {
			continue
		}
		dx, dy := player.World[0]-other.World[0], player.World[1]-other.World[1]
		horizontal := math.Sqrt(dx*dx + dy*dy)
		if horizontal >= float64(carBumpRadiusCM*2) || math.Abs(player.World[2]-other.World[2]) > float64(carBumpVerticalCM) {
			continue
		}
		if horizontal < 1 {
			dx, dy, horizontal = 1, 0, 1
		}
		magnitude := float32(float64(carBumpRadiusCM*2) - horizontal)
		if magnitude < 25 {
			magnitude = 25
		}
		if magnitude > carBumpMaxDeltaCMPS {
			magnitude = carBumpMaxDeltaCMPS
		}
		// Both players receive exactly opposite, server-issued impulses.
		if player.BumpWindowAt.IsZero() || now.Sub(player.BumpWindowAt) >= time.Second {
			player.BumpWindowAt, player.BumpWindowCMPS = now, 0
		}
		if other.BumpWindowAt.IsZero() || now.Sub(other.BumpWindowAt) >= time.Second {
			other.BumpWindowAt, other.BumpWindowCMPS = now, 0
		}
		availablePlayer := carBumpRateCMPS - player.BumpWindowCMPS
		availableOther := carBumpRateCMPS - other.BumpWindowCMPS
		if availablePlayer <= 0 || availableOther <= 0 {
			continue
		}
		if availablePlayer < magnitude {
			magnitude = availablePlayer
		}
		if availableOther < magnitude {
			magnitude = availableOther
		}
		if magnitude <= 0 {
			continue
		}
		player.BumpWindowCMPS += magnitude
		other.BumpWindowCMPS += magnitude
		state.bumpPairs[key] = now
		state.nextBumpEvent++
		if state.nextBumpEvent == 0 {
			state.nextBumpEvent = 1
		}
		issuedMS := uint64(now.Sub(state.mapStarted).Milliseconds())
		velocity := [3]float32{float32(dx/horizontal) * magnitude, float32(dy/horizontal) * magnitude, 0}
		if peer := state.peers[playerID]; peer != nil {
			targets = append(targets, bumpTarget{peer, carBump{state.mapEpoch, state.nextBumpEvent, issuedMS, velocity}})
		}
		state.nextBumpEvent++
		if state.nextBumpEvent == 0 {
			state.nextBumpEvent = 1
		}
		velocity[0], velocity[1] = -velocity[0], -velocity[1]
		if peer := state.peers[otherID]; peer != nil {
			targets = append(targets, bumpTarget{peer, carBump{state.mapEpoch, state.nextBumpEvent, issuedMS, velocity}})
		}
	}
	return targets
}
