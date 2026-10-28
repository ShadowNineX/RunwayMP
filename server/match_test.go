package main

import (
	"testing"
	"time"
)

func managedTestRuntime(t *testing.T, mode string) *MatchRuntime {
	t.Helper()
	m, err := NewMatchRuntime(ManagedMatchConfig{RoomID: "r", WorkerID: "w", Mode: mode, MapID: "level1-01", MinPlayers: 1, Start: clientTransform{}})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func TestManagedRoundRequiresReadyThenTrustedGeneration(t *testing.T) {
	m := managedTestRuntime(t, "retry")
	if !m.Bind(1, "steam:1") || !m.Bind(2, "steam:2") {
		t.Fatal("add")
	}
	if m.TransformAllowed(1, 0, 0) {
		t.Fatal("accepted before round")
	}
	if !m.Ready(1, 0) || !m.Ready(2, 0) {
		t.Fatal("ready")
	}
	now := time.Now()
	changed, grant := m.Tick(now)
	if !changed || !grant {
		t.Fatal("did not stage")
	}
	changed, grant = m.Tick(now.Add(4 * time.Second))
	if !changed || grant {
		t.Fatal("did not start")
	}
	_, round, _, _, _, _ := m.State()
	p := m.Player(1)
	if p.SpawnGeneration == 0 || !m.TransformAllowed(1, round, p.SpawnGeneration) {
		t.Fatal("trusted spawn was not required")
	}
	oldGeneration := p.SpawnGeneration
	if _, ok := m.Retry(1, round, oldGeneration); !ok {
		t.Fatal("retry")
	}
	if m.TransformAllowed(1, round, oldGeneration) {
		t.Fatal("old spawn still accepted")
	}
}

func TestManagedOneLifeRejectsRespawn(t *testing.T) {
	m := managedTestRuntime(t, "one_life")
	m.Bind(1, "steam:1")
	m.Ready(1, 0)
	now := time.Now()
	m.Tick(now)
	m.Tick(now.Add(4 * time.Second))
	_, round, _, _, _, _ := m.State()
	p := m.Player(1)
	if !m.Death(1, round, p.SpawnGeneration) {
		t.Fatal("death")
	}
	if _, ok := m.Retry(1, round, p.SpawnGeneration); ok {
		t.Fatal("one-life retry accepted")
	}
	if m.TransformAllowed(1, round, p.SpawnGeneration) {
		t.Fatal("eliminated transform accepted")
	}
}

func TestManualStartWaitsForDelayedNativeReady(t *testing.T) {
	m, err := NewMatchRuntime(ManagedMatchConfig{RoomID: "r", WorkerID: "w", Mode: "retry", MapID: "level1-01", ManualStart: true, MinPlayers: 1, Start: clientTransform{}})
	if err != nil {
		t.Fatal(err)
	}
	if !m.Bind(1, "steam:1") {
		t.Fatal("bind")
	}
	now := time.Now()
	m.Queue("start")
	if changed, grant := m.Tick(now); changed || grant {
		t.Fatal("manual start raced ahead of native ready")
	}
	if !m.startRequested {
		t.Fatal("manual start was not retained")
	}
	if !m.Ready(1, 0) {
		t.Fatal("delayed native ready rejected")
	}
	if changed, grant := m.Tick(now.Add(time.Millisecond)); !changed || !grant {
		t.Fatal("retained manual start did not stage after native ready")
	}
}

func TestManualStartCancellationAndMapChangeClearPendingStart(t *testing.T) {
	config := ManagedMatchConfig{RoomID: "r", WorkerID: "w", Mode: "retry", MapID: "level1-01", ManualStart: true, MinPlayers: 1, Start: clientTransform{}}
	m, err := NewMatchRuntime(config)
	if err != nil {
		t.Fatal(err)
	}
	if !m.Bind(1, "steam:1") {
		t.Fatal("bind")
	}
	now := time.Now()
	m.Queue("start")
	m.Queue("cancel_start")
	if !m.Ready(1, 0) {
		t.Fatal("ready")
	}
	if changed, grant := m.Tick(now); changed || grant || m.startRequested {
		t.Fatal("cancelled manual start was retained")
	}

	m, err = NewMatchRuntime(config)
	if err != nil {
		t.Fatal(err)
	}
	if !m.Bind(1, "steam:1") {
		t.Fatal("bind for map change")
	}
	m.Queue("start")
	m.Tick(now.Add(time.Millisecond))
	if !m.startRequested {
		t.Fatal("manual start was not recorded")
	}
	updated := config
	updated.MapID = "level1-02"
	if err := m.SetNextMap(updated); err != nil {
		t.Fatal(err)
	}
	if changed, grant := m.Tick(now.Add(2 * time.Millisecond)); !changed || grant || m.startRequested {
		t.Fatal("map change did not clear pending manual start")
	}
	if !m.Ready(1, 0) {
		t.Fatal("ready after map change")
	}
	if changed, grant := m.Tick(now.Add(3 * time.Millisecond)); changed || grant {
		t.Fatal("cleared manual start restarted after map change")
	}
}

func TestNativeNotReadyCancelsStagingAndInvalidatesOldGrant(t *testing.T) {
	m, err := NewMatchRuntime(ManagedMatchConfig{RoomID: "r", WorkerID: "w", Mode: "retry", MapID: "level1-01", ManualStart: true, MinPlayers: 1, Start: clientTransform{}})
	if err != nil {
		t.Fatal(err)
	}
	if !m.Bind(1, "steam:1") || !m.Ready(1, 0) {
		t.Fatal("initial native ready")
	}
	now := time.Now()
	m.Queue("start")
	if changed, grant := m.Tick(now); !changed || !grant {
		t.Fatal("initial staging")
	}
	_, firstRound, _, _, _, _ := m.State()
	firstGrant := m.Player(1).SpawnGeneration
	// The client can receive the staging transition after its world has already
	// been replaced. Its last observed action lease is still 0/0.
	if !m.NativeNotReady(1, 0, 0) {
		t.Fatal("pre-grant native revocation rejected")
	}
	phase, _, _, _, _, _ := m.State()
	if phase != matchWaiting || m.Player(1).Ready || m.TransformAllowed(1, firstRound, firstGrant) {
		t.Fatal("stale staging grant remained usable")
	}
	if !m.Ready(1, 0) {
		t.Fatal("fresh native ready")
	}
	if changed, grant := m.Tick(now.Add(time.Millisecond)); !changed || !grant {
		t.Fatal("fresh ready did not create replacement staging")
	}
	_, secondRound, _, _, _, _ := m.State()
	if secondRound <= firstRound || m.Player(1).SpawnGeneration <= firstGrant {
		t.Fatal("replacement staging reused old round or generation")
	}
}

func TestNativeNotReadyRacingWaitsNextAndExcludesRevokedPlayer(t *testing.T) {
	m, err := NewMatchRuntime(ManagedMatchConfig{RoomID: "r", WorkerID: "w", Mode: "retry", MapID: "level1-01", MinPlayers: 2, Start: clientTransform{}})
	if err != nil {
		t.Fatal(err)
	}
	if !m.Bind(1, "steam:1") || !m.Bind(2, "steam:2") || !m.Ready(1, 0) || !m.Ready(2, 0) {
		t.Fatal("setup racers")
	}
	now := time.Now()
	m.Tick(now)
	m.Tick(now.Add(4 * time.Second))
	_, round, _, _, _, _ := m.State()
	firstGeneration := m.Player(1).SpawnGeneration
	secondGeneration := m.Player(2).SpawnGeneration
	if !m.NativeNotReady(1, 0, 0) {
		t.Fatal("stale-observation racing native revocation")
	}
	if m.TransformAllowed(1, round, firstGeneration) || !m.Player(1).WaitingNext {
		t.Fatal("revoked racer remained authoritative")
	}
	if !m.Finish(2, round, secondGeneration, now.Add(5*time.Second)) {
		t.Fatal("active racer finish")
	}
	m.Tick(now.Add(5 * time.Second))
	phase, _, _, _, _, _ := m.State()
	if phase != matchResults {
		t.Fatal("revoked racer still blocked race completion")
	}
	m.Remove(1)
	if !m.Reconnect(3, "steam:1") || m.TransformAllowed(3, round, firstGeneration) || !m.Player(3).WaitingNext {
		t.Fatal("revoked reconnect regained current-round authority")
	}
}

func TestNativeNotReadyCannotCancelAnotherPlayersStagingWithoutLease(t *testing.T) {
	m := managedTestRuntime(t, "retry")
	if !m.Bind(1, "steam:ready") || !m.Bind(2, "steam:not-ready") || !m.Ready(1, 0) {
		t.Fatal("setup staging")
	}
	now := time.Now()
	if changed, grant := m.Tick(now); !changed || !grant {
		t.Fatal("staging")
	}
	if m.NativeNotReady(2, 0, 0) {
		t.Fatal("non-ready peer cancelled another player's staging")
	}
	phase, _, _, _, _, _ := m.State()
	if phase != matchStaging || !m.Player(1).Ready {
		t.Fatal("unauthorized revocation changed staging")
	}
}
