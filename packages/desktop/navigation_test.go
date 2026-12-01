package main

import (
	"bytes"
	"context"
	"strings"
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
	if !d.settings || !view.HasText("Settings") {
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
	if _, found := view.AccessByRole(ui.RoleButton, "Open settings"); found {
		t.Fatal("account details still show a title bar settings button")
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

func TestSettingsBackTargetsFollowTheRoute(t *testing.T) {
	d := &desktop{settings: true, loaded: true}
	d.prefs.doc = settingsDocument{Revision: "fixture", Accounts: []settingsAccount{{ID: "studio", Provider: "codex", Enabled: true}}}
	d.prefs.page = "add"
	view := ui.NewTester(d.view, 820, 480)
	back := func(label string) ui.Rect {
		t.Helper()
		button, ok := view.AccessByRole(ui.RoleButton, label)
		if !ok || button.Bounds.W < 44 || button.Bounds.H < 40 {
			t.Fatalf("%q does not have a full navigation target: %+v", label, button.Bounds)
		}
		return button.Bounds
	}
	if view.HasText("Done") || view.HasText("Overview") {
		t.Fatal("Add account contains a second exit action")
	}
	target := back("Back to accounts")
	view.ClickAt(target.X+2, target.Y+2)
	if d.prefs.page != "accounts" {
		t.Fatal("the outer edge of the Add back button did not return to Accounts")
	}
	target = back("Back to Overview")
	tab, ok := view.AccessByRole(ui.RoleButton, "Accounts")
	if !ok || target.X+target.W > tab.Bounds.X {
		t.Fatal("the primary back button must precede the tabs")
	}
	view.ClickAt(target.X+2, target.Y+2)
	if d.settings {
		t.Fatal("the primary back button did not return to Overview")
	}
}

func TestSettingsBreadcrumbsNavigateAncestorsAndProtectDrafts(t *testing.T) {
	account := settingsAccount{ID: "studio", Provider: "codex", Label: "Studio", Enabled: true}
	d := &desktop{settings: true, loaded: true}
	d.prefs.doc = settingsDocument{Revision: "fixture", Accounts: []settingsAccount{account}}
	d.startAccountForm(settingsAccount{Provider: "minimax"}, false)
	view := ui.NewTester(d.view, 660, 620)
	current := func(label string) {
		t.Helper()
		item, ok := view.AccessByRole(ui.RoleText, label)
		if !ok || item.Current != ui.CurrentPage {
			t.Fatalf("%q is not the current breadcrumb: %+v", label, item)
		}
	}
	ancestor := func(label string) {
		t.Helper()
		link, ok := view.AccessByRole(ui.RoleLink, label)
		if !ok || link.Bounds.W < 1 || link.Offscreen {
			t.Fatalf("missing breadcrumb link %q", label)
		}
		view.ClickAt(link.Bounds.X+link.Bounds.W/2, link.Bounds.Y+link.Bounds.H/2)
	}
	click := func(label string) {
		t.Helper()
		if err := view.Click(label); err != nil {
			t.Fatal(err)
		}
	}

	noBreadcrumb := func() {
		t.Helper()
		if _, ok := view.AccessByRole(ui.RoleNavigation, "Settings breadcrumb"); ok {
			t.Fatalf("unexpected breadcrumb on %s/%s", d.prefs.page, d.prefs.misc.section)
		}
	}
	current("Connect MiniMax")
	if _, found := view.AccessByRole(ui.RoleLink, "Settings"); found {
		t.Fatal("the account path must start at Accounts")
	}
	d.prefs.form.account.Label = "Unsaved"
	ancestor("Add account")
	if d.prefs.pending == nil || d.prefs.page != "form" {
		t.Fatal("breadcrumb left a dirty form without confirmation")
	}
	click("Keep editing")
	if d.prefs.form.account.Label != "Unsaved" {
		t.Fatal("keeping the form lost its draft")
	}
	ancestor("Add account")
	click("Discard changes")
	current("Add account")
	ancestor("Accounts")
	if d.prefs.page != "accounts" {
		t.Fatal("the parent link did not open the account list")
	}
	noBreadcrumb()
	account.Label = strings.Repeat("Studio ", 50) + "West"
	d.startAccountForm(account, true)
	view.Frame()
	current("Edit " + account.Label)
	trail, ok := view.AccessByRole(ui.RoleNavigation, "Settings breadcrumb")
	if !ok || trail.Bounds.X+trail.Bounds.W > 660 {
		t.Fatalf("long account name pushed the breadcrumb outside the window: %+v", trail)
	}
	if _, found := view.AccessByRole(ui.RoleLink, "Add account"); found {
		t.Fatal("editing an existing account should lead directly back to Accounts")
	}
	ancestor("Accounts")
	if d.prefs.page != "accounts" {
		t.Fatal("the edit form did not return to the account list")
	}
	noBreadcrumb()

	d.showSettingsPage("misc")
	for _, section := range settingsMiscSections {
		d.goSettingsMiscSection(section.key)
		view.Frame()
		noBreadcrumb()
	}
	d.prefs.doc.Accounts = nil
	d.showSettingsPage("accounts")
	view.Frame()
	current("Add account")
	ancestor("Accounts")
	current("Add account")
}

func TestBusyRefreshIsDisabledForAssistiveTechnology(t *testing.T) {
	d := desktop{loaded: true, busy: true, ledger: ledger{accounts: []accountSnapshot{{Account: "studio"}}}}
	view := ui.NewTester(d.view, 1090, 620)
	button, found := view.AccessByRole(ui.RoleButton, "Refresh")
	if !found || !button.Disabled {
		t.Fatalf("refresh busy state = %+v, found %v", button, found)
	}
	if err := view.Click("Open settings"); err != nil || !d.settings {
		t.Fatalf("settings did not open during refresh: %v", err)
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
