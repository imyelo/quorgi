package main

import (
	"bytes"
	"fmt"
	"math"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func settingsNavigationFixture() *desktop {
	d := &desktop{loaded: true, ledger: ledger{
		accounts: []accountSnapshot{{Account: "studio", Provider: "codex", Status: "ok"}},
		labels:   map[string]string{"studio": "Studio"},
	}}
	d.prefs.doc = settingsDocument{Revision: "fixture", Accounts: []settingsAccount{{
		ID: "studio", Provider: "codex", Label: "Studio", Enabled: true,
		Credential: settingsCredential{Kind: "file", Name: "/tmp/codex-auth.json"},
	}}}
	d.prefs.page = "accounts"
	return d
}

func assertSettingsNavigationMotion(t *testing.T, view *ui.Tester, reduced bool) {
	t.Helper()
	assertSettingsNavigationMotionBelow(t, view, reduced, 0)
}

func assertSettingsNavigationMotionBelow(t *testing.T, view *ui.Tester, reduced bool, top int) {
	t.Helper()
	pixels := func() []byte {
		frame := view.Image()
		return frame.Pix[top*frame.Stride:]
	}
	view.Advance(settingsNavigationDuration / 4)
	moving := bytes.Clone(pixels())
	view.Advance(settingsNavigationDuration)
	if equal := bytes.Equal(moving, pixels()); equal != reduced {
		t.Fatalf("navigation motion does not follow ReduceMotion=%t", reduced)
	}
	settled := bytes.Clone(pixels())
	view.Advance(50 * time.Millisecond)
	if !bytes.Equal(settled, pixels()) {
		t.Fatal("navigation keeps repainting a different pose after it has settled")
	}
}

func TestSettingsNavigationAnimatesOverviewEntryAndReturn(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		t.Run(fmt.Sprintf("reduced=%t", reduced), func(t *testing.T) {
			d := settingsNavigationFixture()
			doc := d.prefs.doc
			view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: reduced}})
			if err := view.Click("Open settings"); err != nil {
				t.Fatal(err)
			}
			// Complete the read synchronously so provider work cannot change the frames.
			d.prefs.doc, d.prefs.loading = doc, false
			view.Frame()
			if !d.settings || !view.HasText("Monitoring") {
				t.Fatal("the settings action did not open the configured accounts")
			}
			assertSettingsNavigationMotion(t, view, reduced)
			if err := view.Click("Back to Overview"); err != nil {
				t.Fatal(err)
			}
			if d.settings || !view.HasText("All accounts") {
				t.Fatal("the settings back action did not restore Overview")
			}
			assertSettingsNavigationMotion(t, view, reduced)
		})
	}
}

func TestSettingsNavigationKeepsSharedControlsStill(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		t.Run(fmt.Sprintf("reduced=%t", reduced), func(t *testing.T) {
			d := settingsNavigationFixture()
			d.settings = true
			view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: reduced}})
			for _, destination := range []string{"Misc", "Frequency", "Precondition", "Currency & exchange rates", "Accounts"} {
				if err := view.Click(destination); err != nil {
					t.Fatal(err)
				}
				labels := []string{"Back to Overview", "Accounts", "Misc"}
				if d.prefs.page == "misc" && destination != "Misc" {
					labels = append(labels, "Currency & exchange rates", "Frequency", "Precondition")
				}
				bounds := make(map[string]ui.Rect, len(labels))
				for _, label := range labels {
					button, ok := view.AccessByRole(ui.RoleButton, label)
					if !ok || button.Offscreen {
						t.Fatalf("%s is missing while entering %s", label, destination)
					}
					bounds[label] = button.Bounds
				}
				// Restrict the motion check to the body so title resizing cannot satisfy it.
				top := 620
				for _, node := range view.AccessAll() {
					if node.Role == ui.RoleScroll {
						top = min(top, int(math.Ceil(float64(node.Bounds.Y))))
					}
				}
				if top == 620 {
					t.Fatal("missing settings body viewport")
				}
				assertSettingsNavigationMotionBelow(t, view, reduced, top)
				for label, before := range bounds {
					button, ok := view.AccessByRole(ui.RoleButton, label)
					primarySwitch := destination == "Accounts" || destination == "Misc"
					if primarySwitch && (label == "Accounts" || label == "Misc") {
						// Font metrics change the label bounds within the fixed navigation row.
						row := bounds["Back to Overview"]
						if !ok || button.Bounds.Y < row.Y || button.Bounds.Y+button.Bounds.H > row.Y+row.H {
							t.Fatalf("%s left the shared navigation row", label)
						}
					} else if !ok || button.Bounds != before {
						t.Fatalf("%s moved while entering %s: before=%+v, after=%+v", label, destination, before, button.Bounds)
					}
				}
			}
		})
	}
}

