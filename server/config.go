package main

import (
	"errors"
	"fmt"
	"net"
	"os"
	"strconv"
	"strings"

	"github.com/spf13/viper"
)

type ServerConfig struct {
	ENetPort        uint16
	HTTPAddress     string
	ServerName      string
	MaxPlayers      int
	DeleterEnabled  bool
	TimerEnabled    bool
	CarBumpsEnabled bool
}

func defaultServerConfig() ServerConfig {
	return ServerConfig{
		ENetPort:        7777,
		HTTPAddress:     ":3000",
		ServerName:      "Public Runway Server",
		MaxPlayers:      32,
		DeleterEnabled:  true,
		TimerEnabled:    true,
		CarBumpsEnabled: false,
	}
}

func newConfigLoader() *viper.Viper {
	defaults := defaultServerConfig()
	loader := viper.New()
	loader.SetDefault("enet_port", defaults.ENetPort)
	loader.SetDefault("http_address", defaults.HTTPAddress)
	loader.SetDefault("server_name", defaults.ServerName)
	loader.SetDefault("max_players", defaults.MaxPlayers)
	loader.SetDefault("deleter_enabled", defaults.DeleterEnabled)
	loader.SetDefault("timer_enabled", defaults.TimerEnabled)
	loader.SetDefault("car_bumps_enabled", defaults.CarBumpsEnabled)
	loader.SetEnvPrefix("RUNWAYMP")
	loader.SetEnvKeyReplacer(strings.NewReplacer("-", "_"))
	loader.AutomaticEnv()
	return loader
}

func readConfigFile(loader *viper.Viper, path string, required bool) error {
	if path == "" {
		return nil
	}
	loader.SetConfigFile(path)
	loader.SetConfigType("toml")
	if err := loader.ReadInConfig(); err != nil {
		var notFound viper.ConfigFileNotFoundError
		if !required &&
			(errors.As(err, &notFound) || errors.Is(err, os.ErrNotExist)) {
			return nil
		}
		return fmt.Errorf("load config: %w", err)
	}
	return nil
}

func serverConfigFromViper(loader *viper.Viper) (ServerConfig, error) {
	enetPort := loader.GetUint64("enet_port")
	if enetPort == 0 || enetPort > 65535 {
		return ServerConfig{}, fmt.Errorf("enet port must be between 1 and 65535")
	}
	config := ServerConfig{
		ENetPort:        uint16(enetPort),
		HTTPAddress:     loader.GetString("http_address"),
		ServerName:      loader.GetString("server_name"),
		MaxPlayers:      loader.GetInt("max_players"),
		DeleterEnabled:  loader.GetBool("deleter_enabled"),
		TimerEnabled:    loader.GetBool("timer_enabled"),
		CarBumpsEnabled: loader.GetBool("car_bumps_enabled"),
	}
	if err := config.validate(); err != nil {
		return ServerConfig{}, err
	}
	return config, nil
}

func (config ServerConfig) rules() byte {
	var rules byte
	if config.DeleterEnabled {
		rules |= ruleDeleterEnabled
	}
	if config.TimerEnabled {
		rules |= ruleTimerEnabled
	}
	if config.CarBumpsEnabled {
		rules |= ruleCarBumpsEnabled
	}
	return rules
}

func (config ServerConfig) validate() error {
	if config.ENetPort == 0 {
		return fmt.Errorf("enet port must be between 1 and 65535")
	}
	if strings.TrimSpace(config.ServerName) == "" || len(config.ServerName) > 80 {
		return fmt.Errorf("server name must contain 1 to 80 characters")
	}
	if config.MaxPlayers < 2 || config.MaxPlayers > 4096 {
		return fmt.Errorf("max players must be between 2 and 4096")
	}

	_, portText, err := net.SplitHostPort(config.HTTPAddress)
	if err != nil {
		return fmt.Errorf("http address must use host:port form: %w", err)
	}
	port, err := strconv.ParseUint(portText, 10, 16)
	if err != nil || port == 0 {
		return fmt.Errorf("HTTP port must be between 1 and 65535")
	}
	return nil
}
