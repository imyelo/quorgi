package main

import (
	"fmt"
	"math"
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
	if got.X != bounds.X || got.Width != bounds.Width || got.Height != 976 || got.Y != work.Y+12 {
		t.Fatalf("window escaped current display: %+v", got)
	}
	got = expandedWindowBounds(bounds, work, 425.2)
	if got.Height != 426 || got.Y != 162 {
		t.Fatalf("window was clipped below display: %+v", got)
	}
}

func TestSettingsWindowFitsThePageAndItsActualRows(t *testing.T) {
	d := &desktop{settings: true, loaded: true}
	d.prefs.doc.Revision = "fixture"
	d.prefs.page = "accounts"
	var want settingsWindowSize
	d.fitSettings = func(size settingsWindowSize) { want = size }
	view := ui.NewTester(d.view, 820, 620)
	measure := func() settingsWindowSize {
		view.Frame()
		view.Image()
		return want
	}
	account := settingsAccount{ID: "studio", Provider: "codex", Enabled: true}
	d.prefs.doc.Accounts = []settingsAccount{account}
	few := measure()
	if few.width != mainMaxWidth || few.height != 318 {
		t.Fatalf("one account leaves unnecessary space: %+v", few)
	}
	for i := range 25 {
		account.ID = fmt.Sprintf("studio-%d", i)
		d.prefs.doc.Accounts = append(d.prefs.doc.Accounts, account)
	}
	if many := measure(); many.height < 1100 {
		t.Fatalf("long list lost its natural height on a tall display: %+v", many)
	}
	d.prefs.page = "add"
	add := measure()
	if add.width != few.width || add.height <= few.height {
		t.Fatalf("add must fit both columns: %+v", add)
	}
	// Discovery can return more rows than the provider catalog.
	d.prefs.sources = []settingsSource{{Provider: "codex"}}
	for i := range 14 {
		id := fmt.Sprintf("account-%02d", i)
		d.prefs.sources[0].Candidates = append(d.prefs.sources[0].Candidates, settingsCandidate{
			Provider: "codex", SuggestedID: id, Source: id,
			Credential: settingsCredential{Kind: "file", Name: id + ".json"},
		})
	}
	if long := measure(); long.width != add.width || long.height < 14*55+100 || long.height <= add.height {
		t.Fatalf("window did not fit the longer discovery column: %+v vs %+v", long, add)
	}
	d.prefs.sources = nil
	if again := measure(); again != add {
		t.Fatalf("window did not return to the catalog height: %+v vs %+v", again, add)
	}
	d.startAccountForm(account, true)
	form := measure()
	if form.route == add.route || form.width != add.width || form.height <= few.height {
		t.Fatalf("form did not request its own size: %+v", form)
	}
	d.prefs.page = "misc"
	d.startSettingsMisc()
	currency := measure()
	d.prefs.misc.section = "refresh"
	frequency := measure()
	if currency.width != add.width || frequency.width != add.width || currency.height == frequency.height {
		t.Fatalf("misc sections should share a width and fit their individual heights: %+v vs %+v", currency, frequency)
	}
}