func TestSettingsFormNavigationContinuesThroughWindowResize(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		t.Run(fmt.Sprintf("reduced=%t", reduced), func(t *testing.T) {
			d := settingsNavigationFixture()
			d.settings = true
			view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: reduced}})
			if err := view.Click("Edit Studio"); err != nil {
				t.Fatal(err)
			}
			if d.prefs.page != "form" || !view.HasText("Save changes") {
				t.Fatal("the account action did not open its edit form")
			}
			view.Advance(settingsNavigationDuration / 4)
			view.SetSize(900, 620)
			resized := bytes.Clone(view.Image().Pix)
			view.Advance(settingsNavigationDuration / 4)
			if equal := bytes.Equal(resized, view.Image().Pix); equal != reduced {
				t.Fatalf("window resize interrupted navigation motion with ReduceMotion=%t", reduced)
			}
			view.Advance(settingsNavigationDuration)
			if err := view.Click("Cancel"); err != nil {
				t.Fatal(err)
			}
			if d.prefs.page != "accounts" || d.prefs.pending != nil {
				t.Fatal("Cancel did not return from the unchanged form")
			}
			assertSettingsNavigationMotion(t, view, reduced)
		})
	}
}

func assertSettingsNavigationDirection(t *testing.T, view *ui.Tester, reduced bool, label string, direction float32) {
	t.Helper()
	view.Advance(settingsNavigationDuration / 4)
	moving, found := view.AccessByRole(ui.RoleButton, label)
	if !found {
		t.Fatalf("missing navigation target %q", label)
	}
	view.Advance(settingsNavigationDuration)
	settled, found := view.AccessByRole(ui.RoleButton, label)
	if !found {
		t.Fatalf("missing settled navigation target %q", label)
	}
	delta := moving.Bounds.X - settled.Bounds.X
	if reduced {
		if delta != 0 {
			t.Fatalf("%s moved with ReduceMotion: %v", label, delta)
		}
	} else if delta*direction <= 0 {
		t.Fatalf("%s entered from the wrong direction: delta=%v, direction=%v", label, delta, direction)
	}
}

func TestSettingsAddNavigationMovesForwardAndBack(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		t.Run(fmt.Sprintf("reduced=%t", reduced), func(t *testing.T) {
			d := settingsNavigationFixture()
			d.settings = true
			view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: reduced}})
			for _, step := range []struct {
				action, target, page string
				direction            float32
			}{
				{"Add account…", "Set up MiniMax", "add", 1},
				{"Set up MiniMax", "Cancel", "form", 1},
				{"Back to add account", "Set up MiniMax", "add", -1},
				{"Back to accounts", "Edit Studio", "accounts", -1},
			} {
				if err := view.Click(step.action); err != nil {
					t.Fatal(err)
				}
				// This fixture has no discovery worker, so finish its scan immediately.
				if d.prefs.scanning {
					d.prefs.scanning = false
					view.Frame()
				}
				if d.prefs.page != step.page || d.prefs.pending != nil {
					t.Fatalf("%s opened %s with pending=%v", step.action, d.prefs.page, d.prefs.pending != nil)
				}
				assertSettingsNavigationDirection(t, view, reduced, step.target, step.direction)
			}
		})
	}
}

func TestFirstRunCanReturnToOverviewDuringNavigation(t *testing.T) {
	d := &desktop{loaded: true}
	view := ui.NewTester(d.view, 790, 500)
	view.Key(ui.Cmd, ui.KeyComma)
	d.prefs.loading = false
	d.prefs.doc.Revision = "fixture"
	d.showSettingsPage("accounts")
	view.Frame()
	if _, ok := view.AccessByRole(ui.RoleButton, "Set up MiniMax"); !ok {
		t.Fatal("Settings did not open Add account on first run")
	}
	view.Advance(settingsNavigationDuration / 4)
	view.Key(0, ui.KeyEscape)
	assertSettingsNavigationDirection(t, view, false, "Open account settings", -1)
	if d.settings || !view.HasText("No enabled accounts") {
		t.Fatal("the interrupted entrance did not return to the empty overview")
	}
}

