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
	Role               string
	CatalogPath        string
	ContentDir         string
	ContentOrigin      string
	ContentBudgetBytes int64
	SteamHelperPath    string
	LocalDevAuth       bool
	AdmissionKeyPath   string
	MaxRooms           int
	WorkerBasePort     uint16
	AdvertiseHost      string
	TLSCertPath        string
	TLSKeyPath         string
	ENetPort           uint16
	HTTPAddress        string
	ServerName         string
	MaxPlayers         int
	DeleterEnabled     bool
	TimerEnabled       bool
	CarBumpsEnabled    bool
}

func defaultServerConfig() ServerConfig {
	return ServerConfig{
		Role:               "relay",
		ContentBudgetBytes: 1 << 30,
		MaxRooms:           32,
		WorkerBasePort:     28000,
		ENetPort:           7777,
		HTTPAddress:        ":3000",
		ServerName:         "Public Runway Server",
		MaxPlayers:         32,
		DeleterEnabled:     true,
		TimerEnabled:       true,
		CarBumpsEnabled:    false,
	}
}

func newConfigLoader() *viper.Viper {
	defaults := defaultServerConfig()
	loader := viper.New()
	loader.SetDefault("enet_port", defaults.ENetPort)
	loader.SetDefault("role", defaults.Role)
	loader.SetDefault("catalog_path", defaults.CatalogPath)
	loader.SetDefault("content_dir", defaults.ContentDir)
	loader.SetDefault("content_origin", defaults.ContentOrigin)
	loader.SetDefault("content_budget_bytes", defaults.ContentBudgetBytes)
	loader.SetDefault("steam_helper_path", defaults.SteamHelperPath)
	loader.SetDefault("local_dev_auth", false)
	loader.SetDefault("admission_key_path", defaults.AdmissionKeyPath)
	loader.SetDefault("max_rooms", defaults.MaxRooms)
	loader.SetDefault("worker_base_port", defaults.WorkerBasePort)
	loader.SetDefault("advertise_host", defaults.AdvertiseHost)
	loader.SetDefault("tls_cert_path", defaults.TLSCertPath)
	loader.SetDefault("tls_key_path", defaults.TLSKeyPath)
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
		Role: loader.GetString("role"), CatalogPath: loader.GetString("catalog_path"), ContentDir: loader.GetString("content_dir"), ContentOrigin: loader.GetString("content_origin"), ContentBudgetBytes: loader.GetInt64("content_budget_bytes"), SteamHelperPath: loader.GetString("steam_helper_path"), LocalDevAuth: loader.GetBool("local_dev_auth"), AdmissionKeyPath: loader.GetString("admission_key_path"), MaxRooms: loader.GetInt("max_rooms"), WorkerBasePort: uint16(loader.GetUint("worker_base_port")), AdvertiseHost: loader.GetString("advertise_host"), TLSCertPath: loader.GetString("tls_cert_path"), TLSKeyPath: loader.GetString("tls_key_path"),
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
	if config.Role != "relay" && config.Role != "master" && config.Role != "worker" {
		return fmt.Errorf("role must be relay, master, or worker")
	}
	if config.MaxRooms < 1 || config.MaxRooms > 1024 {
		return fmt.Errorf("max rooms must be between 1 and 1024")
	}
	if config.WorkerBasePort == 0 {
		return fmt.Errorf("worker base port must be between 1 and 65535")
	}
	if config.Role == "master" && strings.TrimSpace(config.AdvertiseHost) == "" {
		return fmt.Errorf("master requires advertise_host for remote managed workers")
	}
	if config.ENetPort == 0 {
		return fmt.Errorf("enet port must be between 1 and 65535")
	}
	if strings.TrimSpace(config.ServerName) == "" || len(config.ServerName) > 80 {
		return fmt.Errorf("server name must contain 1 to 80 characters")
	}
	if config.MaxPlayers < 2 || config.MaxPlayers > 4096 {
		return fmt.Errorf("max players must be between 2 and 4096")
	}
	if config.ContentBudgetBytes <= 0 {
		return fmt.Errorf("content budget must be positive")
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
