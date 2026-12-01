package main

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestSettingsScanFeedbackAnimatesOnlyWhileActive(t *testing.T) {
	for _, reduced := range []bool{false, true} {
		t.Run(map[bool]string{false: "motion", true: "reduced motion"}[reduced], func(t *testing.T) {
			busy := false
			view := ui.NewTester(func(c *ui.Context) { applyNight(c); settingsScanButton(c, busy, false) }, 180, 40)
			view.SetPreferences(ui.Preferences{ReduceMotion: reduced})
			view.Frame()
			idle := append([]byte(nil), view.Image().Pix...)
			busy = true
			view.Frame()
			first := append([]byte(nil), view.Image().Pix...)
			if _, ok := view.Find("Scanning…"); !ok {
				t.Fatal("missing active scan label")
			}
			view.Advance(250 * time.Millisecond)
			view.Frame()
			moved := !bytes.Equal(first, view.Image().Pix)
			if moved == reduced {
				t.Fatalf("scan rotation changed=%v with ReduceMotion=%v", moved, reduced)
			}
			busy = false
			view.Frame()
			if !bytes.Equal(idle, view.Image().Pix) {
				t.Fatal("completed scan did not restore idle feedback")
			}
			busy = true
			view.Frame()
			view.Advance(250 * time.Millisecond)
			busy = false
			view.Frame()
			if !bytes.Equal(idle, view.Image().Pix) {
				t.Fatal("repeated scan did not reset")
			}
		})
	}
}

func TestSettingsAccountCapturedCursorAndRestoration(t *testing.T) {
	d := &desktop{}
	d.prefs.page = "accounts"
	d.prefs.doc.Accounts = []settingsAccount{{ID: "a", Enabled: true, Provider: "codex"}, {ID: "b", Enabled: true, Provider: "codex"}}
	view := ui.NewTester(func(c *ui.Context) {
		applyNight(c)
		if d.prefs.page == "accounts" {
			d.drawConfiguredAccounts(c)
		}
	}, 900, 400)
	view.Frame()
	h, _ := view.Find("Reorder a")
	x, y := h.X+h.W/2, h.Y+h.H/2
	view.Move(x, y)
	if view.Cursor() != ui.CursorGrab {
		t.Fatal("handle hover is not grab")
	}
	view.Press(x, y)
	if view.Cursor() != ui.CursorGrabbing {
		t.Fatal("press is not grabbing")
	}
	view.Move(10, 350)
	if view.Cursor() != ui.CursorGrabbing {
		t.Fatal("captured cursor did not extend beyond ghost/source")
	}
	view.Key(0, ui.KeyEscape)
	if view.Cursor() != ui.CursorDefault {
		t.Fatal("Escape left grabbing cursor")
	}
	view.Release(10, 350)
	view.Move(x, y)
	view.Press(x, y)
	view.Move(10, 350)
	view.CancelPress()
	if view.Cursor() == ui.CursorGrabbing {
		t.Fatal("cancel left grabbing cursor")
	}
	view.Move(x, y)
	view.Press(x, y)
	view.Move(10, 350)
	view.Release(10, 350)
	if view.Cursor() == ui.CursorGrabbing {
		t.Fatal("release left grabbing cursor")
	}
	view.Move(x, y)
	view.Press(x, y)
	d.showSettingsPage("misc")
	view.Frame()
	if view.Cursor() == ui.CursorGrabbing {
		t.Fatal("navigation left grabbing cursor")
	}
}

