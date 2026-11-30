package main

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func contractHome(t *testing.T) string {
	t.Helper()
	binary := os.Getenv("QUORGI_TEST_BIN")
	if binary == "" {
		t.Skip("set QUORGI_TEST_BIN to run against the real CLI")
	}
	binary, err := filepath.Abs(binary)
	if err != nil {
		t.Fatal(err)
	}
	home := t.TempDir()
	t.Setenv("QUORGI_BIN", binary)
	t.Setenv("QUORGI_HOME", home)
	return home
}

func writeContractFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(contents), 0600); err != nil {
		t.Fatal(err)
	}
}

func TestCLIContractUnobservedAndFailedRefresh(t *testing.T) {
	home := contractHome(t)
	writeContractFile(t, filepath.Join(home, "config.toml"), fmt.Sprintf(`
[[accounts]]
id = "codex-work"
provider = "codex"
label = "Work"
credential = { kind = "file", name = %q }

[[accounts]]
id = "codex-disabled"
provider = "codex"
enabled = false
credential = { kind = "none" }
`, filepath.Join(home, "missing-credential.json")))
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	labels, err := readAccounts(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if labels["codex-work"] != "Work" || labels["codex-disabled"] != "codex-disabled" {
		t.Fatalf("unexpected labels: %#v", labels)
	}
	accounts, err := readUsage(ctx, "get", true)
	if err != nil {
		t.Fatal(err)
	}
	if len(accounts) != 1 || accounts[0].Account != "codex-work" {
		t.Fatalf("cached usage must include only enabled accounts: %#v", accounts)
	}
	account := accounts[0]
	if account.Status != "unavailable" || account.ObservedAt != nil || account.AgeSecs != nil || len(account.Windows) != 0 {
		t.Fatalf("an unobserved account must preserve absent data: %#v", account)
	}
	accounts, err = readUsage(ctx, "refresh", false)
	if err != nil {
		t.Fatalf("a valid all-failed refresh must return its account diagnostics: %v", err)
	}
	if len(accounts) != 1 || accounts[0].Status != "misconfigured" || accounts[0].Error == nil || accounts[0].Error.Message == "" {
		t.Fatalf("missing credential must produce a diagnostic: %#v", accounts)
	}
}

func TestCLIContractRefreshAndCachedZeroPercent(t *testing.T) {
	home := contractHome(t)
	fixture := filepath.Join("..", "..", "crates", "providers", "tests", "fixtures", "ok-full")
	usage, err := os.ReadFile(filepath.Join(fixture, "usage.json"))
	if err != nil {
		t.Fatal(err)
	}
	body := strings.Replace(string(usage), `"used_percent": 42`, `"used_percent": 0`, 1)
	var hits atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprint(w, body)
	}))
	defer server.Close()
	credential, err := os.ReadFile(filepath.Join(fixture, "auth.json"))
	if err != nil {
		t.Fatal(err)
	}
	credentialPath := filepath.Join(home, "credential.json")
	writeContractFile(t, credentialPath, string(credential))
	writeContractFile(t, filepath.Join(home, "config.toml"), fmt.Sprintf(`
[[accounts]]
id = "codex-work"
provider = "codex"
credential = { kind = "file", name = %q }
options = { base_url = %q }
`, credentialPath, server.URL))
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	previewed := false
	first, err := loadLedger(ctx, false, func(cached ledger) {
		previewed = true
		if hits.Load() != 0 || len(cached.accounts) != 1 || cached.accounts[0].ObservedAt != nil {
			t.Fatalf("expected the saved ledger before any requests: %+v", cached)
		}
	})
	if err != nil {
		t.Fatal(err)
	}
	if !previewed {
		t.Fatal("first load skipped the cached ledger")
	}
	accounts := first.accounts
	if len(accounts) != 1 || accounts[0].Status != "ok" || len(accounts[0].Windows) != 2 {
		t.Fatalf("unexpected refreshed usage: %#v", accounts)
	}
	account := accounts[0]
	window := account.Windows[0]
	if window.UsedPercent == nil || *window.UsedPercent != 0 || window.RemainingPercent == nil || *window.RemainingPercent != 100 {
		t.Fatalf("zero percentages must survive decoding: %#v", window)
	}
	if account.ObservedAt == nil || account.AgeSecs == nil || len(account.Balances) != 1 || account.Balances[0].Value != 12.5 {
		t.Fatalf("timestamps and balances must survive decoding: %#v", account)
	}
	requests := hits.Load()
	if requests == 0 {
		t.Fatal("refresh did not contact the local fixture server")
	}
	second, err := loadLedger(ctx, false, func(ledger) { t.Fatal("fresh ledger scheduled a live read") })
	if err != nil {
		t.Fatal(err)
	}
	cached := second.accounts
	if hits.Load() != requests {
		t.Fatal("cached read contacted the fixture server")
	}
	if len(cached) != 1 || cached[0].ObservedAt == nil || !cached[0].ObservedAt.Equal(*account.ObservedAt) || cached[0].Windows[0].UsedPercent == nil || *cached[0].Windows[0].UsedPercent != 0 {
		t.Fatalf("cached read must retain the observation and zero percentage: %#v", cached)
	}
}
