package platform

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// SteamWebAPIConfig configures Steam's AuthenticateUserTicket endpoint. It is
// useful for deployments that have an approved publisher key. It is never a
// fallback identity provider: invalid configuration leaves authentication off.
type SteamWebAPIConfig struct {
	Endpoint string
	Key      string
	AppID    uint32
	Client   *http.Client
}

type SteamWebAPIVerifier struct {
	endpoint, key string
	appID         uint32
	client        *http.Client
}

func NewSteamWebAPIVerifier(cfg SteamWebAPIConfig) (*SteamWebAPIVerifier, error) {
	u, err := url.Parse(cfg.Endpoint)
	if err != nil || u.Scheme != "https" || u.Host == "" || strings.TrimSpace(cfg.Key) == "" || cfg.AppID == 0 {
		return nil, errors.New("Steam Web API requires HTTPS endpoint, key, and app ID")
	}
	c := cfg.Client
	if c == nil {
		c = &http.Client{Timeout: 5 * time.Second}
	}
	return &SteamWebAPIVerifier{endpoint: u.String(), key: cfg.Key, appID: cfg.AppID, client: c}, nil
}

func (v *SteamWebAPIVerifier) Verify(ctx context.Context, ticket []byte, claimedSteamID string) (string, error) {
	if len(ticket) == 0 || len(ticket) > 8192 || claimedSteamID == "" {
		return "", errors.New("invalid Steam ticket")
	}
	u, _ := url.Parse(v.endpoint)
	q := u.Query()
	q.Set("key", v.key)
	q.Set("appid", strconv.FormatUint(uint64(v.appID), 10))
	q.Set("ticket", hex.EncodeToString(ticket))
	u.RawQuery = q.Encode()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u.String(), nil)
	if err != nil {
		return "", err
	}
	resp, err := v.client.Do(req)
	if err != nil {
		return "", fmt.Errorf("Steam ticket verification request: %w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))
		return "", fmt.Errorf("Steam ticket verification status %d", resp.StatusCode)
	}
	var body struct {
		Response struct {
			Params struct {
				Result  string `json:"result"`
				SteamID string `json:"steamid"`
			} `json:"params"`
		} `json:"response"`
	}
	if err := json.NewDecoder(io.LimitReader(resp.Body, 64<<10)).Decode(&body); err != nil {
		return "", errors.New("invalid Steam ticket verification response")
	}
	if body.Response.Params.Result != "OK" || body.Response.Params.SteamID == "" || body.Response.Params.SteamID != claimedSteamID {
		return "", errors.New("Steam rejected ticket")
	}
	return body.Response.Params.SteamID, nil
}
