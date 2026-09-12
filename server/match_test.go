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
