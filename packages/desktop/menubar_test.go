package main

import (
	"bytes"
	"errors"
	"image/png"
	"os"
	"path/filepath"
	"strconv"
	"testing"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

func widgetTestDesktop() *desktop {
	zero, full := float64(0), float64(100)
	return &desktop{loaded: true, ledger: ledger{
		labels: map[string]string{"work": "Studio"},
		accounts: []accountSnapshot{{Account: "work", Provider: "codex", Plan: "Plus", Status: "ok",
			Windows: []usageWindow{{ID: "primary", Name: "5-hour", RemainingPercent: &zero}, {ID: "weekly", Name: "weekly", RemainingPercent: &full}},
		}},
	}}
}

func TestWidgetAccountOpensMatchingDesktop(t *testing.T) {
	d := widgetTestDesktop()
	opened := false
	m := &menuBar{desktop: d, openDesktop: func() { opened = true }}
	view := ui.NewTester(m.view, 360, 100)
	if err := view.Click("Show Studio"); err != nil {
		t.Fatal(err)
	}
	if !opened || d.selected != "work" {
		t.Fatalf("opened=%v, selected=%q", opened, d.selected)
	}
	for _, text := range []string{"5-hour", "weekly", "0%", "100%"} {
		if !view.HasText(text) {
			t.Errorf("missing %q: %q", text, view.Texts())
		}
	}
}

func TestWidgetKeyboardActivation(t *testing.T) {
	d := widgetTestDesktop()
	opened := false
	m := &menuBar{desktop: d, openDesktop: func() { opened = true }}
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); m.accounts(c) }, 360, 100)
	view.Key(0, ui.KeyTab)
	if !view.Focused("Show Studio") {
		t.Fatal("Tab did not focus the account row")
	}
	view.Key(0, ui.KeyEnter)
	if !opened || d.selected != "work" {
		t.Fatalf("Enter failed: opened=%v, selected=%q", opened, d.selected)
	}
}

func TestWidgetPinUnpinAndOpen(t *testing.T) {
	d := widgetTestDesktop()
	opened := false
	m := &menuBar{desktop: d, openDesktop: func() { opened = true }}
	view := ui.NewTester(m.view, 360, 100)
	if err := view.Click("Pin widget"); err != nil {
		t.Fatal(err)
	}
	if !m.pinned {
		t.Fatal("pin did not activate persistent mode")
	}
	pinned := ui.NewTester(m.pinnedView, 400, 340)
	if !pinned.HasText("Studio") || !pinned.HasText("0%") {
		t.Fatalf("missing pinned reading: %q", pinned.Texts())
	}
	if !pinned.HasText("Codex · Plus") {
		t.Fatal("pinned widget lost provider metadata")
	}
	if err := pinned.Click("Open main window"); err != nil {
		t.Fatal(err)
	}
	if !opened || !m.pinned {
		t.Fatal("opening desktop did not preserve pinned mode")
	}
	if err := pinned.Click("Unpin widget"); err != nil {
		t.Fatal(err)
	}
	if m.pinned {
		t.Fatal("unpin did not restore the normal widget")
	}
}

func TestWidgetBackgroundStaysConsistentWhenPinned(t *testing.T) {
	m := &menuBar{desktop: widgetTestDesktop()}
	for _, material := range []bool{false, true} {
		popup := ui.NewTester(m.view, 400, 340)
		pinned := ui.NewTester(m.pinnedView, 400, 340)
		popup.SetVibrancy(material)
		pinned.SetVibrancy(material)
		pinned.SetWindowActive(false)
		popupImage, pinnedImage := popup.Image(), pinned.Image()
		background := popupImage.RGBAAt(200, 320)
		if got := pinnedImage.RGBAAt(200, 320); got != background {
			t.Fatalf("material=%v: popup background %v, pinned background %v", material, background, got)
		}
		if got := popupImage.RGBAAt(200, 0); got != background {
			t.Fatalf("material=%v: visible outer border %v, background %v", material, got, background)
		}
		if material && (background.A == 0 || background.A == 255) {
			t.Fatalf("material background must tint the native blur translucently: %v", background)
		}
		if !material && background.A != 255 {
			t.Fatalf("fallback background must remain readable without native blur: %v", background)
		}
	}
}

