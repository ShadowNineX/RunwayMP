package main

import (
	"testing"
	"time"
)

func TestAppearanceRateAllowsChangesAndBoundsFlood(t *testing.T) {
	var rate appearanceRate
	now := time.Unix(100, 0)
	for range 5 {
		if !rate.allow(now) {
			t.Fatal("normal loadout burst rejected")
		}
	}
	if rate.allow(now) {
		t.Fatal("appearance flood accepted")
	}
	if rate.allow(now.Add(500 * time.Millisecond)) {
		t.Fatal("refilled too quickly")
	}
	if !rate.allow(now.Add(time.Second)) {
		t.Fatal("normal sustained update rejected")
	}
	if rate.allow(now.Add(time.Second)) {
		t.Fatal("more than one token refilled")
	}
}
