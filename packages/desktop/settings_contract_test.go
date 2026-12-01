package main

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

// Exercise the native controls against the same executable the app bundles.
// Run with QUORGI_TEST_BIN pointing at the current CLI.
func TestDesktopSettingsFirstRunAndConflict(t *testing.T) {
	home := contractHome(t)
	t.Setenv("HOME", home)
	t.Setenv("CODEX_HOME", filepath.Join(home, "codex"))
	t.Setenv("MINIMAX_API_KEY", "")
	t.Setenv("QUORGI_MAGPIE_URL", "http://127.0.0.1:1")
	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan func(), 32)
	d := &desktop{ctx: ctx, loaded: true, nextCheck: time.Now().Add(time.Hour), update: func(f func()) { events <- f }}
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	v := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	settle := func() {
		t.Helper()
		for {
			d.worker.Wait()
			if len(events) == 0 {
				break
			}
			for len(events) > 0 {
				(<-events)()
			}
		}
		v.Frame()
		if d.prefs.problem != nil {
			t.Fatal(d.prefs.problem)
		}
	}
	click := func(label string) {
		t.Helper()
		if err := v.Click(label); err != nil {
			t.Fatalf("%s: %v; visible: %v", label, err, v.Texts())
		}
		settle()
	}
	click("Open account settings")
	if !v.HasText("On this device") || !v.HasText("Choose a provider") {
		t.Fatalf("missing first-run choices: %v", v.Texts())
	}
	if v.HasText("Scan complete") {
		t.Fatal("opening Add account showed a manual scan confirmation")
	}
	if _, found := v.AccessByRole(ui.RoleButton, "Add Pen · CLI session"); found {
		t.Fatal("a Pen session was discovered before its file existed")
	}
	credential := filepath.Join(home, ".pencil", "session-cli.json")
	if err := os.MkdirAll(filepath.Dir(credential), 0700); err != nil {
		t.Fatal(err)
	}
	writeContractFile(t, credential, "{}")
	for _, width := range []int{1090, 660} {
		v.SetSize(width, 620)
		scanID := d.prefs.scanID
		click("Scan again")
		if d.prefs.scanID != scanID+1 || d.prefs.scanning || d.prefs.scanErr != nil {
			t.Fatalf("%dpx: Scan again did not finish a new discovery request: request=%d, scanning=%v, error=%v", width, d.prefs.scanID, d.prefs.scanning, d.prefs.scanErr)
		}
		if action, found := v.AccessByRole(ui.RoleButton, "Add Pen · CLI session"); !found || action.Disabled || action.Offscreen {
			t.Fatalf("%dpx: Scan again did not discover the new Pen session: %+v", width, action)
		}
		if len(d.prefs.doc.Accounts) != 0 {
			t.Fatal("Scan again added an account without confirmation")
		}
	}
	v.SetSize(1090, 620)
	click("Set up MiniMax")
	// The form action and its parent breadcrumb both say "Add account".
	add, found := v.AccessByRole(ui.RoleButton, "Add account")
	if !found || add.Disabled || add.Offscreen {
		t.Fatalf("missing Add account form action: %+v", add)
	}
	v.ClickAt(add.Bounds.X+add.Bounds.W/2, add.Bounds.Y+add.Bounds.H/2)
	settle()
	if d.prefs.page != "accounts" || len(d.prefs.doc.Accounts) != 1 {
		t.Fatalf("account not saved: %+v", d.prefs.doc.Accounts)
	}
	if d.prefs.doc.Accounts[0].Label != "" {
		t.Fatal("an optional display name was saved as a real value")
	}
	reread, err := readSettings(ctx)
	if err != nil || reread.Accounts[0].Label != "" {
		t.Fatalf("raw label did not survive CLI read: %+v, %v", reread, err)
	}
	click("Edit minimax")
	if d.accountFormDirty() || d.prefs.form.account.Label != "" {
		t.Fatal("reopening the account filled in its placeholder")
	}
	click("Cancel")
	if d.prefs.page != "accounts" {
		t.Fatalf("Cancel returned to %q", d.prefs.page)
	}
	path := filepath.Join(home, "config.toml")
	file, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0600)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = file.WriteString("\n# edited outside the desktop app\n"); err != nil {
		t.Fatal(err)
	}
	if err = file.Close(); err != nil {
		t.Fatal(err)
	}
	d.applySettings(map[string]any{"op": "set_monitoring", "id": d.prefs.doc.Accounts[0].ID, "enabled": false}, nil)
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	v.Frame()
	if !d.prefs.conflict || !v.HasText("Reload settings") {
		t.Fatalf("stale write was not recoverable: %v", d.prefs.problem)
	}
	click("Reload settings")
	if !d.prefs.doc.Accounts[0].Enabled {
		t.Fatal("stale request changed the account")
	}

	// Discovery must distinguish an existing paused account from a new source.
	click("Add account…")
	click("Add Pen · CLI session")
	click("Back to accounts")
	click("Edit Pen · CLI session")
	click("Monitor account")
	click("Save changes")
	click("Add account…")
	if !v.HasText("Added") || len(d.prefs.doc.Accounts) != 2 || d.prefs.doc.Accounts[1].Enabled {
		t.Fatalf("discovery lost the paused account: %v, page %s, %v", d.prefs.doc.Accounts, d.prefs.page, v.Texts())
	}
	click("Back to accounts")
	click("Edit Pen · CLI session")
	click("Advanced settings")
	// This fixed-height test window scrolls to the expanded form footer.
	advanced, found := v.AccessByRole(ui.RoleDisclosure, "Advanced settings")
	if !found {
		t.Fatal("missing Advanced settings disclosure")
	}
	v.Scroll(advanced.Bounds.X+advanced.Bounds.W/2, advanced.Bounds.Y+advanced.Bounds.H/2, 0, 500)
	v.Frame()
	click("Remove account…")
	click("Remove account")
	if len(d.prefs.doc.Accounts) != 1 {
		t.Fatal("removal did not update the account list")
	}
	if data, err := os.ReadFile(credential); err != nil || string(data) != "{}" {
		t.Fatalf("removal touched the credential: %v", err)
	}
}

