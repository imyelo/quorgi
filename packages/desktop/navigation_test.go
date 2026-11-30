package main

import (
	"bytes"
	"context"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestAcceptedLedgerPreservesSelectionByAccountID(t *testing.T) {
	studio := accountSnapshot{Account: "studio", Provider: "codex"}
	wallet := accountSnapshot{Account: "wallet", Provider: "deepseek"}
	d := desktop{selected: "wallet"}
	d.accept(ledger{accounts: []accountSnapshot{wallet, studio}})
	if d.selectedIndex() != 0 || d.selected != "wallet" {
		t.Fatal("refresh changed the selected account")
	}
	d.accept(ledger{accounts: []accountSnapshot{studio}})
	if d.selected != "" {
		t.Fatal("removing the expanded account must return to the overview")
	}
	d.settings = true
	d.accept(ledger{})
	if !d.settings || !d.loaded {
		t.Fatal("a refresh must preserve the settings page")
	}
}

func TestLedgerAndEmptyStateSizes(t *testing.T) {
	d := desktop{loaded: true, ledger: ledger{accounts: []accountSnapshot{{Account: "studio"}}}}
	for _, id := range []string{"", "studio"} {
		d.selectAccount(id)
		if w, h := d.preferredSize(); w != 1090 || h != 620 {
			t.Errorf("preferred size for %q = %dx%d", id, w, h)
		}
	}
	d.accept(ledger{})
	if w, h := d.preferredSize(); w != 790 || h != 318 {
		t.Errorf("empty size = %dx%d", w, h)
	}
}

func TestDesktopNavigationUsesKeyboardAndExposesSelection(t *testing.T) {
	d := desktop{loaded: true, ledger: ledger{
		labels: map[string]string{"studio": "Studio", "wallet": "API wallet"},
		accounts: []accountSnapshot{
			{Account: "studio", Provider: "codex", Status: "ok"},
			{Account: "wallet", Provider: "deepseek", Status: "ok", Balances: []amount{{Value: 12, Unit: "USD"}}},
		},
	}}
	view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	if !view.HasText("Quorgi") || view.HasText("Settings") {
		t.Fatal("expected Quorgi title bar and the accounts overview")
	}
	view.Key(ui.Cmd, ui.KeyComma)
	if !d.settings || !view.HasText("Open config.toml") {
		t.Fatal("Settings shortcut did not open the account configuration")
	}
	view.Key(0, ui.KeyEscape)
	if d.settings || !view.HasText("All accounts") {
		t.Fatal("Escape did not return from Settings to the ledger")
	}
	if err := view.Click("Open Studio"); err != nil {
		t.Fatal(err)
	}
	if d.selected != "studio" {
		t.Fatal("selecting a row did not expand that account")
	}
	view.Key(0, ui.KeyDown)
	if d.selected != "wallet" {
		t.Fatal("Down did not reveal the following account")
	}
	view.Key(0, ui.KeyUp)
	if d.selected != "studio" {
		t.Fatal("Up did not reveal the preceding account")
	}
	view.Key(0, ui.KeyEscape)
	if d.selected != "" || !view.HasText("All accounts") {
		t.Fatal("Escape did not return to the overview")
	}
}

func TestBusyRefreshIsDisabledForAssistiveTechnology(t *testing.T) {
	d := desktop{loaded: true, busy: true, ledger: ledger{accounts: []accountSnapshot{{Account: "studio"}}}}
	view := ui.NewTester(d.view, 1090, 620)
	button, found := view.AccessByRole(ui.RoleButton, "Refresh")
	if !found || !button.Disabled {
		t.Fatalf("refresh busy state = %+v, found %v", button, found)
	}
}

func TestSettingsUsesCLIConfigurationRoots(t *testing.T) {
	t.Setenv("HOME", "/tmp/test-home")
	t.Setenv("XDG_CONFIG_HOME", "/tmp/test-xdg")
	t.Setenv("QUORGI_HOME", "/tmp/test-quorgi")
	for _, step := range []struct{ clear, want string }{
		{"", "/tmp/test-quorgi/config.toml"},
		{"QUORGI_HOME", "/tmp/test-xdg/quorgi/config.toml"},
		{"XDG_CONFIG_HOME", "/tmp/test-home/.config/quorgi/config.toml"},
	} {
		if step.clear != "" {
			t.Setenv(step.clear, "")
		}
		if got := configFile(); got != step.want {
			t.Fatalf("configFile() = %q, want %q", got, step.want)
		}
	}
}

func TestVisibleSurfacesShareOneRefreshWorker(t *testing.T) {
	fakeCLI(t, `{"schema_version":1,"accounts":[]}`, "0")
	updates := make(chan func(), 2)
	d := &desktop{
		ctx: context.Background(), loaded: true,
		nextCheck: time.Now().Add(-time.Minute),
		update:    func(update func()) { updates <- update },
	}
	ui.NewTester(d.view, 790, 318)
	menu := &menuBar{desktop: d}
	ui.NewTester(menu.view, 360, 215)
	d.worker.Wait()
	if !d.busy || len(updates) != 1 {
		t.Fatalf("two visible surfaces started overlapping workers: busy %v, updates %d", d.busy, len(updates))
	}
	(<-updates)()
	if d.busy || d.nextCheck.IsZero() || d.problem == nil {
		t.Fatal("failed polling did not complete and schedule the shared retry deadline")
	}
}

func TestRefreshingIconHonorsReducedMotion(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		view := ui.NewTesterWith(func(c *ui.Context) {
			iconButton(c, "Refresh", refreshIcon, true)
		}, 48, 48, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: reduced}})
		start := bytes.Clone(view.Image().Pix)
		view.Advance(125 * time.Millisecond)
		if bytes.Equal(start, view.Image().Pix) != reduced {
			t.Errorf("refresh icon motion did not follow ReduceMotion=%t", reduced)
		}
	}
}