func TestSettingsPrimaryDestinationHoverKeepsGeometry(t *testing.T) {
	for _, page := range []string{"accounts", "misc"} {
		d := &desktop{}
		d.prefs.page = page
		d.prefs.doc.Accounts = []settingsAccount{{ID: "synthetic", Enabled: true}}
		view := ui.NewTester(func(c *ui.Context) {
			applyNight(c)
			c.Root().Background(nightBG)
			ui.Row(c).Gap(20).AlignItems(ui.Baseline).Children(func() {
				d.settingsDestination(c, "accounts", "Accounts")
				d.settingsDestination(c, "misc", "Misc")
			})
		}, 400, 70)
		view.Frame()
		a, _ := view.Find("Accounts")
		m, _ := view.Find("Misc")
		edgeX, edgeY := int(m.X)+1, int(m.Y+m.H/2)
		background := view.Image().RGBAAt(edgeX, edgeY)
		view.Move(m.X+m.W/2, m.Y+m.H/2)
		hovered := view.Image()
		if hovered.RGBAAt(edgeX, edgeY) != background {
			t.Fatalf("%s: hover painted over the button padding", page)
		}
		darkest, brightest := background.R, background.R
		for y := int(m.Y); y < int(m.Y+m.H); y++ {
			for x := int(m.X); x < int(m.X+m.W); x++ {
				red := hovered.RGBAAt(x, y).R
				darkest, brightest = min(darkest, red), max(brightest, red)
			}
		}
		if darkest >= background.R || brightest < 0xDC {
			t.Fatalf("%s: expected brighter text and a glyph shadow, got red range %d–%d", page, darkest, brightest)
		}
		aa, _ := view.Find("Accounts")
		mm, _ := view.Find("Misc")
		if a != aa || m != mm || (m.X+6)-(a.X+a.W-6) != 32 {
			t.Fatal("hover changed navigation layout")
		}
		// The 6-point visible edges are inside the same button hit box.
		target, want := m, "misc"
		if page == "misc" {
			target, want = a, "accounts"
		}
		for _, x := range []float32{target.X + 1, target.X + target.W - 1} {
			d.prefs.page = page
			view.Move(x, target.Y+target.H/2)
			view.Press(x, target.Y+target.H/2)
			view.Release(x, target.Y+target.H/2)
			if d.prefs.page != want {
				t.Fatalf("%s hit area edge x=%v did not activate %s", page, x, want)
			}
		}
	}
}

func TestSettingsScanRequestFeedbackResetsAfterSuccessAndFailure(t *testing.T) {
	binary := filepath.Join(t.TempDir(), "synthetic-discovery")
	t.Setenv("QUORGI_BIN", binary)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	updates := make(chan func(), 8)
	d := &desktop{settings: true, loaded: true, update: func(f func()) { updates <- f }}
	d.prefs = settingsState{ctx: ctx, page: "add", doc: settingsDocument{Revision: "fixture"}}
	view := ui.NewTester(d.view, 660, 560)
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	for _, fail := range []bool{false, true, false} {
		script := "#!/bin/sh\nprintf '%s' '{\"schema_version\":1,\"sources\":[]}'\n"
		if fail {
			script = "#!/bin/sh\nprintf '%s' 'synthetic scan failure' >&2\nexit 1\n"
		}
		if err := os.WriteFile(binary, []byte(script), 0700); err != nil {
			t.Fatal(err)
		}
		if err := view.Click("Scan again"); err != nil {
			t.Fatal(err)
		}
		if !d.prefs.scanning || d.prefs.scanErr != nil {
			t.Fatal("scan request did not enter active state")
		}
		view.Frame()
		if !view.HasText("Scanning…") || view.HasText("Scan complete") || view.HasText("Couldn’t scan local sources") {
			t.Fatal("a new scan did not replace the previous feedback")
		}
		d.worker.Wait()
		for len(updates) > 0 {
			(<-updates)()
		}
		if d.prefs.scanning || (d.prefs.scanErr != nil) != fail {
			t.Fatalf("scan completion state: active=%v error=%v", d.prefs.scanning, d.prefs.scanErr)
		}
		view.Frame()
		if fail {
			if !view.HasText("synthetic scan failure") || view.HasText("Scan complete") {
				t.Fatal("the failed scan did not display its error")
			}
		} else if !view.HasText("Scan complete · 0 local sources found") {
			t.Fatal("clicking Scan again with unchanged results left no visible confirmation")
		}
	}
}
