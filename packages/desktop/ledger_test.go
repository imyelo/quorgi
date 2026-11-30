package main

import (
	"math"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestLedgerKeepsFailureNumbersAndUnknownsDistinct(t *testing.T) {
	remaining := 0.0
	view := func(c *ui.Context) {
		drawAccounts(c, []accountSnapshot{{
			Account: "work", Provider: "codex", Status: "rate_limited", Stale: true,
			Error: &snapshotError{Message: "Try again later"},
			Windows: []usageWindow{
				{Name: "5-hour", RemainingPercent: &remaining},
				{Name: "Weekly"},
			},
		}}, map[string]string{"work": "Work account"})
	}
	tt := ui.NewTester(view, 680, 600)
	for _, text := range []string{"Work account", "Rate limited · stale", "Try again later", "0%", "—", "Never observed"} {
		if !tt.HasText(text) {
			t.Errorf("missing %q in %q", text, tt.Texts())
		}
	}
}

func TestWindowValuesDoNotInventMeasurements(t *testing.T) {
	usedPercent := 43.25
	cases := []struct {
		name      string
		window    usageWindow
		remaining string
		percent   string
	}{
		{"unknown", usageWindow{}, "—", "—"},
		{"empty", usageWindow{Remaining: &amount{Value: 0, Unit: "credits"}}, "0 credits", "—"},
		{"used percent", usageWindow{UsedPercent: &usedPercent}, "—", "56.8%"},
		{"matching units", usageWindow{Limit: &amount{Value: 100, Unit: "tokens"}, Used: &amount{Value: 120, Unit: "tokens"}}, "0 tokens", "—"},
		{"different units", usageWindow{Limit: &amount{Value: 100, Unit: "tokens"}, Used: &amount{Value: 10, Unit: "requests"}}, "Used 10 requests\nLimit 100 tokens", "—"},
	}
	for _, test := range cases {
		t.Run(test.name, func(t *testing.T) {
			if got := windowRemaining(test.window); got != test.remaining {
				t.Errorf("remaining %q, want %q", got, test.remaining)
			}
			if got := windowPercent(test.window); got != test.percent {
				t.Errorf("percent %q, want %q", got, test.percent)
			}
		})
	}
}

func TestAllowanceUsesExpiryAndBalancesKeepAnEmptyWallet(t *testing.T) {
	now := time.Date(2026, 11, 30, 12, 0, 0, 0, time.UTC)
	past := now.Add(-time.Hour)
	future := now.Add(3 * time.Hour)
	window := usageWindow{Kind: "allowance", ExpiresAt: &past, ResetsAt: &future}
	if got := windowCountdown(window, now); got != "Expired" {
		t.Errorf("expired allowance %q", got)
	}
	if got := visibleBalances([]amount{{Value: 0, Unit: "USD"}, {Value: math.NaN(), Unit: "CNY"}}); len(got) != 1 || got[0].Value != 0 {
		t.Errorf("empty wallet disappeared: %+v", got)
	}
	if got := visibleBalances([]amount{{Value: 0, Unit: "USD"}, {Value: 12, Unit: "CNY"}}); len(got) != 1 || got[0].Unit != "CNY" {
		t.Errorf("zero wallet obscures spendable balance: %+v", got)
	}
}
