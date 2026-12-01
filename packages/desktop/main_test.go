package main

import (
	"context"
	"errors"
	"testing"

	"github.com/egoist/mygo/ui"
)

func TestInitialLoadFailureCanOpenSettingsBesideRetry(t *testing.T) {
	d := &desktop{problem: errors.New("invalid configuration")}
	view := ui.NewTester(d.view, 660, 318)
	retry, hasRetry := view.AccessByRole(ui.RoleButton, "Refresh")
	settings, hasSettings := view.AccessByRole(ui.RoleButton, "Open settings")
	if !hasRetry || !hasSettings || settings.Bounds.Y != retry.Bounds.Y || settings.Bounds.X <= retry.Bounds.X {
		t.Fatalf("missing settings action beside retry: refresh=%+v settings=%+v", retry.Bounds, settings.Bounds)
	}
	if err := view.Click("Open settings"); err != nil || !d.settings {
		t.Fatalf("could not open settings after a load failure: %v", err)
	}
}

func TestRefreshFailureKeepsTheLastLedger(t *testing.T) {
	fakeCLI(t, "", "2")
	updates := make(chan func(), 2)
	d := desktop{
		ctx:    context.Background(),
		update: func(fn func()) { updates <- fn },
		loaded: true,
		ledger: ledger{accounts: []accountSnapshot{{
			Account: "Work", Provider: "deepseek", Status: "ok",
			Balances: []amount{{Value: 12.50, Unit: "USD"}},
		}}},
	}
	view := ui.NewTester(d.view, 720, 420)
	if err := view.Click("Refresh"); err != nil {
		t.Fatal(err)
	}
	if !view.HasText("Checking…") || !view.HasText("$12.50") {
		t.Fatalf("refresh hid the saved reading: %q", view.Texts())
	}
	view.Key(ui.Cmd, ui.KeyR)
	d.worker.Wait()
	if len(updates) != 1 {
		t.Fatalf("expected one refresh result after clicking and pressing the shortcut, got %d", len(updates))
	}
	(<-updates)()
	view.Frame()
	for _, expected := range []string{"Couldn’t update the ledger", "$12.50", "Update failed"} {
		if !view.HasText(expected) {
			t.Errorf("missing %q after refresh failure: %q", expected, view.Texts())
		}
	}
}

func TestDesktopTitleAlignsWithTheNativeTitleBar(t *testing.T) {
	d := &desktop{}
	main := ui.NewTester(d.view, 1090, 620)
	for _, height := range []float32{38, 46, 52} {
		main.SetTitleBar(ui.TitleBar{Height: height, Left: 75})
		title, ok := main.Find("Quorgi")
		center := title.Y + title.H/2
		if !ok || center < height/2-1 || center > height/2+1 {
			t.Errorf("title height %v: text center %v, bounds %+v", height, center, title)
		}
	}
}

func TestMainWindowUsesTheWidgetBackdrop(t *testing.T) {
	d := widgetTestDesktop()
	m := &menuBar{desktop: d}
	for _, reduce := range []bool{false, true} {
		options := ui.TesterOptions{Preferences: ui.Preferences{ReduceTransparency: reduce}}
		main := ui.NewTesterWith(d.view, 1090, 620, options)
		widget := ui.NewTesterWith(m.view, 400, 340, options)
		main.SetVibrancy(true)
		widget.SetVibrancy(true)
		widgetPixel := widget.Image().RGBAAt(200, 320)
		for _, width := range []int{1090, 800, 660, 1090} {
			main.SetSize(width, 620)
			mainPixel := main.Image().RGBAAt(10, 300)
			if mainPixel != widgetPixel || (mainPixel.A == 255) != reduce || mainPixel.A < 225 {
				t.Errorf("width=%d reduceTransparency=%v: main=%v widget=%v", width, reduce, mainPixel, widgetPixel)
			}
		}
	}
}
