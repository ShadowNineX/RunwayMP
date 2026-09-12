// Package steamauth adapts an operator-owned native Steam game-server helper
// to the control plane's ticket verifier. The helper is intentionally external:
// RunwayMP neither redistributes Steamworks nor accepts tickets without native
// BeginAuthSession/ValidateAuthTicketResponse validation.
package steamauth

import (
	"bytes"
	"context"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"regexp"
	"strconv"
	"strings"
)

var ErrUnavailable = errors.New("native Steam ticket verifier is not configured")
var errHelperOutputLimit = errors.New("native Steam verifier output limit exceeded")

var (
	beginAuthCodePattern = regexp.MustCompile(`^Steam BeginAuthSession rejected ticket \(code ([0-9]{1,3})\)$`)
	responseCodePattern  = regexp.MustCompile(`^Steam ticket validation rejected \(code ([0-9]{1,3})\)$`)
)

// VerificationError carries only a stable operator diagnostic category. It
// deliberately excludes helper text, tickets, and claimed Steam IDs.
type VerificationError struct{ Category string }

func (e *VerificationError) Error() string      { return "native Steam verifier: " + e.Category }
func (e *VerificationError) Diagnostic() string { return e.Category }

type boundedBuffer struct {
	data     bytes.Buffer
	limit    int
	exceeded bool
}

func (b *boundedBuffer) Write(data []byte) (int, error) {
	remaining := b.limit - b.data.Len()
	if remaining <= 0 {
		b.exceeded = true
		return len(data), errHelperOutputLimit
	}
	if len(data) > remaining {
		_, _ = b.data.Write(data[:remaining])
		b.exceeded = true
		return len(data), errHelperOutputLimit
	}
	return b.data.Write(data)
}

func (b *boundedBuffer) Bytes() []byte { return b.data.Bytes() }

type NativeHelperVerifier struct {
	// HelperPath is an operator-provisioned executable linked against the
	// appropriate Steamworks game-server runtime. It receives one JSON object
	// on stdin and writes one JSON object on stdout; tickets never enter argv.
	HelperPath string
}

// LocalDevVerifier is intentionally a separate verifier. It accepts only the
// synthetic proof emitted by the loopback-only development client, so the
// production master cannot accidentally enable guest authentication by
// changing a client setting.
type LocalDevVerifier struct{}

func (LocalDevVerifier) Verify(ctx context.Context, ticket []byte, claimedPlayerID string) (string, error) {
	select {
	case <-ctx.Done():
		return "", ctx.Err()
	default:
	}
	if !validLocalDevID(claimedPlayerID) {
		return "", errors.New("invalid local development identity")
	}
	prefix := []byte("runwaymp-local:" + claimedPlayerID + ":")
	if len(ticket) <= len(prefix) || len(ticket) > 128 || subtle.ConstantTimeCompare(ticket[:len(prefix)], prefix) != 1 || !validLocalDevNonce(ticket[len(prefix):]) {
		return "", errors.New("invalid local development proof")
	}
	return claimedPlayerID, nil
}

func validLocalDevNonce(value []byte) bool {
	if len(value) == 0 {
		return false
	}
	for _, character := range value {
		if !((character >= '0' && character <= '9') || character == ':') {
			return false
		}
	}
	return true
}

func validLocalDevID(value string) bool {
	if len(value) < 7 || len(value) > 32 || !strings.HasPrefix(value, "local-") {
		return false
	}
	for _, character := range value[6:] {
		if !((character >= 'a' && character <= 'z') || (character >= 'A' && character <= 'Z') ||
			(character >= '0' && character <= '9') || character == '_' || character == '-') {
			return false
		}
	}
	return true
}

// Steam game-server initialization owns the configured ports, so isolated helper
// processes cannot run concurrently against one operator installation.
var nativeHelperSlot = make(chan struct{}, 1)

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
	select {
	case nativeHelperSlot <- struct{}{}:
		defer func() { <-nativeHelperSlot }()
	case <-ctx.Done():
		return "", &VerificationError{Category: "context_" + contextCategory(ctx.Err())}
	}
	command := exec.CommandContext(ctx, v.HelperPath, "--runwaymp-steam-auth-json")
	command.Stdin = strings.NewReader(string(payload))
	stdout := &boundedBuffer{limit: 4096}
	stderr := &boundedBuffer{limit: 4096}
	command.Stdout, command.Stderr = stdout, stderr
	runErr := command.Run()
	if stdout.exceeded || stderr.exceeded || errors.Is(runErr, errHelperOutputLimit) {
		return "", &VerificationError{Category: "protocol_output_too_large"}
	}
	if response, err := decodeResponse(stdout.Bytes()); err == nil {
		if !response.Valid {
			return "", &VerificationError{Category: helperCategory(response.Error)}
		}
		if runErr != nil {
			return "", &VerificationError{Category: "protocol_successful_response_with_failed_exit"}
		}
		if response.SteamID != claimedSteamID || !validSteamID(response.SteamID) {
			return "", &VerificationError{Category: "protocol_identity_mismatch"}
		}
		return response.SteamID, nil
	}
	if ctx.Err() != nil {
		return "", &VerificationError{Category: "context_" + contextCategory(ctx.Err())}
	}
	if runErr != nil {
		return "", &VerificationError{Category: "helper_exit_without_valid_response"}
	}
	return "", &VerificationError{Category: "protocol_invalid_response"}
}

func contextCategory(err error) string {
	if errors.Is(err, context.DeadlineExceeded) {
		return "deadline_exceeded"
	}
	return "canceled"
}

// helperCategory recognizes only broad, non-sensitive failure classes. The
// raw helper string is never returned or logged because it is operator input.
func helperCategory(value string) string {
	if matches := beginAuthCodePattern.FindStringSubmatch(value); len(matches) == 2 && validSteamResultCode(matches[1]) {
		return "ticket_begin_" + matches[1]
	}
	if matches := responseCodePattern.FindStringSubmatch(value); len(matches) == 2 && validSteamResultCode(matches[1]) {
		return "ticket_response_" + matches[1]
	}
	value = strings.ToLower(strings.TrimSpace(value))
	if value == "steam ticket validation timed out" {
		return "ticket_timeout"
	}
	if value == "steam game-server runtime app id mismatch" {
		return "runtime_app_id_mismatch"
	}
	switch {
	case strings.Contains(value, "runtime"):
		return "runtime_unavailable"
	case strings.Contains(value, "initialization"):
		return "runtime_initialization_failed"
	case strings.Contains(value, "interface"):
		return "runtime_interface_mismatch"
	case strings.Contains(value, "login"):
		return "login_failed"
	case strings.Contains(value, "begin"):
		return "ticket_begin_rejected"
	case strings.Contains(value, "callback"):
		return "ticket_callback_failed"
	case strings.Contains(value, "timeout") || strings.Contains(value, "timed out"):
		return "ticket_timeout"
	case strings.Contains(value, "ticket"):
		return "ticket_rejected"
	default:
		return "helper_rejected"
	}
}

// validSteamResultCode accepts canonical, bounded result numbers only.
func validSteamResultCode(value string) bool {
	code, err := strconv.Atoi(value)
	return err == nil && code >= 0 && code <= 127 && strconv.Itoa(code) == value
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