func TestWidgetDimensionsAndEmptyGuide(t *testing.T) {
	d := widgetTestDesktop()
	for index := 0; index < 2; index++ {
		d.accounts = append(d.accounts, d.accounts[0])
	}
	for index := 0; index < 3; index++ {
		d.accounts = append(d.accounts, accountSnapshot{Account: "wallet", Provider: "deepseek", Status: "ok", Balances: []amount{{Value: 0, Unit: "CNY"}}})
	}
	m := &menuBar{desktop: d}
	m.resize()
	if m.width != 400 || m.height != 325 {
		t.Fatalf("normal size=%d×%d", m.width, m.height)
	}
	d.accounts = nil
	m.resize()
	if m.width != 288 || m.height != 232 {
		t.Fatalf("empty size=%d×%d", m.width, m.height)
	}
	view := ui.NewTester(m.view, 288, 232)
	if err := view.Click("Account setup guide"); err != nil {
		t.Fatal(err)
	}
	urls := view.OpenedURLs()
	if len(urls) != 1 || urls[0] != setupGuideURL {
		t.Fatalf("unexpected guide URLs: %q", urls)
	}
}

func TestWidgetPreservesAmountsAndWarnings(t *testing.T) {
	d := &desktop{loaded: true, ledger: ledger{accounts: []accountSnapshot{
		{Account: "wallet", Provider: "deepseek", Status: "rate_limited", Balances: []amount{{Value: 0, Unit: "CNY"}}},
		{Account: "tools", Provider: "pen", Status: "ok", Windows: []usageWindow{{ID: "month", Name: "Monthly", Remaining: &amount{Value: 260, Unit: "credits"}}}},
	}}}
	m := &menuBar{desktop: d}
	for name, view := range map[string]*ui.Tester{"normal": ui.NewTester(m.view, 360, 124), "pinned": ui.NewTester(m.pinnedView, 246, 160)} {
		for _, text := range []string{"¥0.00 CNY", "260 credits"} {
			if !view.HasText(text) {
				t.Errorf("%s missing %q: %q", name, text, view.Texts())
			}
		}
	}
}

func TestStatusIconIsTransparentTemplate(t *testing.T) {
	icon, err := png.Decode(bytes.NewReader(statusIconPNG))
	if err != nil {
		t.Fatal(err)
	}
	transparent, ink := false, false
	for y := icon.Bounds().Min.Y; y < icon.Bounds().Max.Y; y++ {
		for x := icon.Bounds().Min.X; x < icon.Bounds().Max.X; x++ {
			_, _, _, a := icon.At(x, y).RGBA()
			if a == 0 {
				transparent = true
			} else if a > 0 {
				ink = true
			}
		}
	}
	if !transparent || !ink {
		t.Fatal("status icon needs transparent space and visible ink")
	}
}

func TestPinnedWidgetLoadingAndFailureDoNotClaimNoAccounts(t *testing.T) {
	d := &desktop{}
	m := &menuBar{desktop: d}
	view := ui.NewTester(m.pinnedView, 246, 160)
	if !view.HasText("Reading saved usage…") || view.HasText("No enabled accounts") {
		t.Fatalf("unexpected loading state: %q", view.Texts())
	}
	d.problem = errors.New("synthetic read failure")
	view.Frame()
	if !view.HasText("synthetic read failure") || view.HasText("No enabled accounts") {
		t.Fatalf("unexpected failed state: %q", view.Texts())
	}
}

func TestWidgetResponsiveColumns(t *testing.T) {
	for _, width := range []int{400, 360, 359, 308, 280, 279, 246} {
		t.Run(strconv.Itoa(width), func(t *testing.T) {
			m := &menuBar{desktop: widgetTestDesktop()}
			view := ui.NewTester(m.view, width, 340)
			if view.HasText("5-hour") != (width >= 360) {
				t.Fatalf("window names at width%d: %q", width, view.Texts())
			}
			if !view.HasText("0%") || !view.HasText("100%") || !view.HasText("Codex · Plus") {
				t.Fatalf("lost reading at%d: %q", width, view.Texts())
			}
			image := view.Image()
			longest := 0
			for y := 0; y < image.Bounds().Dy(); y++ {
				run := 0
				for x := 0; x < image.Bounds().Dx(); x++ {
					pixel := image.RGBAAt(x, y)
					if pixel.R == nightBlue.R && pixel.G == nightBlue.G && pixel.B == nightBlue.B && pixel.A == 255 {
						run++
						longest = max(longest, run)
					} else {
						run = 0
					}
				}
			}
			if (longest >= 30) != (width >= 280) {
				t.Fatalf("meter visibility at%d, longest run%d", width, longest)
			}
		})
	}
}

