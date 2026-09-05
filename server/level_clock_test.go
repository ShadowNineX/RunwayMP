package main

import (
	"testing"
	"time"
)

func TestLevelClockSurvivesLateJoinRulesAndHostTransfer(t *testing.T) {
	state := newServerState(defaultRules)
	host, guest := &testPeer{}, &testPeer{}
	hostID, _, _, _, _, _, _ := state.addPeer(host)
	state.selectMap(hostID, "level1-01")
	started := state.mapStarted
	first, _, ok := state.levelClock(started.Add(10 * time.Second))
	if !ok || first.ElapsedMS != 10000 {
		t.Fatal("level clock did not start from server map selection")
	}
	guestID, _, _, _, _, _, _ := state.addPeer(guest)
	if _, _, authorized := state.selectMap(guestID, "level1-02"); authorized {
		t.Fatal("guest changed the map clock")
	}
	state.setRules(hostID, 0)
	state.selectMap(hostID, "level1-01") // Same-map refresh/local restart cannot rewind it.
	state.removePeer(host)
	second, peers, ok := state.levelClock(started.Add(15 * time.Second))
	if !ok || second.ElapsedMS != 15000 || second.MapEpoch != first.MapEpoch ||
		second.EventSequence <= first.EventSequence || len(peers) != 1 || peers[0] != guest ||
		state.hostID != guestID || !state.mapStarted.Equal(started) {
		t.Fatal("late join, rules, same-map selection or host transfer reset shared phase")
	}
	state.selectMap(guestID, "level1-02")
	third, _, ok := state.levelClock(state.mapStarted.Add(250 * time.Millisecond))
	if !ok || third.MapEpoch == first.MapEpoch || third.ElapsedMS != 250 {
		t.Fatal("new map did not get a fresh level clock")
	}
	state.selectMap(guestID, "")
	if _, _, ok := state.levelClock(time.Now()); ok {
		t.Fatal("lobby continued emitting obstacle time")
	}
}
