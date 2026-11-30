package main

import (
	"testing"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

func TestExpandedHeightFollowsActualReadingsAndResetCards(t *testing.T) {
	account := accountSnapshot{Account: "studio", Provider: "codex"}
	var height float32
	view := ui.NewTesterWith(func(c *ui.Context) {
		drawExpandedAccountList(c, []accountSnapshot{account}, nil, account.Account, func(string) {}, func(value float32) { height = value })
	}, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	view.Image()
	initial := height
	for range 5 {
		account.Windows = append(account.Windows, usageWindow{Name: "Usage"})
	}
	view.Frame()
	view.Image()
	withReadings := height
	if withReadings < initial+300 {
		t.Fatalf("extra readings did not expand content: %v -> %v", initial, withReadings)
	}
	account.ResetCards = &resetCards{Count: 3, Cards: []resetCard{{}, {}, {}}}
	view.Frame()
	view.Image()
	if height <= withReadings+50 {
		t.Fatalf("reset cards did not expand content: %v -> %v", withReadings, height)
	}
	account.Windows, account.ResetCards = nil, nil
	view.Frame()
	view.Image()
	if height != initial {
		t.Fatalf("content did not shrink to its natural size: got %v want %v", height, initial)
	}
}

func TestExpandedHeightStaysWithinCurrentDisplay(t *testing.T) {
	bounds := mygo.Rectangle{X: 1600, Y: 500, Width: 1090, Height: 620}
	work := mygo.Rectangle{X: 1440, Y: -400, Width: 1920, Height: 1000}
	got := expandedWindowBounds(bounds, work, 1400)
	if got.X != bounds.X || got.Width != bounds.Width || got.Height != 1000 || got.Y != -400 {
		t.Fatalf("window escaped current display: %+v", got)
	}
	got = expandedWindowBounds(bounds, work, 425.2)
	if got.Height != 426 || got.Y != 174 {
		t.Fatalf("window was clipped below display: %+v", got)
	}
}
