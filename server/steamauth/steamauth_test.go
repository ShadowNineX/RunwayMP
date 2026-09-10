package steamauth

import "testing"

func TestDecodeResponseRejectsAmbiguousOutput(t *testing.T) {
	if _, err := decodeResponse([]byte(`{"valid":true,"steam_id":"76561198000000000"} {}`)); err == nil {
		t.Fatal("accepted trailing response")
	}
	if _, err := decodeResponse([]byte(`{"valid":true,"steam_id":"76561198000000000","extra":true}`)); err == nil {
		t.Fatal("accepted unknown field")
	}
}

func TestSteamIDValidation(t *testing.T) {
	if !validSteamID("76561198000000000") {
		t.Fatal("rejected valid SteamID64")
	}
	for _, value := range []string{"", "7656119800000000", "7656119800000000x", "12345678901234567"} {
		if validSteamID(value) {
			t.Fatalf("accepted %q", value)
		}
	}
}
