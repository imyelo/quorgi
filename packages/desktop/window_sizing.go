package main

import (
	"math"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

const (
	mainMinWidth = 660
	mainMaxWidth = 1090
)

// windowWidthFraction ranges from zero at the minimum window width to one at the default width.
func windowWidthFraction(width float32) float32 {
	return min(1, max(0, (width-mainMinWidth)/(mainMaxWidth-mainMinWidth)))
}

type settingsWindowSize struct {
	route         string
	width, height int
}

type settingsMeasurements struct {
	route   string
	heights [2]int
}

func (s *settingsState) windowLayout() settingsWindowSize {
	size := settingsWindowSize{route: s.page, width: mainMaxWidth, height: 318}
	switch s.page {
	case "form":
		size.route += "/" + s.form.account.Provider + "/" + s.form.original.ID
	case "misc":
		size.route += "/" + s.misc.section
	}
	if s.misc.limitsOpen {
		size.height = 500
	}
	if s.pending != nil || s.removeID != "" {
		size.height = max(size.height, 340)
	}
	return size
}

// Measure the natural height of the rows inside the clipped viewport. Add has
// two simultaneous viewports and needs enough height for the taller column.
func (d *desktop) settingsScroll(c *ui.Context, key string, gap, rightGutter float32, contents func()) {
	_, windowH := c.Size()
	var chrome float32
	layout := d.prefs.windowLayout()
	scroll := ui.Scroll(c.Key(key)).Grow(1).FillWidth().MinHeight(0)
	if key == "configured-accounts" {
		d.prefs.accountDrag.viewport = scroll.Bounds()
	}
	if key == "account-form-scroll" {
		scroll.Disabled(d.prefs.saving).DimDisabled(false)
	}
	scroll.Draw(func(_ *ui.Painter, bounds ui.Rect) { chrome = windowH - bounds.H }).Children(func() {
		ui.Column(c).FillWidth().Shrink(0).Gap(gap).Padding(0, rightGutter, 0, 0).Draw(func(_ *ui.Painter, bounds ui.Rect) {
			if d.fitSettings == nil || d.prefs.page == "" {
				return
			}
			m := &d.prefs.measured
			if m.route != layout.route {
				*m = settingsMeasurements{route: layout.route}
			}
			column := 0
			if key == "provider-list" {
				column = 1
			}
			m.heights[column] = int(math.Ceil(float64(bounds.H + chrome)))
			want := layout
			want.height = max(want.height, m.heights[0], m.heights[1])
			d.fitSettings(want)
		}).Children(contents)
	})
}

func (d *desktop) windowRoute() string {
	switch {
	case d.settings:
		return d.prefs.windowLayout().route
	case d.selected != "":
		return "detail/" + d.selected
	case d.loaded && len(d.accounts) == 0:
		return "empty"
	default:
		return "overview"
	}
}

// Apply measurements after painting. Several views can measure in one frame
// (including both Add Account columns), so only the latest request is applied.
func installWindowSizing(d *desktop, window *mygo.Window, width, height int) {
	overviewWidth := mainMaxWidth
	var queued, applied settingsWindowSize
	var workArea mygo.Rectangle
	var pending bool
	apply := func() {
		if pending || queued.route == "" {
			return
		}
		pending = true
		window.Update(func() {
			pending = false
			if queued.route != d.windowRoute() || window.IsFullScreen() {
				return
			}
			work := mygo.Screen.DisplayMatching(window.Bounds()).WorkArea
			if queued == applied && work == workArea {
				return
			}
			changingRoute := applied.route != queued.route
			// Cocoa also marks a window at its content-derived maximum as zoomed.
			// It can still grow when a new account or credential is discovered.
			bounds := window.ContentBounds()
			if changingRoute && applied.route == "overview" {
				overviewWidth = bounds.Width
			}
			size := queued
			switch {
			case !changingRoute:
				size.width = bounds.Width
			case size.route == "overview":
				size.width = overviewWidth
			case d.selected != "" && !d.settings:
				size.width = bounds.Width
			}
			next := settingsWindowBounds(bounds, work, size)
			applied, workArea = queued, work
			window.SetMaximumSize(mainMaxWidth, next.Height)
			if next != bounds {
				window.SetContentBounds(next)
			}
		})
	}
	request := func(size settingsWindowSize) {
		if size.route != d.windowRoute() {
			return
		}
		queued = size
		if queued != applied {
			apply()
		}
	}
	d.fitSettings = request
	d.fitOverview = func(natural float32) {
		request(settingsWindowSize{route: "overview", width: mainMaxWidth, height: int(math.Ceil(float64(natural)))})
	}
	d.fitExpanded = func(natural float32) {
		request(settingsWindowSize{route: "detail/" + d.selected, width: mainMaxWidth, height: int(math.Ceil(float64(natural)))})
	}
	d.fitWindow = func() {
		if d.windowRoute() == "empty" {
			w, h := d.preferredSize()
			request(settingsWindowSize{route: "empty", width: w, height: h})
		}
	}
	// A window dragged to a taller or shorter display can use that display's
	// work area even if its contents have not changed.
	window.OnMove(func() {
		if work := mygo.Screen.DisplayMatching(window.Bounds()).WorkArea; work != workArea {
			apply()
		}
	})
	if d.windowRoute() == "overview" {
		queued = settingsWindowSize{route: "overview", width: width, height: height}
		apply()
	} else {
		d.fitWindow()
	}
}

func expandedWindowBounds(bounds, work mygo.Rectangle, height float32) mygo.Rectangle {
	bounds.Height = max(318, int(math.Ceil(float64(height))))
	if work.Height > 0 {
		// Leave a small gap to the menu bar and Dock on both tall and short displays.
		margin := min(12, max(0, (work.Height-318)/2))
		bounds.Height = min(bounds.Height, work.Height-2*margin)
		bounds.Y = max(work.Y+margin, min(bounds.Y, work.Y+work.Height-margin-bounds.Height))
	}
	return bounds
}

func settingsWindowBounds(bounds, work mygo.Rectangle, size settingsWindowSize) mygo.Rectangle {
	bounds.Width = min(mainMaxWidth, max(mainMinWidth, size.width))
	if work.Width > 0 {
		bounds.Width = min(bounds.Width, work.Width)
		bounds.X = max(work.X, min(bounds.X, work.X+work.Width-bounds.Width))
	}
	return expandedWindowBounds(bounds, work, float32(size.height))
}
