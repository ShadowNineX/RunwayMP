package main

import (
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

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

func TestContentDirectoryAndBudgetCLIOverride(t *testing.T) {
	var received ServerConfig
	command := newRootCommand(func(config ServerConfig) error {
		received = config
		return nil
	})
	command.SetArgs([]string{"--config", "", "--content-dir", "C:/content", "--content-budget-bytes", "2048"})
	if err := command.Execute(); err != nil {
		t.Fatalf("execute command: %v", err)
	}
	if received.ContentDir != "C:/content" || received.ContentBudgetBytes != 2048 {
		t.Fatalf("unexpected content configuration: %+v", received)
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

func TestLoadApprovedCatalogRejectsTrailingJSONAndAllowsLocalLoopbackOnly(t *testing.T) {
	valid := platform.MapRevision{ID: "map", Revision: "1", Modes: []string{"retry"}, SHA256: strings.Repeat("a", 64), MaxBytes: 1}
	path := filepath.Join(t.TempDir(), "catalog.json")
	data, err := json.Marshal([]platform.MapRevision{valid})
	if err != nil {
		t.Fatal(err)
	}
	for _, suffix := range []string{" {}", " garbage"} {
		if err = os.WriteFile(path, append(data, []byte(suffix)...), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err = loadApprovedCatalog(path); err == nil {
			t.Fatalf("catalog with trailing %q was accepted", suffix)
		}
	}
	loopback := valid
	loopback.CustomContent = true
	loopback.DownloadURL = "http://127.0.0.1:3000/v1/content/" + loopback.SHA256
	data, err = json.Marshal([]platform.MapRevision{loopback})
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err = loadApprovedCatalog(path); err == nil {
		t.Fatal("production catalog accepted loopback HTTP content")
	}
	if _, err = loadApprovedCatalogWithPolicy(path, true); err != nil {
		t.Fatalf("local catalog rejected loopback HTTP content: %v", err)
	}
	if err = os.Truncate(path, 16<<20+1); err != nil {
		t.Fatal(err)
	}
	if _, err = loadApprovedCatalogWithPolicy(path, true); err == nil {
		t.Fatal("catalog larger than 16 MiB was accepted")
	}
}

func TestMasterWriteTimeoutExtendsOnlyForContent(t *testing.T) {
	if got := masterWriteTimeout(nil); got != 15*time.Second {
		t.Fatalf("ordinary master timeout=%s", got)
	}
	if got := masterWriteTimeout(http.NotFoundHandler()); got != 90*time.Second {
		t.Fatalf("content master timeout=%s", got)
	}
}

func TestOwnedContentRouteRequiresConfiguredDirectory(t *testing.T) {
	owned := platform.MapRevision{ID: "map", Revision: "1", CustomContent: true, SHA256: strings.Repeat("a", 64), MaxBytes: 1, DownloadURL: "https://operator.example/v1/content/" + strings.Repeat("a", 64)}
	if err := validateOwnedContentRoute([]platform.MapRevision{owned}, "", "https://operator.example:443"); err == nil {
		t.Fatal("owned content route was accepted without a content directory")
	}
	external := owned
	external.DownloadURL = "https://cdn.example/maps/" + external.SHA256 + ".csv"
	if err := validateOwnedContentRoute([]platform.MapRevision{external}, "", "https://operator.example:443"); err != nil {
		t.Fatalf("external content route rejected without a content directory: %v", err)
	}
	if err := validateOwnedContentRoute([]platform.MapRevision{owned}, "C:/content", "https://operator.example:443"); err != nil {
		t.Fatalf("owned content route rejected with a content directory: %v", err)
	}
}

func TestContentOriginsDistinguishExternalHostingAndLocalOwnedRoutes(t *testing.T) {
	hash := strings.Repeat("b", 64)
	entry := platform.MapRevision{ID: "online", CustomContent: true, DownloadURL: "https://cdn.example/v1/content/" + hash}
	if err := validateOwnedContentRoute([]platform.MapRevision{entry}, "", "https://master.example:443"); err != nil {
		t.Fatalf("external origin sharing route rejected: %v", err)
	}
	if err := validateOwnedContentRoute([]platform.MapRevision{entry}, "", ""); err != nil {
		t.Fatalf("external hosting with no declared master origin rejected: %v", err)
	}
	config := defaultServerConfig()
	config.LocalDevAuth = true
	config.HTTPAddress = "127.0.0.1:13001"
	origin, err := masterContentOrigin(config)
	if err != nil || origin != "http://127.0.0.1:13001" {
		t.Fatalf("local origin %q: %v", origin, err)
	}
	entry.DownloadURL = "http://127.0.0.1:13001/v1/content/" + hash
	if err := validateOwnedContentRoute([]platform.MapRevision{entry}, "", origin); err == nil {
		t.Fatal("owned local content accepted without cache")
	}
	for _, candidate := range []string{"http://public.example", "http://localhost:13001", "https://master.example/path", "https://user@master.example", "https://master.example?query=1"} {
		config.ContentOrigin = candidate
		if _, err := masterContentOrigin(config); err == nil {
			t.Fatalf("invalid content origin accepted: %q", candidate)
		}
	}
	config.LocalDevAuth = false
	config.ContentOrigin = "http://127.0.0.1:13001"
	if _, err := masterContentOrigin(config); err == nil {
		t.Fatal("production HTTP content origin accepted")
	}
}
