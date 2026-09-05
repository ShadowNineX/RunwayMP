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
		Short:         "RunwayMP authoritative relay server",
		Version:       "2.0.0",
		Args:          cobra.NoArgs,
		SilenceUsage:  true,
		SilenceErrors: true,
		RunE: func(command *cobra.Command, _ []string) error {
			loader := newConfigLoader()
			bindings := map[string]string{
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