func TestSettingsDestinationTitlesResizeTogetherAndReverse(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		t.Run(fmt.Sprintf("reduced=%t", reduced), func(t *testing.T) {
			d := settingsNavigationFixture()
			d.settings = true
			view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: reduced}})
			widths := func() [2]float32 {
				t.Helper()
				var result [2]float32
				for index, label := range []string{"Accounts", "Misc"} {
					text, found := view.AccessByRole(ui.RoleButton, label)
					if !found {
						t.Fatalf("missing destination title %q", label)
					}
					// The button adds six points of horizontal padding on each side.
					result[index] = text.Bounds.W - 12
				}
				return result
			}
			click := func(label string) {
				t.Helper()
				if err := view.Click(label); err != nil {
					t.Fatal(err)
				}
			}
			initial := widths()
			click("Misc")
			start := widths()
			view.Advance(settingsNavigationDuration / 2)
			middle := widths()
			if !reduced {
				if start != initial || middle[0] >= initial[0] || middle[1] <= initial[1] {
					t.Fatalf("destination titles did not resize together: initial=%v start=%v middle=%v", initial, start, middle)
				}
				click("Accounts")
				if widths() != middle {
					t.Fatal("reversing navigation jumped the title sizes")
				}
				view.Advance(settingsNavigationDuration / 4)
				reverse := widths()
				if reverse[0] <= middle[0] || reverse[1] >= middle[1] {
					t.Fatalf("title sizes did not reverse: %v -> %v", middle, reverse)
				}
				view.Advance(settingsNavigationDuration)
				if widths() != initial {
					t.Fatalf("reversed titles did not return to their original sizes: %v", widths())
				}
				click("Misc")
				view.Advance(settingsNavigationDuration)
			}
			final := widths()
			if reduced && (start != middle || middle != final) {
				t.Fatal("reduced-motion titles changed after the destination opened")
			}
			reference := ui.NewTester(func(c *ui.Context) {
				applyNight(c)
				ui.Row(c).Children(func() {
					ui.Text(c, "Accounts").FontSize(17).FontWeight(600)
					ui.Text(c, "Misc").FontSize(25).FontWeight(600)
				})
			}, 300, 100)
			for index, label := range []string{"Accounts", "Misc"} {
				text, _ := reference.Find(label)
				if math.Abs(float64(final[index]-text.W)) > .01 {
					t.Fatalf("%s did not reach its target font size: width=%v, want %v", label, final[index], text.W)
				}
			}
		})
	}
}

func TestSettingsPagesShareBottomSpaceAroundViewportAndFooter(t *testing.T) {
	for _, height := range []int{380, 620} {
		for _, route := range []string{"accounts", "add", "form", "display", "refresh", "protection"} {
			t.Run(fmt.Sprintf("%s/%dpx", route, height), func(t *testing.T) {
				d := settingsNavigationFixture()
				d.settings = true
				switch route {
				case "form":
					d.startAccountForm(d.prefs.doc.Accounts[0], true)
				case "display", "refresh", "protection":
					d.prefs.page = "misc"
					d.startSettingsMisc()
					d.prefs.misc.section = route
				default:
					d.prefs.page = route
				}
				view := ui.NewTesterWith(d.view, 1090, height, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
				var viewportBottom float32
				for _, node := range view.AccessAll() {
					if node.Role == ui.RoleScroll {
						if node.Bounds.H <= 0 {
							t.Fatalf("%s has no usable scroll viewport", route)
						}
						viewportBottom = max(viewportBottom, node.Bounds.Y+node.Bounds.H)
					}
				}
				bottom := viewportBottom
				if route == "display" || route == "protection" {
					save, found := view.AccessByRole(ui.RoleButton, "Save changes")
					if !found || save.Offscreen || save.Bounds.Y <= viewportBottom {
						t.Fatal("the settings footer is clipped or overlaps its scroll viewport")
					}
					bottom = save.Bounds.Y + save.Bounds.H
				}
				// The window frame contributes the remaining one-point inset.
				if math.Abs(float64(float32(height)-bottom-45)) > .1 {
					t.Fatalf("%s bottom space = %v, want 44 points plus the window frame", route, float32(height)-bottom)
				}
			})
		}
	}
}
