// Package steamauth adapts an operator-owned native Steam game-server helper
// to the control plane's ticket verifier. The helper is intentionally external:
// RunwayMP neither redistributes Steamworks nor accepts tickets without native
// BeginAuthSession/ValidateAuthTicketResponse validation.
package steamauth

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"strings"
	"sync"
)

var ErrUnavailable = errors.New("native Steam ticket verifier is not configured")

type NativeHelperVerifier struct {
	// HelperPath is an operator-provisioned executable linked against the
	// appropriate Steamworks game-server runtime. It receives one JSON object
	// on stdin and writes one JSON object on stdout; tickets never enter argv.
	HelperPath string
}

// SteamGameServer_InitSafe owns the configured ports, so isolated helper
// processes cannot run concurrently against one operator installation.
var nativeHelperMu sync.Mutex

type helperRequest struct {
	Ticket         string `json:"ticket"`
	ClaimedSteamID string `json:"claimed_steam_id"`
}

type helperResponse struct {
	SteamID string `json:"steam_id"`
	Valid   bool   `json:"valid"`
	Error   string `json:"error,omitempty"`
}

func (v NativeHelperVerifier) Verify(ctx context.Context, ticket []byte, claimedSteamID string) (string, error) {
	if strings.TrimSpace(v.HelperPath) == "" {
		return "", ErrUnavailable
	}
	if len(ticket) == 0 || len(ticket) > 8192 || !validSteamID(claimedSteamID) {
		return "", errors.New("invalid Steam ticket request")
	}
	payload, err := json.Marshal(helperRequest{Ticket: base64.StdEncoding.EncodeToString(ticket), ClaimedSteamID: claimedSteamID})
	if err != nil {
		return "", fmt.Errorf("encode native Steam request: %w", err)
	}
	nativeHelperMu.Lock()
	defer nativeHelperMu.Unlock()
	command := exec.CommandContext(ctx, v.HelperPath, "--runwaymp-steam-auth-json")
	command.Stdin = strings.NewReader(string(payload))
	output, err := command.Output()
	if err != nil {
		return "", fmt.Errorf("native Steam verifier: %w", err)
	}
	if len(output) > 4096 {
		return "", errors.New("native Steam verifier returned too much data")
	}
	response, err := decodeResponse(output)
	if err != nil {
		return "", err
	}
	if !response.Valid || response.SteamID != claimedSteamID || !validSteamID(response.SteamID) {
		return "", errors.New("native Steam verifier rejected ticket")
	}
	return response.SteamID, nil
}

func decodeResponse(data []byte) (helperResponse, error) {
	decoder := json.NewDecoder(strings.NewReader(string(data)))
	decoder.DisallowUnknownFields()
	var response helperResponse
	if err := decoder.Decode(&response); err != nil {
		return helperResponse{}, fmt.Errorf("invalid native Steam verifier response: %w", err)
	}
	if err := ensureEOF(decoder); err != nil {
		return helperResponse{}, err
	}
	return response, nil
}

func ensureEOF(decoder *json.Decoder) error {
	var extra any
	err := decoder.Decode(&extra)
	if err == io.EOF {
		return nil
	}
	if err == nil {
		return errors.New("invalid native Steam verifier response: trailing value")
	}
	return fmt.Errorf("invalid native Steam verifier response: %w", err)
}

func validSteamID(value string) bool {
	if len(value) != 17 || !strings.HasPrefix(value, "7656119") {
		return false
	}
	for _, character := range value {
		if character < '0' || character > '9' {
			return false
		}
	}
	return true
}
