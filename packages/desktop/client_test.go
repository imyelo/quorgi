package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func fakeCLI(t *testing.T, output string, exitCode string) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("the process fixture uses a POSIX shell")
	}
	directory := t.TempDir()
	binary := filepath.Join(directory, "quorgi")
	script := "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$QUORGI_TEST_ARGS\"\nprintf '%s' \"$QUORGI_TEST_STDOUT\"\nprintf '%s' \"$QUORGI_TEST_STDERR\" >&2\nexit \"$QUORGI_TEST_EXIT\"\n"
	if err := os.WriteFile(binary, []byte(script), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("QUORGI_BIN", binary)
	t.Setenv("QUORGI_TEST_STDOUT", output)
	t.Setenv("QUORGI_TEST_STDERR", "diagnostic text")
	t.Setenv("QUORGI_TEST_EXIT", exitCode)
	arguments := filepath.Join(directory, "arguments")
	t.Setenv("QUORGI_TEST_ARGS", arguments)
	return arguments
}

func TestReadAccountsUsesConfiguredBinaryAndLabels(t *testing.T) {
	arguments := fakeCLI(t, `{"schema_version":1,"accounts":[{"id":"work","label":"Work","enabled":true},{"id":"other","label":"","enabled":false}]}`, "0")
	labels, err := readAccounts(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if labels["work"] != "Work" || labels["other"] != "other" {
		t.Fatalf("unexpected labels: %#v", labels)
	}
	args, err := os.ReadFile(arguments)
	if err != nil || string(args) != "accounts\nlist\n--json\n" {
		t.Fatalf("unexpected arguments %q: %v", args, err)
	}
}

func TestReadUsagePreservesProviderDataAndUnknowns(t *testing.T) {
	arguments := fakeCLI(t, `{"schema_version":4,"accounts":[{
		"account":"work","provider":"codex","plan":"Pro","status":"held","stale":true,
		"observed_at":"2026-11-30T12:00:00Z","source_time":null,"age_secs":123,"unlimited":true,
		"windows":[{"id":"weekly","name":"Weekly","kind":"recurring","primary":true,"duration_secs":604800,
		"anchor":"rolling","starts_at":null,"used":{"value":4,"unit":"credits"},"limit":null,
		"remaining":null,"used_percent":40,"remaining_percent":null,"resets_at":"2026-12-01T12:00:00Z","expires_at":null}],
		"balances":[{"value":2.5,"unit":{"usd":"CNY"}}],
		"reset_cards":{"count":2,"cards":null},"error":{"message":"network precondition held"}
	}]}`, "0")
	accounts, err := readUsage(context.Background(), "get", true)
	if err != nil {
		t.Fatal(err)
	}
	if len(accounts) != 1 {
		t.Fatalf("unexpected account count: %d", len(accounts))
	}
	account := accounts[0]
	if account.Account != "work" || account.Provider != "codex" || account.Plan != "Pro" || account.Status != "held" || !account.Stale || !account.Unlimited {
		t.Fatalf("account fields lost: %#v", account)
	}
	if account.ObservedAt == nil || account.SourceTime != nil || account.AgeSecs == nil || *account.AgeSecs != 123 {
		t.Fatalf("observation fields lost: %#v", account)
	}
	window := account.Windows[0]
	if window.Used == nil || window.Used.Value != 4 || window.Used.Unit != "credits" || window.Remaining != nil || window.Limit != nil || window.RemainingPercent != nil || window.UsedPercent == nil || *window.UsedPercent != 40 {
		t.Fatalf("window quantities lost: %#v", window)
	}
	if !window.Primary || window.DurationSecs == nil || *window.DurationSecs != 604800 || window.Anchor == nil || *window.Anchor != "rolling" || window.StartsAt != nil || window.ResetsAt == nil || window.ExpiresAt != nil {
		t.Fatalf("window metadata lost: %#v", window)
	}
	if account.Balances[0].Value != 2.5 || account.Balances[0].Unit != "CNY" || account.ResetCards.Count != 2 || account.ResetCards.Cards != nil || account.Error.Message != "network precondition held" {
		t.Fatalf("balance or diagnostics lost: %#v", account)
	}
	args, _ := os.ReadFile(arguments)
	if string(args) != "get\n--json\n--cached-only\n" {
		t.Fatalf("unexpected arguments: %q", args)
	}
}

func TestRefreshReturnsPerAccountFailures(t *testing.T) {
	fakeCLI(t, `{"schema_version":4,"accounts":[{"account":"work","status":"unauthenticated","error":{"message":"expired"},"balances":[]}]}`, "1")
	accounts, err := readUsage(context.Background(), "refresh", false)
	if err != nil || len(accounts) != 1 || accounts[0].Status != "unauthenticated" {
		t.Fatalf("expected provider failure as data, got %#v, %v", accounts, err)
	}
	_, err = readUsage(context.Background(), "get", false)
	if err == nil || !strings.Contains(err.Error(), "diagnostic text") {
		t.Fatalf("expected process error with stderr, got %v", err)
	}
}

func TestReadUsageRejectsBrokenContracts(t *testing.T) {
	for _, test := range []struct{ name, output, code string }{
		{"malformed", `not json`, "0"},
		{"old schema", `{"schema_version":3,"accounts":[]}`, "0"},
		{"missing accounts", `{"schema_version":4}`, "0"},
		{"null accounts", `{"schema_version":4,"accounts":null}`, "0"},
		{"bad amount", `{"schema_version":4,"accounts":[{"balances":[{"value":4,"unit":7}]}]}`, "0"},
		{"fatal exit", `{"schema_version":4,"accounts":[{"status":"unavailable"}]}`, "2"},
		{"exit one without failure", `{"schema_version":4,"accounts":[{"status":"ok"}]}`, "1"},
	} {
		t.Run(test.name, func(t *testing.T) {
			fakeCLI(t, test.output, test.code)
			if _, err := readUsage(context.Background(), "refresh", false); err == nil {
				t.Fatal("broken contract accepted")
			}
		})
	}
}

func TestReadAccountsRejectsUnsupportedSchema(t *testing.T) {
	fakeCLI(t, `{"schema_version":2,"accounts":[]}`, "0")
	if _, err := readAccounts(context.Background()); err == nil {
		t.Fatal("unsupported account schema accepted")
	}
}

func TestReadUsageFindsBinaryOnPath(t *testing.T) {
	fakeCLI(t, `{"schema_version":4,"accounts":[]}`, "0")
	t.Setenv("PATH", filepath.Dir(os.Getenv("QUORGI_BIN"))+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("QUORGI_BIN", "")
	accounts, err := readUsage(context.Background(), "get", false)
	if err != nil || len(accounts) != 0 {
		t.Fatalf("PATH lookup failed: %#v, %v", accounts, err)
	}
}

func TestReadUsageCancelsProcess(t *testing.T) {
	fakeCLI(t, "", "0")
	if err := os.WriteFile(os.Getenv("QUORGI_BIN"), []byte("#!/bin/sh\nexec sleep 60\n"), 0700); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if _, err := readUsage(ctx, "get", false); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected cancellation, got %v", err)
	}
}

func TestReadUsageRejectsUnsupportedCommands(t *testing.T) {
	for _, command := range []string{"delete", "refresh"} {
		if _, err := readUsage(context.Background(), command, true); err == nil {
			t.Fatalf("invalid cached command %q accepted", command)
		}
	}
}