func TestOverviewFitsAllRowsWithinWorkArea(t *testing.T) {
	d := &desktop{loaded: true}
	d.accounts = []accountSnapshot{{Account: "first", Provider: "codex"}}
	var height float32
	d.fitOverview = func(h float32) { height = h }
	view := ui.NewTesterWith(d.view, mainMaxWidth, 620, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	measure := func() float32 {
		view.Frame()
		view.Image()
		return height
	}
	one := measure()
	for i := range 14 {
		d.accounts = append(d.accounts, accountSnapshot{Account: fmt.Sprintf("studio-%d", i), Provider: "codex"})
	}
	all := measure()
	if all < one+14*53 || all <= 760 {
		t.Fatalf("overview should measure each row and its chrome: %.0f -> %.0f", one, all)
	}
	tall := mygo.Rectangle{Width: 1600, Height: 1400}
	bounds := settingsWindowBounds(mygo.Rectangle{}, tall, settingsWindowSize{width: mainMaxWidth, height: int(all)})
	if float32(bounds.Height) != all || bounds.Y < 12 {
		t.Fatalf("rows should fit on the taller display: %+v, natural height %.0f", bounds, all)
	}
	// The last row must fit, including the padding below the scroll viewport.
	full := ui.NewTesterWith(d.view, mainMaxWidth, bounds.Height, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
	full.Image()
	last, ok := full.Find("Open studio-13")
	if !ok || float32(bounds.Height)-(last.Y+last.H) < 28 {
		t.Fatalf("missing bottom margin after the last row: %+v in %+v", last, bounds)
	}
	short := settingsWindowBounds(bounds, mygo.Rectangle{Width: 1280, Height: 720}, settingsWindowSize{width: mainMaxWidth, height: int(all)})
	if short.Height != 696 {
		t.Fatalf("short display did not leave room on both edges: %+v", short)
	}
	d.accounts = d.accounts[:1]
	if got := measure(); got != one {
		t.Fatalf("overview did not shrink when rows were removed: %.0f vs %.0f", got, one)
	}
}

func TestSettingsContentSharesOverviewInsets(t *testing.T) {
	for _, width := range []int{660, 875, 1090} {
		t.Run(fmt.Sprintf("%dpx", width), func(t *testing.T) {
			account := settingsAccount{ID: "studio", Label: "Studio", Provider: "codex", Enabled: true}
			d := &desktop{loaded: true, accounts: []accountSnapshot{{Account: "studio", Provider: "codex"}}}
			view := ui.NewTesterWith(d.view, width, 760, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
			button := func(name string) ui.Rect {
				t.Helper()
				node, found := view.AccessByRole(ui.RoleButton, name)
				if !found {
					t.Fatalf("missing button %q", name)
				}
				return node.Bounds
			}
			title, _ := view.Find("All accounts")
			refresh := button("Refresh")
			settings := button("Open settings")
			if refresh.Y != settings.Y || settings.X != refresh.X+refresh.W+10 {
				t.Fatalf("Overview actions: refresh=%+v settings=%+v", refresh, settings)
			}
			if title.X != 56 || settings.X+settings.W != float32(width)-56 {
				t.Fatalf("Overview edges: title=%+v settings=%+v", title, settings)
			}
			d.settings = true
			d.prefs = settingsState{doc: settingsDocument{Revision: "fixture", Accounts: []settingsAccount{account}}}
			inset := float32(24) + 32*float32(width-660)/430
			for _, route := range []struct {
				page, back, right string
				gutter            float32
			}{
				{"accounts", "Back to Overview", "Add account…", 0},
				{"add", "Back to accounts", "Set up Magpie", 12},
				{"connect", "Back to add account", "Add account", 0},
			} {
				d.prefs.page = route.page
				if route.page == "connect" {
					d.startAccountForm(settingsAccount{Provider: "minimax"}, false)
				}
				view.Frame()
				left, right := button(route.back), button(route.right)
				if math.Abs(float64(left.X-inset)) > .1 || math.Abs(float64(right.X+right.W+route.gutter-float32(width)+inset)) > .1 {
					t.Errorf("%s edges: left=%+v right=%+v, want inset %v", route.page, left, right, inset)
				}
				if width == 1090 && (left.X != title.X || right.X+right.W+route.gutter != settings.X+settings.W) {
					t.Errorf("%s does not align with default Overview", route.page)
				}
				for _, node := range view.AccessAll() {
					if (node.Role == ui.RoleTextField || node.Role == ui.RoleButton) && node.Bounds.W > 0 && node.Bounds.H > 0 && (node.Bounds.X < inset-.1 || node.Bounds.X+node.Bounds.W > float32(width)-inset+.1) {
						t.Errorf("%s %q overflows shared content edges: %+v", route.page, node.Name, node.Bounds)
					}
				}
			}
		})
	}
}
