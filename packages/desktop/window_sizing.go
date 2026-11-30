package main

import (
	"math"

	"github.com/egoist/mygo"
)

// Expanded height follows the laid-out content. Keep the user's overview
// dimensions so returning to the table restores the space they chose.
func installWindowSizing(d *desktop, window *mygo.Window, width, height int) {
	overviewWidth, overviewHeight := width, height
	expanded, pending, needsFit := false, false, false
	var requested float32
	d.fitWindow = func() {
		w, h := window.ContentSize()
		selected := d.selectedIndex() >= 0
		if selected {
			if !expanded {
				overviewWidth, overviewHeight = w, h
				expanded = true
			}
			return
		}
		if expanded {
			expanded = false
			requested = 0
			if !window.IsMaximized() && !window.IsFullScreen() {
				window.SetContentSize(overviewWidth, overviewHeight)
			}
			return
		}
		nextW, nextH := d.preferredSize()
		if (width == nextW && height == nextH) || w != width || h != height || window.IsMaximized() || window.IsFullScreen() {
			return
		}
		width, height = nextW, nextH
		window.SetContentSize(width, height)
	}
	d.fitExpanded = func(height float32) {
		if height == requested && !needsFit {
			return
		}
		requested = height
		needsFit = false
		if pending || d.selectedIndex() < 0 || window.IsMaximized() || window.IsFullScreen() {
			return
		}
		bounds := window.ContentBounds()
		work := mygo.Screen.DisplayMatching(window.Bounds()).WorkArea
		next := expandedWindowBounds(bounds, work, height)
		if next == bounds {
			return
		}
		pending = true
		window.Update(func() {
			pending = false
			if d.selectedIndex() < 0 || window.IsMaximized() || window.IsFullScreen() {
				return
			}
			bounds := window.ContentBounds()
			work := mygo.Screen.DisplayMatching(window.Bounds()).WorkArea
			next := expandedWindowBounds(bounds, work, requested)
			if next != bounds {
				window.SetContentBounds(next)
			}
		})
	}
	window.OnResize(func() {
		if d.selectedIndex() >= 0 && requested > 0 {
			needsFit = true
			d.fitExpanded(requested)
		}
	})
	window.OnMove(func() {
		if d.selectedIndex() >= 0 && requested > 0 {
			needsFit = true
			d.fitExpanded(requested)
		}
	})
}

func expandedWindowBounds(bounds, work mygo.Rectangle, height float32) mygo.Rectangle {
	bounds.Height = max(318, int(math.Ceil(float64(height))))
	if work.Height > 0 {
		bounds.Height = min(bounds.Height, work.Height)
		bounds.Y = max(work.Y, min(bounds.Y, work.Y+work.Height-bounds.Height))
	}
	return bounds
}
