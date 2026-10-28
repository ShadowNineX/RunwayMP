package main

import (
	"fmt"

	"github.com/spf13/cobra"
)

func newRootCommand(run func(ServerConfig) error) *cobra.Command {
	defaults := defaultServerConfig()
	var configPath string

	command := &cobra.Command{
		Use:           "runwaymp-server",
		Short:         "RunwayMP dedicated session server",
		Version:       "2.0.0",
		Args:          cobra.NoArgs,
		SilenceUsage:  true,
		SilenceErrors: true,
		RunE: func(command *cobra.Command, _ []string) error {
			loader := newConfigLoader()
			bindings := map[string]string{
				"role": "role", "catalog_path": "catalog", "content_dir": "content-dir", "content_origin": "content-origin", "content_budget_bytes": "content-budget-bytes", "steam_helper_path": "steam-helper", "local_dev_auth": "local-dev-auth", "admission_key_path": "admission-key-file", "max_rooms": "max-rooms", "worker_base_port": "worker-base-port", "advertise_host": "advertise-host", "tls_cert_path": "tls-cert", "tls_key_path": "tls-key",
				"enet_port":         "enet-port",
				"http_address":      "http-address",
				"server_name":       "name",
				"max_players":       "max-players",
				"deleter_enabled":   "deleter-enabled",
				"timer_enabled":     "timer-enabled",
				"car_bumps_enabled": "car-bumps-enabled",
			}
			for key, flagName := range bindings {
				if err := loader.BindPFlag(key, command.Flags().Lookup(flagName)); err != nil {
					return fmt.Errorf("bind --%s: %w", flagName, err)
				}
			}
			if err := readConfigFile(loader, configPath, command.Flags().Changed("config")); err != nil {
				return err
			}
			config, err := serverConfigFromViper(loader)
			if err != nil {
				return fmt.Errorf("invalid server configuration: %w", err)
			}
			return run(config)
		},
	}

	command.Flags().StringVar(&configPath, "config", "server.cfg",
		"TOML configuration file (missing default file is allowed; empty disables it)")
	command.Flags().String("role", defaults.Role, "server role: relay, master, or worker")
	command.Flags().String("catalog", defaults.CatalogPath, "operator-approved catalog JSON (master only)")
	command.Flags().String("content-dir", defaults.ContentDir, "directory of SHA-256-named approved custom content (master only)")
	command.Flags().String("content-origin", defaults.ContentOrigin, "public root origin of this master content endpoint (optional behind HTTPS proxy)")
	command.Flags().Int64("content-budget-bytes", defaults.ContentBudgetBytes, "maximum bytes cached for approved custom content (master only)")
	command.Flags().String("steam-helper", defaults.SteamHelperPath, "native Steam ticket verifier helper (master only)")
	command.Flags().Bool("local-dev-auth", false, "enable synthetic per-process authentication for loopback development only")
	command.Flags().String("admission-key-file", defaults.AdmissionKeyPath, "32+ byte private admission key file (master only)")
	command.Flags().Int("max-rooms", defaults.MaxRooms, "maximum managed rooms")
	command.Flags().Uint16("worker-base-port", defaults.WorkerBasePort, "first UDP port for managed workers")
	command.Flags().String("advertise-host", defaults.AdvertiseHost, "public host or IP advertised for managed workers")
	command.Flags().String("tls-cert", defaults.TLSCertPath, "TLS certificate for a public master control API")
	command.Flags().String("tls-key", defaults.TLSKeyPath, "TLS key for a public master control API")
	command.Flags().Uint16P("enet-port", "p", defaults.ENetPort,
		"UDP port for ENet game clients")
	command.Flags().String("http-address", defaults.HTTPAddress,
		"HTTP status API listen address in host:port form")
	command.Flags().StringP("name", "n", defaults.ServerName,
		"public server name")
	command.Flags().IntP("max-players", "m", defaults.MaxPlayers,
		"maximum simultaneous players")
	command.Flags().Bool("deleter-enabled", defaults.DeleterEnabled,
		"enable the authoritative ghost deleter rule")
	command.Flags().Bool("timer-enabled", defaults.TimerEnabled,
		"enable the authoritative timer rule")
	command.Flags().Bool("car-bumps-enabled", defaults.CarBumpsEnabled,
		"enable experimental host-controlled car bumps")
	return command
}
