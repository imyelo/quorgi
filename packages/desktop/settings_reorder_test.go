package main

import (
	"context"
	"path/filepath"
	"reflect"
	"testing"

	"github.com/egoist/mygo/ui"
)

func TestSettingsAccountOrderRetainsMonitoringGroups(t *testing.T) {
	accounts := []settingsAccount{{ID: "a", Enabled: true}, {ID: "paused"}, {ID: "b", Enabled: true}, {ID: "c", Enabled: true}}
	for _, test := range []struct {
		from, to string
		want     []string
	}{
		{"a", "c", []string{"b", "paused", "c", "a"}},
		{"c", "a", []string{"c", "paused", "a", "b"}},
		{"a", "paused", nil}, {"missing", "a", nil}, {"a", "a", nil},
	} {
		got, changed := settingsAccountOrder(accounts, test.from, test.to)
		if !reflect.DeepEqual(got, test.want) || changed != (test.want != nil) {
			t.Errorf("%s→%s: %v, changed=%v", test.from, test.to, got, changed)
		}
	}
	if accounts[0].ID != "a" {
		t.Fatal("preparing an order mutated the saved document")
	}
}

func TestDesktopAccountHandleDragPersistsWithinItsMonitoringGroup(t *testing.T) {
	home := contractHome(t)
	writeContractFile(t, filepath.Join(home, "config.toml"), `# Keep interleaved global slots and nested tables.
[[accounts]]
id='a'
provider='codex'
credential={kind='none'}
[accounts.options]
base_url='https://a.example'
[[accounts]]
id='paused'
provider='codex'
enabled=false
credential={kind='none'}
[[accounts]]
id='b'
provider='codex'
credential={kind='none'}
[accounts.options]
base_url='https://b.example'
[[accounts]]
id='c'
provider='codex'
credential={kind='none'}
`)
	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan func(), 32)
	d := &desktop{busy: true, update: func(f func()) { events <- f }} // Keep the test local: no quota refresh.
	d.prefs = settingsState{ctx: ctx, page: "accounts"}
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	var err error
	d.prefs.doc, err = readSettings(ctx)
	if err != nil {
		t.Fatal(err)
	}
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawConfiguredAccounts(c) }, 900, 500)
	settle := func() {
		t.Helper()
		d.worker.Wait()
		for len(events) > 0 {
			(<-events)()
		}
		view.Frame()
		if d.prefs.problem != nil {
			t.Fatal(d.prefs.problem)
		}
	}
	drag := func(from, to string, escape bool) {
		t.Helper()
		handle, found := view.Find("Reorder " + from)
		if !found {
			t.Fatal("missing drag handle", from)
		}
		target, found := view.Find("Edit " + to)
		if !found {
			t.Fatal("missing drop row", to)
		}
		x, y := target.X+target.W/2, target.Y+target.H/2
		view.Press(handle.X+handle.W/2, handle.Y+handle.H/2)
		view.Move(handle.X+handle.W/2+8, handle.Y+handle.H/2)
		view.Move(x, y)
		if escape {
			view.Key(0, ui.KeyEscape)
		}
		view.Release(x, y)
		settle()
	}
	revision := d.prefs.doc.Revision
	drag("a", "paused", false)
	drag("a", "c", true)
	if d.prefs.doc.Revision != revision {
		t.Fatal("cross-group or cancelled drag wrote configuration")
	}
	drag("a", "c", false)
	read, err := readSettings(ctx)
	if err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, account := range read.Accounts {
		ids = append(ids, account.ID)
	}
	if !reflect.DeepEqual(ids, []string{"b", "paused", "c", "a"}) {
		t.Fatalf("persisted drag order = %v", ids)
	}
	if read.Accounts[0].Options["base_url"] != "https://b.example" || read.Accounts[3].Options["base_url"] != "https://a.example" || read.Accounts[1].Enabled {
		t.Fatal("drag changed account options or monitoring")
	}
	if d.prefs.page != "accounts" {
		t.Fatal("drag opened the account editor")
	}
}

