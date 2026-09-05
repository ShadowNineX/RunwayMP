package main

import (
	"testing"
	"time"
)

func bumpTestState(now time.Time) *ServerState {
	state := newServerState(defaultRules | ruleCarBumpsEnabled)
	state.activeMapID = "level1-01"
	state.mapEpoch = 1
	state.mapStarted = now.Add(-time.Second)
	state.hostID = 1
	state.Players[1] = &PlayerState{ID: 1, MapEpoch: 1, HasTransform: true, HasPrevious: true, BumpCoherent: true, BumpEligibleAt: now.Add(-time.Second), LastSeen: now, Animation: vehicleAnimation{Flags: 17}}
	state.Players[2] = &PlayerState{ID: 2, MapEpoch: 1, HasTransform: true, HasPrevious: true, BumpCoherent: true, BumpEligibleAt: now.Add(-time.Second), LastSeen: now, Animation: vehicleAnimation{Flags: 17}}
	return state
}

func TestCarBumpSolverBoundariesAndCooldown(t *testing.T) {
	now := time.Now()
	state := bumpTestState(now)
	first, second := state.Players[1], state.Players[2]
	state.peers[1], state.peers[2] = &testPeer{}, &testPeer{}
	first.World, second.World = [3]float64{0, 0, 0}, [3]float64{1000, 0, 0}
	if bumps := state.findCarBumpsLocked(1, now); len(bumps) != 0 {
		t.Fatal("far cars bumped")
	}
	second.World = [3]float64{100, 0, 500}
	if bumps := state.findCarBumpsLocked(1, now); len(bumps) != 0 {
		t.Fatal("cars on separate vertical track parts bumped")
	}
	second.World = [3]float64{100, 0, 0}
	bumps := state.findCarBumpsLocked(1, now)
	if len(bumps) != 2 {
		t.Fatalf("overlap returned %d bump targets", len(bumps))
	}
	if bumps[0].bump.DeltaVelocity[0] != -bumps[1].bump.DeltaVelocity[0] || bumps[0].bump.DeltaVelocity[1] != -bumps[1].bump.DeltaVelocity[1] {
		t.Fatal("bump impulses were not symmetric")
	}
	if bumps[0].bump.DeltaVelocity[0] > carBumpMaxDeltaCMPS || bumps[0].bump.DeltaVelocity[0] < -carBumpMaxDeltaCMPS {
		t.Fatal("bump impulse exceeded cap")
	}
	if bumps := state.findCarBumpsLocked(1, now.Add(carBumpCooldown-time.Millisecond)); len(bumps) != 0 {
		t.Fatal("pair cooldown did not suppress duplicate bump")
	}
}

func TestCarBumpSolverRejectsStaleSnappedDisabledAndWrongEpoch(t *testing.T) {
	now := time.Now()
	state := bumpTestState(now)
	state.peers[1], state.peers[2] = &testPeer{}, &testPeer{}
	state.Players[1].World, state.Players[2].World = [3]float64{}, [3]float64{100, 0, 0}
	state.Players[2].LastSeen = now.Add(-carBumpSampleFresh - time.Millisecond)
	if bumps := state.findCarBumpsLocked(1, now); len(bumps) != 0 {
		t.Fatal("stale car bumped")
	}
	state.Players[2].LastSeen = now
	state.Players[2].BumpCoherent = false
	if bumps := state.findCarBumpsLocked(1, now); len(bumps) != 0 {
		t.Fatal("snapped car bumped")
	}
	state.Players[2].BumpCoherent = true
	state.Players[2].MapEpoch = 2
	if bumps := state.findCarBumpsLocked(1, now); len(bumps) != 0 {
		t.Fatal("wrong-epoch car bumped")
	}
	state.Players[2].MapEpoch = 1
	state.rules = defaultRules
	if bumps := state.findCarBumpsLocked(1, now); len(bumps) != 0 {
		t.Fatal("disabled rule bumped")
	}
}

func TestRelayedContactEligibilityRequiresServerValidation(t *testing.T) {
	now := time.Now()
	state := bumpTestState(now)
	if !state.collisionEligible(1, 1) {
		t.Fatal("coherent live car cannot make contact")
	}
	state.Players[1].BumpCoherent = false
	if state.collisionEligible(1, 1) {
		t.Fatal("client eligibility flag bypassed server motion validation")
	}
	state.Players[1].BumpCoherent = true
	state.Players[1].Animation.Flags = 1
	if state.collisionEligible(1, 1) {
		t.Fatal("inactive lifecycle remained solid")
	}
	state.Players[1].Animation.Flags = 17
	state.Players[1].BumpEligibleAt = now.Add(time.Second)
	if state.collisionEligible(1, 1) {
		t.Fatal("respawning car bypassed grace")
	}
	state.Players[1].BumpEligibleAt = now.Add(-time.Second)
	if state.collisionEligible(1, 2) {
		t.Fatal("wrong epoch contact eligible")
	}
	state.rules = defaultRules
	if state.collisionEligible(1, 1) {
		t.Fatal("disabled host rule permitted contact")
	}
}
