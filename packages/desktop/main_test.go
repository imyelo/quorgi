package main

import (
	"context"
	"testing"

	"github.com/egoist/mygo/ui"
)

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
	if !view.HasText("Refreshing…") || !view.HasText("$12.50") {
		t.Fatalf("refresh hid the saved reading: %q", view.Texts())
	}
	view.Key(ui.Cmd, ui.KeyR)
	d.worker.Wait()
	if len(updates) != 1 {
		t.Fatalf("expected one refresh result after clicking and pressing the shortcut, got %d", len(updates))
	}
	(<-updates)()
	view.Frame()
	for _, expected := range []string{"Couldn’t update the ledger", "$12.50", "Refresh"} {
		if !view.HasText(expected) {
			t.Errorf("missing %q after refresh failure: %q", expected, view.Texts())
		}
	}
}
