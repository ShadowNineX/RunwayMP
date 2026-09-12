package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/ShadowNine/runwaymp/platform"
)

func TestCobraLoadsViperConfigWithCLIAndEnvironmentPrecedence(t *testing.T) {
	configPath := filepath.Join(t.TempDir(), "server.cfg")
	contents := []byte("enet_port = 8000\nhttp_address = \":3100\"\nserver_name = \"Config Name\"\nmax_players = 24\ndeleter_enabled = false\ntimer_enabled = false\ncar_bumps_enabled = true\n")
	if err := os.WriteFile(configPath, contents, 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("RUNWAYMP_SERVER_NAME", "Environment Name")

	var received ServerConfig
	command := newRootCommand(func(config ServerConfig) error {
		received = config
		return nil
	})
	command.SetArgs([]string{"--config", configPath, "--enet-port", "9001", "--max-players", "48", "--timer-enabled"})
	if err := command.Execute(); err != nil {
		t.Fatalf("execute command: %v", err)
	}

	if received.ENetPort != 9001 || received.HTTPAddress != ":3100" ||
		received.ServerName != "Environment Name" || received.MaxPlayers != 48 {
		t.Fatalf("unexpected resolved config: %+v", received)
	}
	if received.DeleterEnabled || !received.TimerEnabled || !received.CarBumpsEnabled {
		t.Fatalf("unexpected resolved rules: %+v", received)
	}
}

func TestCarBumpsDefaultDisabledAndCLIOverride(t *testing.T) {
	if defaultServerConfig().CarBumpsEnabled {
		t.Fatal("car bumps must default to disabled")
	}
	var received ServerConfig
	command := newRootCommand(func(config ServerConfig) error {
		received = config
		return nil
	})
	command.SetArgs([]string{"--config", "", "--car-bumps-enabled"})
	if err := command.Execute(); err != nil {
		t.Fatalf("execute command: %v", err)
	}
	if !received.CarBumpsEnabled || received.rules()&ruleCarBumpsEnabled == 0 {
		t.Fatalf("car bumps CLI flag was not applied: %+v", received)
	}
}

func TestLocalDevAuthCLIOverride(t *testing.T) {
	var received ServerConfig
	command := newRootCommand(func(config ServerConfig) error {
		received = config
		return nil
	})
	command.SetArgs([]string{"--config", "", "--local-dev-auth"})
	if err := command.Execute(); err != nil {
		t.Fatalf("execute command: %v", err)
	}
	if !received.LocalDevAuth {
		t.Fatalf("local development auth flag was not applied: %+v", received)
	}
}

func TestCobraRejectsInvalidConfigBeforeStartingServer(t *testing.T) {
	configPath := filepath.Join(t.TempDir(), "server.cfg")
	if err := os.WriteFile(configPath, []byte("max_players = 1\n"), 0o600); err != nil {
		t.Fatal(err)
	}

	runCalled := false
	command := newRootCommand(func(ServerConfig) error {
		runCalled = true
		return nil
	})
	command.SetArgs([]string{"--config", configPath})
	err := command.Execute()
	if err == nil || !strings.Contains(err.Error(), "max players") {
		t.Fatalf("expected max player validation error, got %v", err)
	}
	if runCalled {
		t.Fatal("server started with invalid configuration")
	}
}

func TestCobraReportsExplicitMissingConfig(t *testing.T) {
	missing := filepath.Join(t.TempDir(), "missing.cfg")
	command := newRootCommand(func(ServerConfig) error {
		t.Fatal("server should not start")
		return nil
	})
	command.SetArgs([]string{"--config", missing})
	if err := command.Execute(); err == nil || !strings.Contains(err.Error(), "load config") {
		t.Fatalf("expected missing config error, got %v", err)
	}
}

func TestMissingOptionalDefaultConfigUsesDefaults(t *testing.T) {
	loader := newConfigLoader()
	missing := filepath.Join(t.TempDir(), "server.cfg")
	if err := readConfigFile(loader, missing, false); err != nil {
		t.Fatalf("optional missing config returned an error: %v", err)
	}
	config, err := serverConfigFromViper(loader)
	if err != nil {
		t.Fatalf("resolve defaults: %v", err)
	}
	if config != defaultServerConfig() {
		t.Fatalf("got %+v, want defaults %+v", config, defaultServerConfig())
	}
}

func TestLoadApprovedCatalogRejectsIncompleteAndDuplicateRevisions(t *testing.T) {
	valid := platform.MapRevision{
		ID: "level1-01", Revision: "build-1", SHA256: strings.Repeat("a", 64), MaxBytes: 1024,
		Modes: []string{"retry"},
	}
	writeCatalog := func(t *testing.T, maps []platform.MapRevision) string {
		t.Helper()
		path := filepath.Join(t.TempDir(), "catalog.json")
		data, err := json.Marshal(maps)
		if err != nil {
			t.Fatal(err)
		}
		if err = os.WriteFile(path, data, 0o600); err != nil {
			t.Fatal(err)
		}
		return path
	}
	if _, err := loadApprovedCatalog(writeCatalog(t, []platform.MapRevision{valid})); err != nil {
		t.Fatalf("valid operator catalog rejected: %v", err)
	}
	incomplete := valid
	incomplete.SHA256 = ""
	if _, err := loadApprovedCatalog(writeCatalog(t, []platform.MapRevision{incomplete})); err == nil || !strings.Contains(err.Error(), "immutable") {
		t.Fatalf("incomplete catalog error=%v", err)
	}
	unsafeID := valid
	unsafeID.ID = "level1-01.csv"
	if _, err := loadApprovedCatalog(writeCatalog(t, []platform.MapRevision{unsafeID})); err == nil || !strings.Contains(err.Error(), "immutable") {
		t.Fatalf("unsafe catalog id error=%v", err)
	}
	if _, err := loadApprovedCatalog(writeCatalog(t, []platform.MapRevision{valid, valid})); err == nil || !strings.Contains(err.Error(), "duplicate") {
		t.Fatalf("duplicate catalog error=%v", err)
	}
}
