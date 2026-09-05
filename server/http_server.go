package main

import (
	"fmt"
	"log"

	"github.com/gofiber/fiber/v3"
)

func newHTTPApp(config ServerConfig, state *ServerState) *fiber.App {
	app := fiber.New(fiber.Config{AppName: "RunwayMP Server"})
	app.Get("/", func(c fiber.Ctx) error {
		session := state.sessionSnapshot()
		return c.JSON(fiber.Map{
			"status":            "online",
			"server":            config.ServerName,
			"version":           "2.0.0",
			"host_id":           session.HostID,
			"active_map_id":     session.MapID,
			"map_epoch":         session.MapEpoch,
			"deleter_enabled":   session.Rules&ruleDeleterEnabled != 0,
			"timer_enabled":     session.Rules&ruleTimerEnabled != 0,
			"car_bumps_enabled": session.Rules&ruleCarBumpsEnabled != 0,
		})
	})
	app.Get("/api/status", func(c fiber.Ctx) error {
		session := state.sessionSnapshot()
		mapState := "no_active_map"
		if session.MapID != "" {
			mapState = "active"
		}
		return c.JSON(fiber.Map{
			"status":            "running",
			"player_count":      session.PlayerCount,
			"lobby_count":       1,
			"enet_port":         config.ENetPort,
			"host_id":           session.HostID,
			"active_map_id":     session.MapID,
			"map_epoch":         session.MapEpoch,
			"map_state":         mapState,
			"deleter_enabled":   session.Rules&ruleDeleterEnabled != 0,
			"timer_enabled":     session.Rules&ruleTimerEnabled != 0,
			"car_bumps_enabled": session.Rules&ruleCarBumpsEnabled != 0,
		})
	})
	app.Get("/api/session", func(c fiber.Ctx) error {
		return c.JSON(state.sessionSnapshot())
	})
	app.Get("/api/players", func(c fiber.Ctx) error {
		return c.JSON(state.playerSnapshot())
	})
	app.Get("/api/lobbies", func(c fiber.Ctx) error {
		return c.JSON([]Lobby{state.lobbySnapshot(config)})
	})
	return app
}

func runHTTPServer(config ServerConfig, state *ServerState) error {
	app := newHTTPApp(config, state)
	log.Printf("[RunwayMP Server] HTTP status API listening on %s", config.HTTPAddress)
	if err := app.Listen(config.HTTPAddress); err != nil {
		return fmt.Errorf("serve HTTP status API: %w", err)
	}
	return nil
}
