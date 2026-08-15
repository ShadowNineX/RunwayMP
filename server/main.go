package main

import (
	"encoding/binary"
	"fmt"
	"log"
	"math"
	"sync"
	"time"

	"github.com/codecat/go-enet"
	"github.com/gofiber/fiber/v3"
)

type PlayerState struct {
	ID       uint32     `json:"id"`
	Pos      [3]float32 `json:"pos"`
	Rot      [3]float32 `json:"rot"`
	LastSeen time.Time  `json:"-"`
	Peer     enet.Peer  `json:"-"`
}

type Lobby struct {
	ID          string   `json:"id"`
	Name        string   `json:"name"`
	HostID      uint32   `json:"host_id"`
	MapName     string   `json:"map_name"`
	MaxPlayers  int      `json:"max_players"`
	PlayerCount int      `json:"player_count"`
	PlayerIDs   []uint32 `json:"player_ids"`
}

type ServerState struct {
	mu      sync.RWMutex
	Players map[uint32]*PlayerState
	Lobbies map[string]*Lobby
}

const PacketSize = 28 // 4 bytes ID + 12 bytes Pos + 12 bytes Rot

func main() {
	state := &ServerState{
		Players: make(map[uint32]*PlayerState),
		Lobbies: make(map[string]*Lobby),
	}

	// Create default public lobby
	state.Lobbies["default"] = &Lobby{
		ID:          "default",
		Name:        "Public Runway Server",
		HostID:      1,
		MapName:     "MainMenuMap",
		MaxPlayers:  16,
		PlayerCount: 0,
		PlayerIDs:   make([]uint32, 0),
	}

	// 1. Initialize ENet Server (port 7777)
	enet.Initialize()
	defer enet.Deinitialize()

	host, err := enet.NewHost(enet.NewListenAddress(7777), 32, 2, 0, 0)
	if err != nil {
		log.Fatalf("Failed to create ENet host: %v", err)
	}
	defer host.Destroy()

	log.Println("[RunwayMP Server] ENet multiplayer host listening on :7777")
	go runENetServer(host, state)

	// 2. Start Fiber v3 HTTP API Server (port 3000)
	app := fiber.New(fiber.Config{
		AppName: "RunwayMP Server (ENet)",
	})

	app.Get("/", func(c fiber.Ctx) error {
		return c.JSON(fiber.Map{
			"status":  "online",
			"server":  "RunwayMP ENet Server",
			"version": "1.0.0",
		})
	})

	app.Get("/api/status", func(c fiber.Ctx) error {
		state.mu.RLock()
		count := len(state.Players)
		lobbyCount := len(state.Lobbies)
		state.mu.RUnlock()

		return c.JSON(fiber.Map{
			"status":       "running",
			"player_count": count,
			"lobby_count":  lobbyCount,
			"enet_port":    7777,
		})
	})

	app.Get("/api/players", func(c fiber.Ctx) error {
		state.mu.RLock()
		list := make([]*PlayerState, 0, len(state.Players))
		for _, p := range state.Players {
			list = append(list, p)
		}
		state.mu.RUnlock()

		return c.JSON(list)
	})

	app.Get("/api/lobbies", func(c fiber.Ctx) error {
		state.mu.RLock()
		list := make([]*Lobby, 0, len(state.Lobbies))
		for _, l := range state.Lobbies {
			l.PlayerCount = len(state.Players)
			list = append(list, l)
		}
		state.mu.RUnlock()

		return c.JSON(list)
	})

	type CreateLobbyRequest struct {
		Name       string `json:"name"`
		HostID     uint32 `json:"host_id"`
		MapName    string `json:"map_name"`
		MaxPlayers int    `json:"max_players"`
	}

	app.Post("/api/lobbies/create", func(c fiber.Ctx) error {
		var req CreateLobbyRequest
		if err := c.Bind().Body(&req); err != nil {
			return c.Status(400).JSON(fiber.Map{"error": "Invalid request payload"})
		}

		if req.Name == "" {
			req.Name = "Custom Match"
		}
		if req.MaxPlayers <= 0 {
			req.MaxPlayers = 8
		}

		lobbyID := fmt.Sprintf("lobby_%d", time.Now().UnixNano())
		newLobby := &Lobby{
			ID:          lobbyID,
			Name:        req.Name,
			HostID:      req.HostID,
			MapName:     req.MapName,
			MaxPlayers:  req.MaxPlayers,
			PlayerCount: 1,
			PlayerIDs:   []uint32{req.HostID},
		}

		state.mu.Lock()
		state.Lobbies[lobbyID] = newLobby
		state.mu.Unlock()

		log.Printf("[Lobby] Created new lobby '%s' (%s)", req.Name, lobbyID)
		return c.JSON(newLobby)
	})

	log.Println("[RunwayMP Server] Fiber v3 HTTP API listening on :3000")
	log.Fatal(app.Listen(":3000"))
}