func TestDesktopMiscSettingsRoundTrip(t *testing.T) {
	contractHome(t)
	ctx := context.Background()
	doc, err := readSettings(ctx)
	if err != nil {
		t.Fatal(err)
	}
	apply := func(op map[string]any) {
		t.Helper()
		op["revision"] = doc.Revision
		doc, err = writeSettings(ctx, op)
		if err != nil {
			t.Fatal(err)
		}
	}
	apply(map[string]any{"op": "set_display", "display": settingsDisplay{Currency: "CNY", Rate: map[string]float64{"USD": 7.1}}})
	if doc.Display.Rate["USD"] != 7.1 || doc.Display.Currency != "CNY" {
		t.Fatalf("unexpected display settings: %+v", doc.Display)
	}
	apply(map[string]any{"op": "set_refresh", "provider": "pen", "ttl_secs": 0})
	if r := doc.Refresh["pen"]; r.TTLSecs == nil || *r.TTLSecs != 0 || r.MinIntervalSecs != nil {
		t.Fatalf("unexpected refresh settings: %+v", r)
	}
	apply(map[string]any{"op": "set_protection", "protection": settingsProtection{Enabled: true, Expect: []string{"192.0.2.1"}}})
	if !doc.Protection.Enabled || len(doc.Protection.Expect) != 1 {
		t.Fatalf("unexpected protection settings: %+v", doc.Protection)
	}
	apply(map[string]any{"op": "set_protection", "protection": settingsProtection{}})
	apply(map[string]any{"op": "set_display", "display": settingsDisplay{Currency: "USD"}})
	if doc.Protection.Enabled || len(doc.Display.Rate) != 0 || doc.Display.Currency != "USD" {
		t.Fatalf("reset did not persist: %+v, %+v", doc.Protection, doc.Display)
	}
}

func TestDisplaySettingsKeepOriginalBalance(t *testing.T) {
	a := accountSnapshot{Balances: []amount{{Value: 10, Unit: "USD"}, {Value: 7, Unit: "credits"}}, display: settingsDisplay{Currency: "CNY", Rate: map[string]float64{"USD": 7.1}}}
	shown := a.displayedBalances()
	if len(shown) != 2 || shown[0] != (amount{71, "CNY"}) || shown[1] != a.Balances[1] || a.Balances[0].Unit != "USD" {
		t.Fatalf("converted=%+v, source=%+v", shown, a.Balances)
	}
}