func TestSettingsAccountDragPreviewTracksPointerAndClears(t *testing.T) {
	d := &desktop{}
	d.prefs.page = "accounts"
	d.prefs.doc.Accounts = []settingsAccount{{ID: "a", Enabled: true, Provider: "codex"}, {ID: "b", Enabled: true, Provider: "codex"}, {ID: "paused", Provider: "pen"}}
	view := ui.NewTester(func(c *ui.Context) {
		applyNight(c)
		if d.prefs.page == "accounts" {
			d.drawConfiguredAccounts(c)
		}
	}, 900, 500)
	view.Frame()
	handle, ok := view.Find("Reorder a")
	if !ok {
		t.Fatal("missing handle")
	}
	source, _ := view.Find("Edit a")
	startX, startY := handle.X+handle.W/2, handle.Y+handle.H/2
	before := view.Image()
	start := func() {
		view.Press(startX, startY)
		if d.prefs.accountDrag.id != "a" || d.prefs.accountDrag.active {
			t.Fatal("press did not mark source before drag threshold")
		}
		view.Move(startX+8, startY)
		view.Move(startX+100, startY+100)
		view.Frame()
	}
	cleared := func() {
		t.Helper()
		if d.prefs.accountDrag.id != "" || d.prefs.accountDrag.active {
			t.Fatal("drag state retained")
		}
		if _, ok := view.Find("Moving a"); ok {
			t.Fatal("preview retained")
		}
	}
	start()
	preview, ok := view.Find("Moving a")
	if !ok {
		t.Fatal("missing complete row preview")
	}
	if preview.X != source.X+100 || preview.Y != source.Y+100 || preview.W != min(source.W, 900-preview.X) || d.prefs.accountDrag.width != source.W || preview.H != 40 {
		t.Fatalf("preview %v does not follow pointer relative to source %v", preview, source)
	}
	original, _ := view.Find("Edit a")
	if original != source {
		t.Fatalf("source moved: %v -> %v", source, original)
	}
	after := view.Image()
	faded := false
	for y := int(source.Y); y < int(source.Y+source.H); y++ {
		for x := int(source.X); x < int(source.X+source.W); x++ {
			if before.RGBAAt(x, y) != after.RGBAAt(x, y) {
				faded = true
			}
		}
	}
	if !faded {
		t.Fatal("source row did not fade")
	}
	target, _ := view.Find("Edit b")
	view.Move(target.X+target.W/2, target.Y+target.H/2)
	if d.settingsAccountDropTarget() != "b" {
		t.Fatal("same-group insertion target not highlighted")
	}
	paused, _ := view.Find("Edit paused")
	view.Move(paused.X+paused.W/2, paused.Y+paused.H/2)
	if d.settingsAccountDropTarget() != "" {
		t.Fatal("paused group accepted monitoring insertion")
	}
	view.Key(0, ui.KeyEscape)
	view.Release(startX+100, startY+100)
	cleared()
	start()
	view.CancelPress()
	cleared()
	start()
	view.Release(-20, -20)
	cleared()
	start()
	d.showSettingsPage("misc")
	view.Frame()
	cleared()
	view.Release(startX+100, startY+100)
	if d.prefs.saving {
		t.Fatal("cancelled or external release attempted save")
	}
}

func TestSettingsBackCancelsAccountDragBeforeLeaving(t *testing.T) {
	d := &desktop{}
	d.prefs.page = "accounts"
	d.prefs.accountDrag = settingsAccountDragState{id: "synthetic", active: true}
	d.settingsBack()
	if d.prefs.page != "accounts" || d.prefs.accountDrag.id != "" {
		t.Fatal("Escape left page instead of cancelling drag")
	}
}

func TestSettingsAccountDropRejectsRowsOutsideViewport(t *testing.T) {
	d := &desktop{}
	d.prefs.doc.Accounts = []settingsAccount{{ID: "a", Enabled: true}, {ID: "b", Enabled: true}}
	d.prefs.accountDrag = settingsAccountDragState{id: "a", enabled: true, active: true, x: 40, y: 220,
		viewport: ui.Rect{X: 0, Y: 50, W: 200, H: 100}, rows: map[string]ui.Rect{"b": {X: 0, Y: 200, W: 200, H: 40}}}
	if d.settingsAccountDropTarget() != "" {
		t.Fatal("clipped row accepted outside viewport")
	}
	d.prefs.accountDrag.y = 120
	d.prefs.accountDrag.rows["b"] = ui.Rect{X: 0, Y: 100, W: 200, H: 40}
	if d.settingsAccountDropTarget() != "b" {
		t.Fatal("visible same-group row rejected")
	}
}