func TestWidgetPointerResizingRetainsChosenSize(t *testing.T) {
	m := &menuBar{desktop: widgetTestDesktop(), width: 400, height: 340}
	view := ui.NewTester(m.view, 400, 340)
	for _, width := range []int{308, 246, 400} {
		handle, found := view.Find("Resize widget")
		if !found {
			t.Fatal("missing resize area")
		}
		x, y := handle.X+handle.W/2, handle.Y+handle.H/2
		delta := float32(width - m.width)
		view.Press(x, y)
		view.Move(x+delta, y)
		view.Release(x+delta, y)
		if m.width != width || m.manualSize.Width == 0 {
			t.Fatalf("pointer width=%d manualSize=%v want%d", m.width, m.manualSize, width)
		}
		view.SetSize(m.width, m.height)
	}
	m.desktop.accounts = nil
	m.invalidate()
	if m.width != 400 || m.height != 340 {
		t.Fatal("update reset chosen size")
	}
	m.togglePin()
	m.togglePin()
	if m.width != 400 || m.height != 340 {
		t.Fatal("pin reset chosen size")
	}
}

func TestWidgetBrandOpensMainWindowAndHighlightsOnHover(t *testing.T) {
	opened := false
	m := &menuBar{desktop: widgetTestDesktop(), openDesktop: func() { opened = true }}
	view := ui.NewTester(m.view, 400, 340)
	brand, found := view.Find("Open Quorgi")
	if !found {
		t.Fatal("missing clickable widget brand")
	}
	before := view.Image().RGBAAt(int(brand.X+2), int(brand.Y+brand.H/2))
	view.Move(brand.X+brand.W/2, brand.Y+brand.H/2)
	after := view.Image().RGBAAt(int(brand.X+2), int(brand.Y+brand.H/2))
	if after == before {
		t.Fatal("widget brand has no hover feedback")
	}
	if err := view.Click("Open Quorgi"); err != nil {
		t.Fatal(err)
	}
	if !opened {
		t.Fatal("widget brand did not open main window")
	}
}

func TestWidgetRestoresManualSizeAndPositionAcrossLaunches(t *testing.T) {
	path := filepath.Join(t.TempDir(), "desktop-widget.json")
	m := &menuBar{desktop: widgetTestDesktop(), preferencesPath: path, position: &mygo.Point{X: -400, Y: 82}}
	m.resizeTo(318, 260)
	// A smaller display can limit the actual window without changing the user's choice.
	m.setSize(280, 200)
	m.savePreferences()
	loaded := &menuBar{desktop: widgetTestDesktop(), preferencesPath: path}
	loaded.loadPreferences()
	loaded.desktop.accounts = append(loaded.desktop.accounts, loaded.desktop.accounts[0])
	loaded.resize()
	if loaded.manualSize.Width == 0 || loaded.width != 318 || loaded.height != 260 || loaded.position == nil || *loaded.position != *m.position {
		t.Fatalf("manual preferences lost: %+v", loaded)
	}
	if err := os.WriteFile(path, []byte(`{"width":-1,"height":0}`), 0600); err != nil {
		t.Fatal(err)
	}
	invalid := &menuBar{desktop: widgetTestDesktop(), preferencesPath: path}
	invalid.loadPreferences()
	invalid.resize()
	if invalid.manualSize.Width > 0 || invalid.width != 400 || invalid.height != widgetContentHeight(invalid.desktop) {
		t.Fatal("invalid saved size overrode content-based defaults")
	}
}

func TestNativeWidgetResizeSurvivesRefreshAndReopen(t *testing.T) {
	m := &menuBar{desktop: widgetTestDesktop(), preferencesPath: filepath.Join(t.TempDir(), "widget.json")}
	m.resize()
	m.rememberResizedWidget(465, 207)
	if m.width != 465 || m.height != 207 {
		t.Fatalf("native drag left the widget model at %dx%d", m.width, m.height)
	}
	m.desktop.accounts = nil
	m.invalidate()
	m.savePreferences()

	restored := &menuBar{desktop: m.desktop, preferencesPath: m.preferencesPath}
	restored.loadPreferences()
	restored.resize()
	if restored.width != 465 || restored.height != 207 || restored.position != nil {
		t.Fatalf("size-only drag restored size %dx%d, position %v", restored.width, restored.height, restored.position)
	}
}