func runENetServer(host enet.Host, state *ServerState) {
	for {
		ev := host.Service(10)
		if ev == nil {
			continue
		}

		switch ev.GetType() {
		case enet.EventConnect:
			log.Printf("[ENet] Client connected from %s", ev.GetPeer().GetAddress().String())

		case enet.EventDisconnect:
			log.Printf("[ENet] Client disconnected")
			state.mu.Lock()
			for id, p := range state.Players {
				if p.Peer == ev.GetPeer() {
					delete(state.Players, id)
					log.Printf("[ENet] Removed Player ID %d", id)
					break
				}
			}
			state.mu.Unlock()

		case enet.EventReceive:
			data := ev.GetPacket().GetData()
			if len(data) >= PacketSize {
				playerID := binary.LittleEndian.Uint32(data[0:4])
				posX := math.Float32frombits(binary.LittleEndian.Uint32(data[4:8]))
				posY := math.Float32frombits(binary.LittleEndian.Uint32(data[8:12]))
				posZ := math.Float32frombits(binary.LittleEndian.Uint32(data[12:16]))
				pitch := math.Float32frombits(binary.LittleEndian.Uint32(data[16:20]))
				yaw := math.Float32frombits(binary.LittleEndian.Uint32(data[20:24]))
				roll := math.Float32frombits(binary.LittleEndian.Uint32(data[24:28]))

				now := time.Now()
				state.mu.Lock()
				state.Players[playerID] = &PlayerState{
					ID:       playerID,
					Pos:      [3]float32{posX, posY, posZ},
					Rot:      [3]float32{pitch, yaw, roll},
					LastSeen: now,
					Peer:     ev.GetPeer(),
				}

				// Construct broadcast payload of all active players
				var outBuf []byte
				for _, p := range state.Players {
					pBuf := make([]byte, PacketSize)
					binary.LittleEndian.PutUint32(pBuf[0:4], p.ID)
					binary.LittleEndian.PutUint32(pBuf[4:8], math.Float32bits(p.Pos[0]))
					binary.LittleEndian.PutUint32(pBuf[8:12], math.Float32bits(p.Pos[1]))
					binary.LittleEndian.PutUint32(pBuf[12:16], math.Float32bits(p.Pos[2]))
					binary.LittleEndian.PutUint32(pBuf[16:20], math.Float32bits(p.Rot[0]))
					binary.LittleEndian.PutUint32(pBuf[20:24], math.Float32bits(p.Rot[1]))
					binary.LittleEndian.PutUint32(pBuf[24:28], math.Float32bits(p.Rot[2]))
					outBuf = append(outBuf, pBuf...)
				}

				// Broadcast via ENet Channel 0 (unreliable unsequenced for fast movement)
				_ = host.BroadcastBytes(outBuf, 0, enet.PacketFlagUnsequenced)
				state.mu.Unlock()
			}
			ev.GetPacket().Destroy()
		}
	}
}
