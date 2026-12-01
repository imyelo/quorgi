package main

import (
	"math"
	"strings"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestLedgerKeepsFailureNumbersAndUnknownsDistinct(t *testing.T) {
	remaining := 0.0
	view := func(c *ui.Context) {
		drawExpandedAccount(c, accountSnapshot{
			Account: "work", Provider: "codex", Status: "rate_limited", Stale: true,
			Error: &snapshotError{Message: "Try again later"},
			Windows: []usageWindow{
				{Name: "5-hour", RemainingPercent: &remaining},
				{Name: "Weekly"},
			},
		})
	}
	tt := ui.NewTester(view, 680, 600)
	for _, text := range []string{"Try again later", "—"} {
		if !tt.HasText(text) {
			t.Errorf("missing %q in %q", text, tt.Texts())
		}
	}
	if _, ok := tt.Find("0%"); !ok {
		t.Fatal("a reported zero percent must remain visible")
	}
}

func TestQuotaColorsFollowThresholds(t *testing.T) {
	for _, test := range []struct {
		percent float64
		color   ui.Color
	}{
		{14, nightRed},
		{15, nightAmber},
		{39, nightAmber},
		{40, nightBlue},
		{64, nightBlue},
		{84, nightBlue},
	} {
		if got := quotaColor(test.percent); got != test.color {
			t.Errorf("quotaColor(%v) = %+v, want %+v", test.percent, got, test.color)
		}
		compact := test.color
		if test.percent >= 40 {
			compact = ui.Hex("#A7BFFF")
		}
		if got := compactQuotaColor(test.percent); got != compact {
			t.Errorf("compactQuotaColor(%v) = %+v, want %+v", test.percent, got, compact)
		}
	}
}

func TestExpandedAccountShowsAllReadingsAndCardDetails(t *testing.T) {
	zero, weekly, monthly := 0.0, 84.0, 81.5
	expiry := time.Date(2026, 12, 8, 12, 0, 0, 0, time.Local)
	account := accountSnapshot{
		Windows: []usageWindow{
			{Name: "5-hour", Kind: "recurring", RemainingPercent: &zero},
			{Name: "Weekly", Kind: "recurring", RemainingPercent: &weekly},
			{Name: "Monthly", Kind: "allowance", Remaining: &amount{Value: 260, Unit: "credits"}, RemainingPercent: &monthly},
		},
		Balances: []amount{{Value: 12.5, Unit: "USD"}}, Unlimited: true,
		ResetCards: &resetCards{Count: 2, Cards: []resetCard{{Status: "available", ExpiresAt: &expiry}, {Status: "available"}}},
	}
	view := ui.NewTester(func(c *ui.Context) { drawExpandedAccount(c, account) }, 1090, 700)
	for _, text := range []string{"Window", "Remaining", "Resets in", "5-hour", "Weekly", "0%", "84%", "Monthly", "260 credits", "81.5%", "$12.50", "Unlimited", "Reset cards", "Available", "2026-08-12 12:00", "No expiry"} {
		if !view.HasText(text) {
			t.Errorf("missing expanded reading %q: %q", text, view.Texts())
		}
	}
}

func TestExpandedAccountPreservesUnknownMeasurementsAndUsefulErrors(t *testing.T) {
	account := accountSnapshot{
		Status: "held", Error: &snapshotError{Message: "Public IP is outside the configured list"},
		Windows: []usageWindow{{Name: "Weekly"}}, ResetCards: &resetCards{Count: 2},
	}
	view := ui.NewTester(func(c *ui.Context) { drawExpandedAccount(c, account) }, 773, 400)
	for _, text := range []string{"Weekly", "—", "Public IP is outside the configured list", "2 cards"} {
		if !view.HasText(text) {
			t.Errorf("missing expanded state %q: %q", text, view.Texts())
		}
	}
	if view.HasText("0%") {
		t.Fatal("an unmeasured quota was displayed as zero")
	}
}

func TestExpandedResetCardsDistinguishUnknownExpiryFromNoExpiry(t *testing.T) {
	expiry := time.Date(2026, 12, 8, 0, 35, 0, 0, time.Local).UTC()
	account := accountSnapshot{ResetCards: &resetCards{Count: 3, Cards: []resetCard{
		{Status: "available", ExpiresAt: &expiry},
		{Status: "available"},
	}}}
	view := ui.NewTester(func(c *ui.Context) { drawExpandedAccount(c, account) }, 773, 400)
	for _, text := range []string{"3 cards · 1 expiry unknown", "2026-08-12 00:35", "No expiry"} {
		if !view.HasText(text) {
			t.Errorf("missing reset-card detail %q: %q", text, view.Texts())
		}
	}
}

func TestExpandedResetCardWarningsFollowLocalExpiries(t *testing.T) {
	var nearLabel, farLabel string
	view := ui.NewTester(func(c *ui.Context) {
		near := c.Now().Add(72 * time.Hour).UTC()
		far := near.Add(time.Minute)
		nearLabel, farLabel = formatResetCardExpiry(near), formatResetCardExpiry(far)
		drawExpandedAccount(c, accountSnapshot{ResetCards: &resetCards{Count: 2, Cards: []resetCard{
			{Status: "available", ExpiresAt: &near}, {Status: "available", ExpiresAt: &far},
		}}})
	}, 773, 400)
	image := view.Image()
	for label, wantAmber := range map[string]bool{nearLabel: true, farLabel: false} {
		bounds, found := view.Find(label)
		if !found || bounds.H <= 0 {
			t.Fatalf("missing local expiry %q", label)
		}
		amber := false
		for y := int(bounds.Y); y < int(bounds.Y+bounds.H); y++ {
			for x := int(bounds.X); x < int(bounds.X+bounds.W); x++ {
				pixel := image.RGBAAt(x, y)
				if int(pixel.R)-int(pixel.B) > 60 {
					amber = true
				}
			}
		}
		if amber != wantAmber {
			t.Errorf("%s amber = %v, want %v", label, amber, wantAmber)
		}
	}
}

func TestDetailLeadsWithPercentageAndPreservesTypedAmounts(t *testing.T) {
	percent := 80.0
	for _, value := range []amount{{Value: 260, Unit: "credits"}, {Value: 12.5, Unit: "USD"}, {Value: 1200, Unit: "tokens"}} {
		t.Run(value.Unit, func(t *testing.T) {
			view := ui.NewTester(func(c *ui.Context) {
				drawExpandedAccount(c, accountSnapshot{
					Account: "tools", Provider: "pen", Status: "ok",
					Windows: []usageWindow{{Name: "Monthly", Remaining: &value, RemainingPercent: &percent}},
				})
			}, 680, 400)
			amountBounds, found := view.Find(formatAmount(value))
			percentBounds, percentFound := view.Find("80%")
			if !found || !percentFound || amountBounds.H >= percentBounds.H {
				t.Fatalf("percentage must lead the typed amount: amount %+v (%v), percent %+v (%v)", amountBounds, found, percentBounds, percentFound)
			}
			if _, found := view.Find("Remaining quota"); !found {
				t.Fatal("missing progress indicator for the reported percentage")
			}
		})
	}
}

func TestDetailSuppressesStatusOnlyDiagnostics(t *testing.T) {
	for _, message := range []string{"Rate limited", "  rate LIMITED  "} {
		account := accountSnapshot{Account: "gateway", Provider: "zai", Status: "rate_limited", Stale: true, Error: &snapshotError{Message: message}}
		view := ui.NewTester(func(c *ui.Context) { drawExpandedAccount(c, account) }, 680, 400)
		if _, found := view.Find(strings.TrimSpace(message)); found {
			t.Fatal("the status-only diagnostic is repeated below the heading")
		}
	}
	account := accountSnapshot{Status: "rate_limited", Error: &snapshotError{Message: "Rate limited. Retry in 5 minutes."}}
	if got := accountDiagnostic(account); got != account.Error.Message {
		t.Fatalf("useful diagnostic was removed: %q", got)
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

func TestExpandedSingleWindowKeepsItsNameAndColumnAlignment(t *testing.T) {
	percent := 55.0
	view := ui.NewTester(func(c *ui.Context) {
		reset := c.Now().Add(3*time.Hour + 5*time.Minute)
		drawExpandedAccount(c, accountSnapshot{Account: "gateway", Windows: []usageWindow{{
			Name: "5-hour", Kind: "recurring", RemainingPercent: &percent, ResetsAt: &reset,
		}}})
	}, 773, 378)
	view.Advance(accountNavigationDuration)
	for _, text := range []string{"Window", "Remaining", "Resets in", "5-hour", "55%", "3h 5m"} {
		if !view.HasText(text) {
			t.Errorf("missing single-window detail %q: %q", text, view.Texts())
		}
	}
	remaining, _ := view.Find("Remaining")
	percentage, _ := view.Find("55%")
	resetHeading, _ := view.Find("Resets in")
	reset, _ := view.Find("3h 5m")
	if difference := percentage.X - remaining.X; math.Abs(float64(difference-262)) > 1 {
		t.Errorf("percentage offset = %v, want 244px scale plus 18px gap", difference)
	}
	if reset.X != resetHeading.X {
		t.Errorf("reset column moved from %v to %v", resetHeading.X, reset.X)
	}
	if view.HasText("Reset cards") || view.HasText("Window 2") {
		t.Fatal("single-window detail gained unrelated rows")
	}
}

func TestExpandedOverflowScrollsReadingsWithoutMovingIdentity(t *testing.T) {
	percent := 55.0
	account := accountSnapshot{Account: "gateway", Windows: []usageWindow{
		{Name: "5-hour", RemainingPercent: &percent}, {Name: "weekly", RemainingPercent: &percent},
	}, ResetCards: &resetCards{Count: 11}}
	for day := 8; day <= 28; day += 2 {
		expiry := time.Date(2026, 12, day, 12, 0, 0, 0, time.Local)
		account.ResetCards.Cards = append(account.ResetCards.Cards, resetCard{Status: "available", ExpiresAt: &expiry})
	}
	view := ui.NewTester(func(c *ui.Context) {
		ui.Row(c).Fill().Padding(25, 24).AlignItems(ui.Start).Children(func() {
			ui.Column(c).Width(205).Shrink(0).FillHeight().Children(func() { ui.Text(c, "Fixed identity") })
			drawExpandedAccount(c, account)
		})
	}, 1026, 428)
	view.Advance(accountNavigationDuration)
	identityBefore, _ := view.Find("Fixed identity")
	if last, found := view.Find("2026-28-12 12:00"); !found || last.H != 0 {
		t.Fatalf("the overflowing last card should start outside the readings viewport: %+v (%v)", last, found)
	}
	view.Scroll(600, 330, 0, 700)
	identityAfter, _ := view.Find("Fixed identity")
	last, found := view.Find("2026-28-12 12:00")
	if !found || last.H <= 0 || last.Y < 25 || last.Y+last.H > 403 {
		t.Fatalf("last reset card is unreachable inside the readings viewport: %+v (%v)", last, found)
	}
	if identityBefore != identityAfter {
		t.Fatalf("scrolling readings moved the identity from %+v to %+v", identityBefore, identityAfter)
	}
}

func TestExpandedNarrowWindowShowsResetColumnWithoutPanning(t *testing.T) {
	percent := 55.0
	view := ui.NewTester(func(c *ui.Context) {
		reset := c.Now().Add(3*time.Hour + 5*time.Minute)
		accounts := []accountSnapshot{
			{Account: "before", Provider: "codex"},
			{Account: "focus", Provider: "zai", Windows: []usageWindow{{Name: "5-hour", RemainingPercent: &percent, ResetsAt: &reset}}},
			{Account: "after", Provider: "pen"},
		}
		drawExpandedAccountList(c, accounts, nil, "focus", func(string) {})
	}, 660, 570)
	view.Advance(accountNavigationDuration)
	reset, found := view.Find("3h 5m")
	if !found || reset.H <= 0 || reset.X < 0 || reset.X+reset.W > 660 {
		t.Fatalf("narrow window does not show the reset column without horizontal pan: %+v (%v)", reset, found)
	}
}

func TestExpandedPercentAndLongResetKeepAColumnGutter(t *testing.T) {
	reference := ui.NewTester(func(c *ui.Context) {
		ui.Row(c).FontFeatures("tnum").Children(func() {
			for _, value := range []string{"100%", "99.9%"} {
				ui.Text(c, value).Shrink(0).FontSize(32).FontWeight(600).LetterSpacing(-1.3)
			}
		})
	}, 400, 100)
	for _, width := range []int{660, 760, 900, 1090} {
		for _, mode := range []string{"main", "list", "readings"} {
			view := ui.NewTesterWith(func(c *ui.Context) {
				full, fractional := 100.0, 99.9
				reset := c.Now().Add((10000*24 + 23) * time.Hour)
				account := accountSnapshot{Account: "work", Provider: "codex", Status: "ok", Windows: []usageWindow{
					{Name: "Full", RemainingPercent: &full, ResetsAt: &reset},
					{Name: "Allowance", Kind: "allowance", RemainingPercent: &fractional, ExpiresAt: &reset},
				}}
				if mode == "readings" {
					drawExpandedAccount(c, account)
				} else if mode == "main" {
					d := &desktop{loaded: true, selected: "work", nextCheck: c.Now().Add(time.Hour), accounts: []accountSnapshot{account}}
					d.view(c)
				} else {
					drawExpandedAccountList(c, []accountSnapshot{account}, nil, "work", func(string) {})
				}
			}, width, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
			view.Advance(2 * accountNavigationDuration)
			scale, found := view.Find("Remaining quota")
			if !found || scale.W <= 0 {
				t.Fatalf("%dpx mode=%s: missing quota scale", width, mode)
			}
			ink := 0
			pixels := view.Image()
			for y := int(scale.Y); y < int(scale.Y+scale.H); y++ {
				for x := int(scale.X); x < int(scale.X+scale.W); x++ {
					pixel := pixels.RGBAAt(x, y)
					if pixel.R == 0x7a && pixel.G == 0xa2 && pixel.B == 0xf7 {
						ink++
					}
				}
			}
			if ink < 50 {
				t.Errorf("%dpx mode=%s: quota scale vanished, only %d ink pixels", width, mode, ink)
			}
			// The default viewport must show both values and resets without panning.
			resetHeading, _ := view.Find("Resets in")
			for _, pair := range []struct{ percent, deadline string }{{"100%", "10000d 23h"}, {"99.9%", "Expires in 10000d 23h"}} {
				percent, found := view.Find(pair.percent)
				if !found || percent.W <= 0 {
					t.Fatalf("%dpx: missing %s", width, pair.percent)
				}
				reset, found := view.Find(pair.deadline)
				if !found || reset.W <= 0 {
					t.Fatalf("%dpx: missing long reset", width)
				}
				fullValue, _ := reference.Find(pair.percent)
				if math.Abs(float64(percent.W-fullValue.W)) > .1 {
					t.Errorf("%dpx mode=%s: percentage clipped: got %v want %v", width, mode, percent.W, fullValue.W)
				}
				expectedResetWidth := 140 + 114*windowWidthFraction(float32(width))
				if math.Abs(float64(reset.W-expectedResetWidth)) > .1 {
					t.Errorf("%dpx mode=%s: reset column clipped: got %v want %v", width, mode, reset.W, expectedResetWidth)
				}
				if percent.X < 0 || percent.X+percent.W > float32(width) || reset.X+reset.W > float32(width) {
					t.Errorf("%dpx mode=%s: reading is outside viewport: percent=%+v reset=%+v", width, mode, percent, reset)
				}
				if gap := reset.X - percent.X - percent.W; gap < 11.9 {
					t.Errorf("%dpx mode=%s: %s/reset gutter=%v, want >=12", width, mode, pair.percent, gap)
				}
				if reset.X != resetHeading.X {
					t.Errorf("%dpx: reset data/header misaligned", width)
				}
			}
		}
	}
}