func TestWidgetDefaultHeightFitsAllReadingRows(t *testing.T) {
	m := &menuBar{desktop: widgetTestDesktop()}
	for index := range 8 {
		account := m.desktop.accounts[0]
		account.Account = "account-" + strconv.Itoa(index)
		for reading := range index {
			account.Windows = append(account.Windows, usageWindow{ID: "extra-" + strconv.Itoa(reading), Remaining: &amount{Value: float64(1000 + index*10 + reading), Unit: "credits"}})
		}
		m.desktop.accounts = append(m.desktop.accounts, account)
	}
	m.resize()
	view := ui.NewTester(m.view, m.width, m.height)
	last := m.desktop.accounts[len(m.desktop.accounts)-1]
	row, found := view.Find("Show " + last.Account)
	if !found || row.H <= 0 || row.Y+row.H > float32(m.height-14) {
		t.Fatalf("default widget height clips last account: size=%d row=%+v", m.height, row)
	}
	for _, window := range last.Windows {
		expected := windowRemaining(window)
		if _, amount := remainingAmount(window); !amount {
			expected = windowPercent(window)
		}
		if !view.HasText(expected) {
			t.Fatalf("default widget height clips reading %q", expected)
		}
	}
}

func TestWidgetRestoredPositionStaysInConnectedWorkArea(t *testing.T) {
	work := mygo.Rectangle{X: -1440, Y: 30, Width: 1440, Height: 870}
	bounds := widgetBoundsInWorkArea(mygo.Rectangle{X: -2000, Y: 950, Width: 400, Height: 340}, work)
	if bounds.X != -1440 || bounds.Y != 560 {
		t.Fatalf("widget remains inaccessible: %+v", bounds)
	}
}

func TestWidgetPercentagesStayOnOneLineWithAmounts(t *testing.T) {
	for _, width := range []int{246, 279, 280, 308, 359, 360, 400} {
		for _, percent := range []float64{100, 99.9, 16.7, 0.1} {
			account := accountSnapshot{Account: "usage", Provider: "pen", Windows: []usageWindow{{ID: "monthly", Name: "Monthly", Remaining: &amount{Value: 260, Unit: "credits"}, RemainingPercent: &percent}}}
			m := &menuBar{desktop: &desktop{loaded: true, ledger: ledger{accounts: []accountSnapshot{account}}}}
			label := windowPercent(account.Windows[0])
			var naturalWidth float32
			view := ui.NewTester(func(c *ui.Context) {
				m.view(c)
				naturalWidth, _ = c.MeasureText(0, ui.Span{Text: label, Size: 13, Weight: 600})
			}, width, 160)
			bounds, found := view.Find(label)
			if !found || bounds.H > 17 || bounds.W < naturalWidth || bounds.X+bounds.W > float32(width-12) {
				t.Fatalf("width=%d percent=%v bounds=%+v found=%v", width, percent, bounds, found)
			}
			if view.HasText("260 credits") {
				t.Fatal("amount replaced a known percentage")
			}
		}
	}
}

func TestWidgetEdgesResizeEveryDirection(t *testing.T) {
	for _, region := range []struct {
		name          string
		dx, dy        float32
		width, height int
	}{
		{"left", -20, 0, 420, 340}, {"right", 20, 0, 420, 340},
		{"top", 0, -20, 400, 360}, {"bottom", 0, 20, 400, 360},
		{"top-left", -20, -20, 420, 360}, {"top-right", 20, -20, 420, 360},
		{"bottom-left", -20, 20, 420, 360}, {"bottom-right", 20, 20, 420, 360},
	} {
		m := &menuBar{desktop: widgetTestDesktop(), width: 400, height: 340}
		view := ui.NewTester(m.view, 400, 340)
		bounds, found := view.Find("Resize widget " + region.name)
		if !found {
			t.Fatal("missing resize region", region.name)
		}
		x, y := bounds.X+bounds.W/2, bounds.Y+bounds.H/2
		view.Press(x, y)
		view.Move(x+region.dx, y+region.dy)
		view.Release(x+region.dx, y+region.dy)
		if m.width != region.width || m.height != region.height {
			t.Fatalf("%s got %dx%d", region.name, m.width, m.height)
		}
	}
}
