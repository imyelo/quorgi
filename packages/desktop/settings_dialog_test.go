package main

import (
	"context"
	"path/filepath"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestSettingsRemoveDialogUsesIDFallbackAndKeepsCredential(t *testing.T) {
	d := &desktop{}
	d.prefs.doc.Accounts = []settingsAccount{{ID: "codex-studio", Credential: settingsCredential{Kind: "file", Name: "/Users/demo/.codex/auth.json"}}}
	d.prefs.removeID = "codex-studio"
	view := ui.NewTester(func(c *ui.Context) {
		applyNight(c)
		if d.prefs.removeID != "" {
			d.drawRemoveAccount(c)
		}
	}, 660, 340)
	dialog, ok := view.AccessByRole(ui.RoleDialog, "Remove codex-studio?")
	if !ok || dialog.Bounds.W != 500 || dialog.Bounds.Y < 0 || dialog.Bounds.Y+dialog.Bounds.H > 340 {
		t.Fatalf("confirmation does not match the bounded design dialog: %+v", dialog)
	}
	for _, label := range []string{"Cancel", "Remove account"} {
		control, found := view.Find(label)
		if !found || control.Y < 0 || control.Y+control.H > 340 {
			t.Errorf("confirmation action %q is outside the window: %+v", label, control)
		}
	}
	if !view.HasText("Your credential source is kept.") || !view.HasText("codex-studio") {
		t.Fatal("confirmation omitted the account identity or retained credential")
	}
	if err := view.Click("Cancel"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.removeID != "" || len(d.prefs.doc.Accounts) != 1 || d.prefs.doc.Accounts[0].Credential.Name != "/Users/demo/.codex/auth.json" {
		t.Fatal("canceling removal changed account configuration")
	}
}

func TestSettingsRemoveFailureKeepsConfirmationAndAccount(t *testing.T) {
	t.Setenv("QUORGI_BIN", filepath.Join(t.TempDir(), "missing-quorgi"))
	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan func(), 8)
	d := &desktop{update: func(callback func()) { events <- callback }}
	d.prefs.ctx = ctx
	d.prefs.doc.Revision = "synthetic-revision"
	d.prefs.doc.Accounts = []settingsAccount{{ID: "studio", Label: "Studio", Enabled: true}}
	d.prefs.removeID = "studio"
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawRemoveAccount(c) }, 660, 340)
	if err := view.Click("Remove account"); err != nil {
		t.Fatal(err)
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	view.Frame()
	if d.prefs.problem == nil || d.prefs.saving || d.prefs.removeID != "studio" || len(d.prefs.doc.Accounts) != 1 {
		t.Fatal("failed removal closed the dialog or lost the configured account")
	}
	if _, found := view.Find("Cancel"); !found {
		t.Fatal("failed removal lost its recovery action")
	}
}

func TestSettingsDiscardDialogKeepsOrRestoresDraft(t *testing.T) {
	d := &desktop{}
	d.prefs.page = "misc"
	d.prefs.doc.Display = settingsDisplay{Currency: "CNY", Rate: map[string]float64{"USD": 7.1}}
	d.startSettingsMisc()
	d.prefs.misc.display.Currency = "EUR"
	continued := 0
	d.prefs.pending = func() { continued++ }
	view := ui.NewTester(func(c *ui.Context) {
		applyNight(c)
		if d.prefs.pending != nil {
			d.drawDiscardSettings(c)
		}
	}, 660, 300)
	if _, found := view.AccessByRole(ui.RoleDialog, "Discard unsaved changes?"); !found {
		t.Fatal("discard did not use the shared Settings dialog")
	}
	if err := view.Click("Keep editing"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.pending != nil || !d.miscSettingsDirty() || d.prefs.misc.display.Currency != "EUR" || continued != 0 {
		t.Fatal("Keep editing changed the unsaved draft")
	}
	d.prefs.pending = func() { continued++ }
	view.Frame()
	if err := view.Click("Discard changes"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.pending != nil || d.miscSettingsDirty() || d.prefs.misc.display.Currency != "CNY" || continued != 1 {
		t.Fatal("Discard changes did not restore the saved configuration and continue once")
	}
}

func TestSettingsFrequencyDialogKeepsActionsVisibleInShortWindow(t *testing.T) {
	d := &desktop{}
	d.startSettingsMisc()
	d.prefs.misc.refresh = newSettingsRefreshDraft("zai", settingsRefresh{DefaultMinIntervalSecs: 60, DefaultTTLSecs: 300}, time.Now())
	d.prefs.misc.limitsOpen = true
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsRefreshDialog(c) }, 660, 500)
	dialog, found := view.AccessByRole(ui.RoleDialog, "Edit GLM (Z.ai) frequency")
	if !found || dialog.Bounds.W != 590 || dialog.Bounds.Y < 0 || dialog.Bounds.Y+dialog.Bounds.H > 500 {
		t.Fatalf("frequency dialog exceeds its short host: %+v", dialog)
	}
	for _, label := range []string{"Cancel", "Save changes"} {
		control, found := view.Find(label)
		if !found || control.Y < 0 || control.Y+control.H > 500 {
			t.Errorf("frequency action %q is outside the window: %+v", label, control)
		}
	}
	minimum, _ := view.Find("Minimum refresh interval in seconds")
	stale, _ := view.Find("Mark data stale after seconds")
	if minimum.Y != stale.Y {
		t.Fatal("numeric inputs lost top alignment")
	}
}

func TestSettingsCurrencyDropdownStaysInsideNarrowWindow(t *testing.T) {
	d := &desktop{settings: true, loaded: true, nextCheck: time.Now().Add(time.Hour)}
	d.prefs.doc.Revision = "synthetic-revision"
	d.prefs.page = "misc"
	d.prefs.doc.Display = settingsDisplay{Currency: "CNY", Rate: map[string]float64{"USD": 7.1}}
	d.startSettingsMisc()
	view := ui.NewTester(d.view, 660, 500)
	var right float32
	for _, label := range []string{"Currency & exchange rates", "Frequency", "Precondition"} {
		tab, ok := view.AccessByRole(ui.RoleButton, label)
		if !ok || tab.Bounds.W <= 0 || tab.Bounds.X < right || tab.Bounds.X+tab.Bounds.W > 660 {
			t.Fatalf("Misc tab %q is missing, clipped, or overlapping: %+v", label, tab.Bounds)
		}
		right = tab.Bounds.X + tab.Bounds.W
	}
	trigger, found := view.AccessByRole(ui.RolePopUpButton, "Display currency")
	if !found || trigger.Bounds.X < 0 || trigger.Bounds.X+trigger.Bounds.W > 660 {
		t.Fatalf("currency trigger overflows: %+v", trigger)
	}
	view.ClickAt(trigger.Bounds.X+trigger.Bounds.W/2, trigger.Bounds.Y+trigger.Bounds.H/2)
	for _, choice := range []string{"Provider currency", "CNY", "USD", "EUR", "JPY", "GBP", "HKD"} {
		item, found := view.AccessByRole(ui.RoleOption, choice)
		if !found || item.Bounds.X < 0 || item.Bounds.X+item.Bounds.W > 660 || item.Bounds.Y+item.Bounds.H > 500 {
			t.Errorf("currency option %q overflows the window: %+v", choice, item)
		}
	}
	if err := view.Click("EUR"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.misc.display.Currency != "EUR" || !d.miscSettingsDirty() {
		t.Fatal("the bounded popup did not update the currency draft")
	}
}
