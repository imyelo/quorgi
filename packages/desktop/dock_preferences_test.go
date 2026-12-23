package main

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

func TestCommonDockDraft(t *testing.T) {
	d := &desktop{settings: true, loaded: true, nextCheck: time.Now().Add(time.Hour), dock: &dockPreferences{}}
	d.prefs.doc.Revision = "test"
	d.showSettingsPage("misc")
	view := ui.NewTesterWith(d.view, 1090, 318, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	common, ok := view.AccessByRole(ui.RoleButton, "Common")
	currency, found := view.AccessByRole(ui.RoleButton, "Currency & exchange rates")
	if !ok || !found || common.Bounds.X+common.Bounds.W > currency.Bounds.X {
		t.Fatal("Common must precede the currency tab")
	}
	check := func(checked bool) {
		t.Helper()
		toggle, ok := view.AccessByRole(ui.RoleSwitch, "Hide Dock icon")
		if !ok || toggle.Checked != checked || toggle.Offscreen || toggle.Disabled {
			t.Fatalf("Dock switch = %+v, want checked %v", toggle, checked)
		}
		if mygo.App.ActivationPolicy() != mygo.ActivationPolicyRegular {
			t.Fatal("editing or discarding a draft hid the Dock icon")
		}
	}
	check(false)
	clickDockSwitch(t, view)
	check(true)
	if !view.HasText("Unsaved changes") {
		t.Fatal("toggling the Dock icon did not mark the form dirty")
	}
	if err := view.Click("Discard changes"); err != nil {
		t.Fatal(err)
	}
	check(false)
}

func clickDockSwitch(t *testing.T, view *ui.Tester) {
	t.Helper()
	toggle, ok := view.AccessByRole(ui.RoleSwitch, "Hide Dock icon")
	if !ok || toggle.Disabled || toggle.Offscreen {
		t.Fatalf("Dock switch is unavailable: %+v", toggle)
	}
	b := toggle.Bounds
	view.ClickAt(b.X+b.W/2, b.Y+b.H/2)
}

func TestSaveDockPreferenceAcrossLaunches(t *testing.T) {
	t.Setenv("QUORGI_HOME", t.TempDir())
	t.Setenv("QUORGI_BIN", "missing-quorgi")
	t.Cleanup(mygo.App.Dock.Show)
	for _, want := range []mygo.ActivationPolicy{mygo.ActivationPolicyAccessory, mygo.ActivationPolicyRegular} {
		d, view, save := openDockSettings(t)
		clickDockSwitch(t, view)
		save()
		if !view.HasText("Changes saved on this device.") || mygo.App.ActivationPolicy() != want {
			t.Fatalf("saving Dock preference failed: policy %s, error %v", mygo.App.ActivationPolicy(), d.prefs.problem)
		}
		mygo.App.Dock.Show()
		_, reopened, _ := openDockSettings(t)
		toggle, found := reopened.AccessByRole(ui.RoleSwitch, "Hide Dock icon")
		if !found || toggle.Checked != (want == mygo.ActivationPolicyAccessory) || mygo.App.ActivationPolicy() != want {
			t.Fatalf("relaunch: checked %v, policy %s, want %s", toggle.Checked, mygo.App.ActivationPolicy(), want)
		}
	}
}

func TestDockSaveFailureKeepsDraftAndVisibleIcon(t *testing.T) {
	t.Setenv("QUORGI_HOME", filepath.Join(t.TempDir(), "blocked"))
	t.Cleanup(mygo.App.Dock.Show)
	d, view, save := openDockSettings(t)
	if err := os.WriteFile(os.Getenv("QUORGI_HOME"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	clickDockSwitch(t, view)
	save()
	toggle, ok := view.AccessByRole(ui.RoleSwitch, "Hide Dock icon")
	retry, found := view.AccessByRole(ui.RoleButton, "Save changes")
	if !ok || !toggle.Checked || !found || retry.Disabled || d.prefs.problem == nil || mygo.App.ActivationPolicy() != mygo.ActivationPolicyRegular {
		t.Fatalf("failed save should keep a retryable draft without hiding the icon: %v", d.prefs.problem)
	}
}

func openDockSettings(t *testing.T) (*desktop, *ui.Tester, func()) {
	t.Helper()
	d := &desktop{settings: true, loaded: true, nextCheck: time.Now().Add(time.Hour)}
	d.restoreDock()
	d.prefs.ctx = t.Context()
	d.prefs.doc.Revision = "test"
	d.showSettingsPage("misc")
	events := make(chan func(), 8)
	d.update = func(fn func()) { events <- fn }
	view := ui.NewTesterWith(d.view, 660, 360, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	return d, view, func() {
		t.Helper()
		if err := view.Click("Save changes"); err != nil {
			t.Fatal(err)
		}
		d.worker.Wait()
		for len(events) > 0 {
			(<-events)()
		}
		view.Frame()
	}
}
