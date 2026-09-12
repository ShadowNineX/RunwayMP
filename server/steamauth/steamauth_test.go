package steamauth

import (
	"context"
	"errors"
	"fmt"
	"os"
	"strings"
	"testing"
	"time"
)

func TestMain(m *testing.M) {
	switch os.Getenv("RUNWAYMP_STEAMAUTH_TEST_HELPER") {
	case "rejected":
		fmt.Print(`{"valid":false,"error":"Steam ticket validation timed out"}`)
		os.Exit(7)
	case "begin-code":
		fmt.Print(`{"valid":false,"error":"Steam BeginAuthSession rejected ticket (code 5)"}`)
		os.Exit(7)
	case "response-code":
		fmt.Print(`{"valid":false,"error":"Steam ticket validation rejected (code 7)"}`)
		os.Exit(7)
	case "app-id-mismatch":
		fmt.Print(`{"valid":false,"error":"Steam game-server runtime app ID mismatch"}`)
		os.Exit(7)
	case "malformed":
		fmt.Print("{")
		os.Exit(7)
	case "stdout-large":
		fmt.Print(strings.Repeat("x", 4097))
		os.Exit(0)
	case "stderr-large":
		fmt.Fprint(os.Stderr, strings.Repeat("x", 4097))
		os.Exit(0)
	}
	os.Exit(m.Run())
}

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

func TestLocalDevVerifierRequiresItsSyntheticProof(t *testing.T) {
	verifier := LocalDevVerifier{}
	if id, err := verifier.Verify(context.Background(), []byte("runwaymp-local:local-test:100:1"), "local-test"); err != nil || id != "local-test" {
		t.Fatalf("local proof rejected: id=%q err=%v", id, err)
	}
	if _, err := verifier.Verify(context.Background(), []byte("real-steam-ticket"), "local-test"); err == nil {
		t.Fatal("accepted an arbitrary local proof")
	}
	if _, err := verifier.Verify(context.Background(), []byte("runwaymp-local:local-test:100:1"), "76561198000000000"); err == nil {
		t.Fatal("accepted a real Steam identity in local mode")
	}
}

func TestNativeHelperVerifierCategorizesRejectedNonzeroResponse(t *testing.T) {
	for _, test := range []struct {
		mode string
		want string
	}{
		{mode: "rejected", want: "ticket_timeout"},
		{mode: "begin-code", want: "ticket_begin_5"},
		{mode: "response-code", want: "ticket_response_7"},
		{mode: "app-id-mismatch", want: "runtime_app_id_mismatch"},
	} {
		t.Run(test.mode, func(t *testing.T) {
			t.Setenv("RUNWAYMP_STEAMAUTH_TEST_HELPER", test.mode)
			_, err := NativeHelperVerifier{HelperPath: os.Args[0]}.Verify(context.Background(), []byte{1}, "76561198000000000")
			if category := verificationCategory(t, err); category != test.want {
				t.Fatalf("category=%q", category)
			}
		})
	}
}

func TestNativeHelperVerifierCategorizesProtocolAndContextFailures(t *testing.T) {
	verifier := NativeHelperVerifier{HelperPath: os.Args[0]}
	for _, test := range []struct {
		name    string
		mode    string
		context context.Context
		want    string
	}{
		{name: "nonzero malformed", mode: "malformed", context: context.Background(), want: "helper_exit_without_valid_response"},
		{name: "stdout cap", mode: "stdout-large", context: context.Background(), want: "protocol_output_too_large"},
		{name: "stderr cap", mode: "stderr-large", context: context.Background(), want: "protocol_output_too_large"},
		{name: "expired context", context: expiredContext(), want: "context_deadline_exceeded"},
	} {
		t.Run(test.name, func(t *testing.T) {
			t.Setenv("RUNWAYMP_STEAMAUTH_TEST_HELPER", test.mode)
			_, err := verifier.Verify(test.context, []byte{1}, "76561198000000000")
			if category := verificationCategory(t, err); category != test.want {
				t.Fatalf("category=%q want=%q", category, test.want)
			}
		})
	}
}

func expiredContext() context.Context {
	ctx, cancel := context.WithDeadline(context.Background(), time.Now().Add(-time.Second))
	cancel()
	return ctx
}

func verificationCategory(t *testing.T, err error) string {
	t.Helper()
	var verificationError *VerificationError
	if !errors.As(err, &verificationError) {
		t.Fatalf("expected VerificationError, got %v", err)
	}
	return verificationError.Diagnostic()
}
