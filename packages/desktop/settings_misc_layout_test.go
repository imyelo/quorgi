package main

import (
	"fmt"
	"testing"

	"github.com/egoist/mygo/ui"
)

func TestMiscWithoutDockOpensFirstAvailableTab(t *testing.T) {
	for _, previous := range []string{"", "common"} {
		d := settingsNavigationFixture()
		d.settings = true
		d.prefs.misc.section = previous
		view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
		if err := view.Click("Misc"); err != nil {
			t.Fatal(err)
		}
		if _, found := view.AccessByRole(ui.RoleButton, "Common"); found {
			t.Fatal("Common must be omitted without Dock support")
		}
		if _, found := view.AccessByRole(ui.RoleSwitch, "Hide Dock icon"); found {
			t.Fatal("Dock preference must be omitted without Dock support")
		}
		currency, ok := view.AccessByRole(ui.RoleButton, "Currency & exchange rates")
		if !ok || currency.Current != ui.CurrentPage || !view.HasText("Display currency") {
			t.Fatalf("expected the currency tab and its contents after opening Misc from %q", previous)
		}
	}
}

func TestMiscNavigationAdaptsToWindowWidth(t *testing.T) {
	for _, width := range []int{660, 1090} {
		t.Run(fmt.Sprint(width), func(t *testing.T) {
			d := &desktop{}
			d.prefs.page = "misc"
			d.prefs.doc.Revision = "test"
			d.startSettingsMisc()
			view := ui.NewTester(func(c *ui.Context) {
				applyNight(c)
				page := ui.Column(c).FillWidth().FillHeight().Padding(12, 24).Gap(12)
				page.Children(func() { d.drawSettings(c, page) })
			}, width, 620)
			misc, ok := view.AccessByRole(ui.RoleButton, "Misc")
			if !ok {
				t.Fatal("missing Misc destination")
			}
			currency, ok := view.AccessByRole(ui.RoleButton, "Currency & exchange rates")
			if !ok {
				t.Fatal("missing currency section")
			}
			last, ok := view.AccessByRole(ui.RoleButton, "Precondition")
			if !ok {
				t.Fatal("missing final section")
			}
			if width == 1090 {
				if currency.Bounds.Y >= misc.Bounds.Y+misc.Bounds.H || currency.Bounds.X <= misc.Bounds.X+misc.Bounds.W {
					t.Fatalf("wide sections do not share the destination row: misc=%+v section=%+v", misc.Bounds, currency.Bounds)
				}
			} else if currency.Bounds.Y < misc.Bounds.Y+misc.Bounds.H {
				t.Fatalf("narrow sections overlap destination row: misc=%+v section=%+v", misc.Bounds, currency.Bounds)
			}
			if end := last.Bounds.X + last.Bounds.W; end < float32(width)-25 || end > float32(width)-23 {
				t.Fatalf("sections are not aligned to the right content edge: %+v", last.Bounds)
			}
		})
	}
}
