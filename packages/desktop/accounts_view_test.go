package main

import (
	"fmt"
	"math"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestOverviewHorizontalBarHidesWhilePointerStaysOnTheTable(t *testing.T) {
	ink := ui.Hex("#FF0080")
	view := ui.NewTester(func(c *ui.Context) {
		table := ui.ScrollHorizontal(c).Size(180, 80).ScrollbarStyle(ui.ScrollbarStyle{Thumb: ink, Hover: ink, Active: ink})
		overviewHorizontalScrollbar(c, table)
		table.Children(func() { ui.Box(c).Width(480).Height(60).Shrink(0) })
	}, 180, 80)
	visible := func() bool {
		pixels := view.Image()
		for y := 68; y < 80; y++ {
			for x := range 180 {
				p := pixels.RGBAAt(x, y)
				if p.R > 220 && p.G < 15 && p.B > 90 {
					return true
				}
			}
		}
		return false
	}
	view.Move(80, 40)
	if visible() {
		t.Fatal("idle horizontal bar covered the table")
	}
	view.Scroll(80, 40, 30, 0)
	view.Frame()
	if !visible() {
		t.Fatal("wheel scrolling did not reveal the horizontal indicator")
	}
	view.Advance(time.Second)
	if visible() {
		t.Fatal("indicator stayed visible after scrolling ended")
	}
	view.Move(80, 77)
	if !visible() {
		t.Fatal("pointer at the bottom edge could not reach the thumb")
	}
}

func TestAllAccountsShowsReadingsAndSelectsDetails(t *testing.T) {
	percent, monthly := 64.0, 81.5
	selected := ""
	observed := time.Now().Add(-2 * time.Minute)
	accounts := []accountSnapshot{
		{Account: "work", Provider: "codex", Plan: "Plus", Status: "rate_limited", ObservedAt: &observed,
			Windows: []usageWindow{{Name: "5-hour", RemainingPercent: &percent}, {Name: "Monthly", Remaining: &amount{Value: 260, Unit: "credits"}, RemainingPercent: &monthly}}},
		{Account: "wallet", Provider: "deepseek", Status: "ok", Unlimited: true, Balances: []amount{{Value: 2.5, Unit: "USD"}, {Value: 3.5, Unit: "CNY"}}},
	}
	view := ui.NewTester(func(c *ui.Context) {
		drawAccountsOverview(c, accounts, map[string]string{"work": "Studio"}, false, "Last checked at 14:32", func() {}, func() {}, func(id string) { selected = id }, nil)
	}, 1090, 620)
	for _, expected := range []string{"All accounts", "Studio", "Codex · Plus", "5-hour", "Monthly", "64%", "81.5%", "$2.50", "¥3.50 CNY", "Unlimited", "Rate limited", "Banked resets", "Last checked at 14:32"} {
		if !view.HasText(expected) {
			t.Errorf("missing overview text %q: %v", expected, view.Texts())
		}
	}
	if _, ok := view.Find("Monthly remaining quota"); !ok {
		t.Fatal("the monthly allowance is missing its progress bar")
	}
	if err := view.Click("Open Studio"); err != nil {
		t.Fatal(err)
	}
	if selected != "work" {
		t.Fatalf("selected account = %q", selected)
	}
}

func TestOverviewFitsWindowAndScrollsOnlyBelowReadableWidth(t *testing.T) {
	d := &desktop{loaded: true}
	for index := range 20 {
		d.accounts = append(d.accounts, accountSnapshot{Account: fmt.Sprintf("work-%d", index), Provider: "codex", Status: "ok"})
	}
	view := ui.NewTesterWith(d.view, 1090, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	for _, width := range []int{1090, 940, 660, 1090} {
		view.SetSize(width, 620)
		before, _ := view.Find("Account")
		row, found := view.Find("Open work-0")
		if !found {
			t.Fatalf("%dpx window is missing the first account", width)
		}
		view.Scroll(300, row.Y+row.H/2, 1000, 0)
		view.Frame()
		after, _ := view.Find("Account")
		if width >= 940 {
			if after.X != before.X {
				t.Errorf("%dpx window scrolled horizontally from %v to %v", width, before.X, after.X)
			}
		} else if after.W >= before.W {
			t.Errorf("%dpx window cannot pan the overflowing table", width)
		}
		last, found := view.Find("Last observed")
		if !found || last.W <= 0 || last.X+last.W > float32(width-32) {
			t.Errorf("%dpx window cannot show the last column: %+v", width, last)
		}
	}
}

func TestOverviewReadingsPreserveUnknownsAndUnits(t *testing.T) {
	percent := 80.0
	account := accountSnapshot{Windows: []usageWindow{
		{ID: "missing"},
		{Name: "Credits", Remaining: &amount{Value: 260, Unit: "credits"}, RemainingPercent: &percent},
		{Name: "Requests", Remaining: &amount{Value: 36, Unit: "requests"}},
	}}
	readings := overviewReadings(account, time.Now())
	if len(readings) != 3 || readings[0].name != "missing" || readings[0].value != "—" || readings[0].percent != nil {
		t.Fatalf("unknown reading changed: %#v", readings)
	}
	if readings[1].value != "80%" || readings[1].percent == nil || *readings[1].percent != percent {
		t.Fatalf("reported percentage lost: %#v", readings[1])
	}
	if readings[2].value != "36 requests" || readings[2].percent != nil {
		t.Fatalf("request count lost: %#v", readings[2])
	}
	if got := providerName("custom-provider"); got != "custom-provider" {
		t.Fatalf("unknown provider name changed: %q", got)
	}
}

func TestOverviewRefreshAction(t *testing.T) {
	refreshed := 0
	view := ui.NewTester(func(c *ui.Context) {
		drawAccountsOverview(c, nil, nil, false, "", func() { refreshed++ }, func() {}, func(string) {}, nil)
	}, 1090, 620)
	if err := view.Click("Refresh"); err != nil {
		t.Fatal(err)
	}
	if refreshed != 1 {
		t.Fatalf("refresh calls = %d", refreshed)
	}
}

func TestBankedResetSummaryPreservesExpiryAndUnknownDetails(t *testing.T) {
	now := time.Date(2026, 11, 30, 12, 0, 0, 0, time.Local)
	soon := now.Add(time.Hour)
	later := now.Add(8 * 24 * time.Hour)
	cards := &resetCards{Count: 4, Cards: []resetCard{{ExpiresAt: &soon}, {ExpiresAt: &later}, {ExpiresAt: &later}, {}}}
	lines := bankedResetSummary(cards, now)
	want := []string{"11-30 13:00", "12-08 (2)", "No expiry"}
	if len(lines) != len(want) {
		t.Fatalf("expiry lines = %v", lines)
	}
	for i, line := range lines {
		if line.label != want[i] {
			t.Errorf("expiry %d = %q, want %q", i, line.label, want[i])
		}
	}
	unknown := bankedResetSummary(&resetCards{Count: 2}, now)
	if len(unknown) != 2 || unknown[0].label != "2 resets" || unknown[1].label != "Details unavailable" {
		t.Fatalf("unknown detail = %v", unknown)
	}
}

func TestExpandedAccountPreviewsSelectAdjacentAccounts(t *testing.T) {
	accounts := []accountSnapshot{{Account: "first", Provider: "codex", Status: "ok"}, {Account: "middle", Provider: "zai", Status: "ok"}, {Account: "last", Provider: "pen", Status: "ok"}}
	selected := "middle"
	view := ui.NewTesterWith(func(c *ui.Context) {
		drawExpandedAccountList(c, accounts, nil, selected, func(id string) { selected = id })
	}, 1090, 570, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	if err := view.Click("Previous account: first"); err != nil {
		t.Fatal(err)
	}
	if selected != "first" {
		t.Fatalf("previous selection = %q", selected)
	}
	if err := view.Click("Next account: middle"); err != nil {
		t.Fatal(err)
	}
	if selected != "middle" {
		t.Fatalf("next selection = %q", selected)
	}
	for _, y := range []float32{25, 250, 540} {
		for _, dy := range []float32{-40, 40} {
			view.Scroll(500, y, 0, dy)
			view.Frame()
			if selected != "middle" {
				t.Fatalf("wheel changed the selected account to %q", selected)
			}
		}
	}
}

func TestBankedResetSummaryKeepsProviderCountAndChronologicalOrder(t *testing.T) {
	now := time.Date(2026, 12, 30, 12, 0, 0, 0, time.Local)
	december := now.Add(25 * time.Hour)
	january := now.Add(3 * 24 * time.Hour)
	lines := bankedResetSummary(&resetCards{Count: 3, Cards: []resetCard{{ExpiresAt: &january}, {ExpiresAt: &december}}}, now)
	want := []string{"12-31", "01-02", "1 expiry unknown"}
	if len(lines) != len(want) {
		t.Fatalf("partial expiry list = %v", lines)
	}
	for i, line := range lines {
		if line.label != want[i] {
			t.Errorf("expiry %d = %q, want %q", i, line.label, want[i])
		}
	}
}

func TestOverviewScrollKeepsHeadingsAndRestoresSelectionFocus(t *testing.T) {
	accounts := make([]accountSnapshot, 20)
	for index := range accounts {
		accounts[index] = accountSnapshot{Account: fmt.Sprintf("account-%d", index), Provider: "codex", Status: "ok"}
	}
	selected := ""
	var scrollY float32
	view := ui.NewTesterWith(func(c *ui.Context) {
		if selected == "" {
			drawAccountsOverview(c, accounts, nil, false, "", func() {}, func() {}, func(id string) { selected = id }, nil)
		} else {
			drawExpandedAccountList(c, accounts, nil, selected, func(id string) { selected = id })
		}
		scrollY = navigationState(c).overview.Y
	}, 1090, 420, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	heading, _ := view.Find("Account")
	view.Scroll(500, 250, 0, 300)
	view.Frame()
	after, _ := view.Find("Account")
	if heading.Y != after.Y || scrollY <= 0 {
		t.Fatalf("heading moved or rows did not scroll: before=%v after=%v scroll=%v", heading, after, scrollY)
	}
	previousScroll := scrollY
	if err := view.Click("Open account-9"); err != nil {
		t.Fatal(err)
	}
	if selected != "account-9" || !view.Focused("Back to all accounts") {
		t.Fatalf("detail focus/selection lost: %q", selected)
	}
	if err := view.Click("Back to all accounts"); err != nil {
		t.Fatal(err)
	}
	if selected != "" || scrollY != previousScroll || !view.Focused("Open account-9") {
		t.Fatalf("return did not restore row focus and scroll: selected=%q scroll=%v want=%v", selected, scrollY, previousScroll)
	}
}

func TestExpandedPreviewHoverChangesAppearance(t *testing.T) {
	accounts := []accountSnapshot{{Account: "first", Provider: "codex"}, {Account: "middle", Provider: "zai"}, {Account: "last", Provider: "pen"}}
	view := ui.NewTesterWith(func(c *ui.Context) {
		drawExpandedAccountList(c, accounts, nil, "middle", func(string) {})
	}, 1090, 570, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	for _, label := range []string{"Previous account: first", "Next account: last"} {
		row, found := view.Find(label)
		if !found {
			t.Fatalf("missing %q", label)
		}
		view.Move(-10, -10)
		before := view.Image().RGBAAt(int(row.X+10), int(row.Y+35))
		view.Move(row.X+10, row.Y+35)
		after := view.Image().RGBAAt(int(row.X+10), int(row.Y+35))
		if before == after {
			t.Fatalf("%q has no hover feedback", label)
		}
	}
}

func TestAccountNavigationWaitsForMotionToFinish(t *testing.T) {
	accounts := []accountSnapshot{{Account: "first", Provider: "codex", Status: "ok"}, {Account: "second", Provider: "pen", Status: "ok"}}
	selected := ""
	view := ui.NewTester(func(c *ui.Context) {
		if selected == "" {
			drawAccountsOverview(c, accounts, nil, false, "", func() {}, func() {}, func(id string) { selected = id }, nil)
		} else {
			drawExpandedAccountList(c, accounts, nil, selected, func(id string) { selected = id })
		}
	}, 1090, 620)
	if err := view.Click("Open first"); err != nil {
		t.Fatal(err)
	}
	if selected != "first" {
		t.Fatalf("initial selection = %q", selected)
	}
	if err := view.Click("Next account: second"); err != nil {
		t.Fatal(err)
	}
	if selected != "first" {
		t.Fatalf("navigation overlapped an unfinished transition: %q", selected)
	}
	view.Advance(accountNavigationDuration)
	if err := view.Click("Next account: second"); err != nil {
		t.Fatal(err)
	}
	if selected != "second" {
		t.Fatalf("settled navigation did not advance: %q", selected)
	}
}

func TestResetCountdownUsesRemainingShareOfRecurringWindow(t *testing.T) {
	now := time.Date(2026, 12, 1, 12, 0, 0, 0, time.UTC)
	span := uint64(5 * 60 * 60)
	for _, tt := range []struct {
		left time.Duration
		want ui.Color
	}{
		{2 * time.Hour, ui.Color{}}, // 40%
		{2*time.Hour - time.Second, nightAmber},
		{45 * time.Minute, nightAmber}, // 15%
		{45*time.Minute - time.Second, nightRed},
		{-time.Minute, nightRed},
	} {
		reset := now.Add(tt.left)
		w := usageWindow{Kind: "recurring", DurationSecs: &span, ResetsAt: &reset}
		if got := countdownTint(w, now); got != tt.want {
			t.Errorf("time left %v: got %v, want %v", tt.left, got, tt.want)
		}
	}
	zero := uint64(0)
	for _, w := range []usageWindow{
		{Kind: "allowance", ExpiresAt: &now, DurationSecs: &span},
		{Kind: "recurring", ResetsAt: &now},
		{Kind: "recurring", ResetsAt: &now, DurationSecs: &zero},
		{Kind: "recurring", DurationSecs: &span},
	} {
		if got := countdownTint(w, now); got.A != 0 {
			t.Errorf("unexpected warning for %+v", w)
		}
	}
}

func TestBankedResetWarnsOnlyForUpcomingExpiries(t *testing.T) {
	now := time.Date(2026, 12, 1, 12, 0, 0, 0, time.Local)
	past, soon, limit, later := now.Add(-24*time.Hour), now.Add(72*time.Hour-time.Minute), now.Add(72*time.Hour), now.Add(73*time.Hour)
	lines := bankedResetSummary(&resetCards{Count: 6, Cards: []resetCard{
		{ExpiresAt: &later}, {ExpiresAt: &past}, {ExpiresAt: &soon}, {ExpiresAt: &limit}, {},
	}}, now)
	// All three December 4 cards share a date. The soonest one gives it the warning.
	if len(lines) != 4 || lines[0].soon || !lines[1].soon || lines[1].count != 3 || lines[1].cardIndex != 2 || lines[2].soon || lines[3].soon {
		t.Fatalf("unexpected grouped expiry warnings: %+v", lines)
	}
	for _, tt := range []struct {
		expiry time.Time
		want   bool
	}{{limit, true}, {limit.Add(time.Second), false}} {
		line := bankedResetSummary(&resetCards{Count: 1, Cards: []resetCard{{ExpiresAt: &tt.expiry}}}, now)[0]
		if line.soon != tt.want {
			t.Errorf("expiry at %v: warning = %v", tt.expiry, line.soon)
		}
	}
}

func TestExpandedNeighborReadingsStayInsidePreview(t *testing.T) {
	percent := 64.0
	accounts := []accountSnapshot{{Account: "focus", Provider: "codex", Status: "ok"}, {Account: "neighbor", Provider: "antigravity", Status: "ok"}}
	for index := range 8 {
		accounts[1].Windows = append(accounts[1].Windows, usageWindow{ID: fmt.Sprintf("neighbor-%d", index), Name: fmt.Sprintf("Neighbor period %d", index), RemainingPercent: &percent})
	}
	view := ui.NewTesterWith(func(c *ui.Context) {
		applyNight(c)
		drawExpandedAccountList(c, accounts, nil, "focus", func(string) {})
	}, 1090, 570, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	preview, found := view.Find("Next account: neighbor")
	if !found {
		t.Fatal("missing next account preview")
	}
	if !view.HasText("Neighbor period 0") || !view.HasText("+7 more readings") || view.HasText("Neighbor period 1") {
		t.Fatalf("preview must show a complete leading reading and a clear remainder: %q", view.Texts())
	}
	before := view.Image()
	accounts[1].Windows = accounts[1].Windows[:1]
	view.Frame()
	after := view.Image()
	for y := 0; y < int(preview.Y); y++ {
		for x := 0; x < before.Bounds().Dx(); x++ {
			if before.RGBAAt(x, y) != after.RGBAAt(x, y) {
				t.Fatalf("neighbor content changes focused account pixels above preview at (%d, %d)", x, y)
			}
		}
	}
}

func TestExpandedPreviewFadeFacesAwayFromFocusedAccount(t *testing.T) {
	for _, previous := range []bool{false, true} {
		view := ui.NewTester(func(c *ui.Context) {
			applyNight(c)
			c.Root().Background(ui.RGB(255, 255, 255))
			drawAccountPreview(c, accountSnapshot{Account: "neighbor"}, nil, previous, func(string) {})
		}, 1090, 70)
		picture := view.Image()
		top, bottom := picture.RGBAAt(3, 5), picture.RGBAAt(3, 64)
		if previous && top.R >= bottom.R || !previous && top.R <= bottom.R {
			t.Fatalf("previous=%v: fade darkens the focused edge: top=%v bottom=%v", previous, top, bottom)
		}
	}
}

func TestOverviewHeadingsAndHoveredRowsShareTwelvePointInsets(t *testing.T) {
	for _, width := range []int{660, 760, 900, 1090} {
		view := ui.NewTesterWith(func(c *ui.Context) {
			applyNight(c)
			drawAccountsOverview(c, []accountSnapshot{{Account: "Studio", Provider: "codex", Status: "ok"}}, nil, false, "", func() {}, func() {}, func(string) {}, nil)
		}, width, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
		row, found := view.Find("Open Studio")
		if !found {
			t.Fatal("missing overview row")
		}
		label, _ := view.Find("Studio")
		heading, _ := view.Find("Account")
		if label.X-row.X != 12 || heading.X != label.X {
			t.Errorf("%dpx: row=%+v label=%+v heading=%+v", width, row, label, heading)
		}
		view.Move(row.X+2, row.Y+row.H/2)
		pixel := view.Image().RGBAAt(int(row.X+2), int(row.Y+row.H/2))
		if pixel.R != 0x24 || pixel.G != 0x28 || pixel.B != 0x3b {
			t.Errorf("%dpx: hover inset is not painted: %v", width, pixel)
		}
		if width < 900 {
			view.Scroll(float32(width-30), row.Y+row.H/2, 1000, 0)
			view.Frame()
		}
		row, _ = view.Find("Open Studio")
		last, _ := view.Find("Last observed")
		if math.Abs(float64(row.X+row.W-last.X-last.W-12)) > .01 {
			t.Errorf("%dpx: right inset=%v, want 12", width, row.X+row.W-last.X-last.W)
		}
	}
}

func TestExpandedNeighborPreviewSeparatesPercentagesFromLongResets(t *testing.T) {
	for _, width := range []int{660, 760, 900, 1090} {
		view := ui.NewTesterWith(func(c *ui.Context) {
			full, fraction := 100.0, 99.9
			reset := c.Now().Add((10000*24 + 23) * time.Hour)
			d := &desktop{loaded: true, selected: "focus", nextCheck: c.Now().Add(time.Hour), accounts: []accountSnapshot{
				{Account: "focus", Provider: "codex", Status: "ok"},
				{Account: "neighbor", Provider: "codex", Status: "ok", Windows: []usageWindow{{Name: "5-hour", RemainingPercent: &full, ResetsAt: &reset}, {Name: "Monthly", RemainingPercent: &fraction, ResetsAt: &reset}}},
			}}
			d.view(c)
		}, width, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
		view.Advance(2 * accountNavigationDuration)
		reset, found := view.Find("10000d 23h")
		if !found || reset.W <= 0 {
			t.Fatal("missing neighboring reset")
		}
		for _, value := range []string{"100%", "99.9%"} {
			percent, found := view.Find(value)
			if !found || percent.W < 35 {
				t.Fatalf("%dpx: compact percentage is clipped: %+v", width, percent)
			}
			if gap := reset.X - percent.X - percent.W; gap < 11.9 {
				t.Errorf("%dpx %s: neighbor percentage/reset gap=%v", width, value, gap)
			}
			if reset.X+reset.W > float32(width) {
				t.Errorf("%dpx: neighbor reset leaves viewport", width)
			}
		}
	}
}

func TestExpandedAntigravityIdentityHasARealReadingGutter(t *testing.T) {
	reference := ui.NewTester(func(c *ui.Context) {
		applyNight(c)
		ui.Row(c).Children(func() { ui.Text(c, "Antigravity").FontSize(30).FontWeight(600).LetterSpacing(-1.3) })
	}, 400, 100)
	natural, _ := reference.Find("Antigravity")
	for _, width := range []int{660, 760, 900, 1090} {
		for _, name := range []string{"Antigravity", "Antigravity Studio"} {
			view := ui.NewTesterWith(func(c *ui.Context) {
				full, fraction := 100.0, 99.9
				reset := c.Now().Add((10000*24 + 23) * time.Hour)
				account := accountSnapshot{
					Account: name, Provider: "antigravity", Status: "ok",
					Windows: []usageWindow{
						{Name: "5-hour", RemainingPercent: &full, ResetsAt: &reset},
						{Name: "Monthly", RemainingPercent: &fraction, ResetsAt: &reset},
					},
				}
				d := desktop{loaded: true, selected: name, nextCheck: c.Now().Add(time.Hour), accounts: []accountSnapshot{account}}
				d.view(c)
			}, width, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
			view.Advance(2 * accountNavigationDuration)
			title, found := view.Find(name)
			if !found {
				t.Fatal("missing account title")
			}
			window, _ := view.Find("Window")
			row, _ := view.Find("5-hour")
			if gap := window.X - title.X - title.W; gap < 23.9 {
				t.Errorf("%dpx %s: identity/Window gap=%v", width, name, gap)
			}
			if window.X != row.X {
				t.Errorf("%dpx: Window heading and reading are misaligned", width)
			}
			if name == "Antigravity" && (title.W < natural.W || math.Abs(float64(title.H-natural.H)) > .1) {
				t.Errorf("%dpx: Antigravity no longer fits naturally at 30pt: %+v", width, title)
			}
			reset, _ := view.Find("10000d 23h")
			for _, value := range []string{"100%", "99.9%"} {
				percent, _ := view.Find(value)
				if reset.X-percent.X-percent.W < 11.9 || reset.X+reset.W > float32(width) {
					t.Errorf("%dpx %s: identity spacing displaced percentage/reset", width, value)
				}
			}
		}
	}
}
