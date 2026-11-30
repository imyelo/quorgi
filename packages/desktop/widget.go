package main

import (
	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

var widgetResizeIcon = lineIcon(`<path d="m7 21 14-14M13 21l8-8M19 21l2-2"/>`)

const (
	widgetMinWidth  = 246
	widgetMinHeight = 160
	widgetMaxWidth  = 1200
	widgetMaxHeight = 1000
)

func (m *menuBar) pinnedView(c *ui.Context) { m.draw(c, true) }

func widgetHasOnlyPercentages(account accountSnapshot) bool {
	if len(account.Windows) == 0 || len(visibleBalances(account.Balances)) > 0 {
		return false
	}
	for _, window := range account.Windows {
		if _, known := remainingPercent(window); !known {
			return false
		}
	}
	return true
}

// Keep the visible grip draggable from inside the widget.
func (m *menuBar) resizeHandle(c *ui.Context) {
	ui.Row(c).FillWidth().Height(14).Shrink(0).Padding(0, 4, 3, 0).Justify(ui.End).AlignItems(ui.End).Children(func() {
		handle := ui.Box(c.Key("widget-resize")).Size(24, 11).Justify(ui.End).AlignItems(ui.End).Cursor(ui.CursorResizeNWSE).Label("Resize widget")
		color := nightMuted.Alpha(0.5)
		if handle.Hovered() {
			color = nightBlue
		}
		handle.Children(func() { ui.Icon(c, widgetResizeIcon).Size(11, 11).TextColor(color) })
		m.resizeDrag(handle, 1, 1)
	})
}

func manualWidgetSize(width, height int) mygo.Size {
	return mygo.Size{Width: max(widgetMinWidth, min(width, widgetMaxWidth)), Height: max(widgetMinHeight, min(height, widgetMaxHeight))}
}

func (m *menuBar) resizeTo(width, height int) {
	window := m.window
	if m.pinned {
		window = m.pinnedWindow
	}
	if m.position == nil && m.resizeOrigin == nil && window != nil && window.IsVisible() {
		x, y := window.Position()
		m.resizeOrigin = &mygo.Point{X: x, Y: y}
	}
	m.manualSize = manualWidgetSize(width, height)
	m.setSize(m.manualSize.Width, m.manualSize.Height)
	m.scheduleSave()
}

func widgetAccountHeight(account accountSnapshot) int {
	lines := max(1, len(account.Windows)+len(visibleBalances(account.Balances)))
	return max(44, lines*16+(lines-1)*6+6)
}

func widgetContentHeight(d *desktop) int {
	height := 38 + 4 + 14
	for _, account := range d.accounts {
		height += widgetAccountHeight(account)
	}
	height += max(0, len(d.accounts)-1)
	if d.problem != nil {
		height += 44
	}
	return max(widgetMinHeight, height)
}

// Narrow overlays leave header controls and account rows available while every
// edge offers the same resize interaction as a native resizable window.
func (m *menuBar) resizeEdges(c *ui.Context) {
	width, height := c.Size()
	const edge, corner = float32(5), float32(12)
	regions := []struct {
		name                 string
		x, y, width, height  float32
		horizontal, vertical int
		cursor               ui.Cursor
	}{
		{"left", 0, corner, edge, height - 2*corner, -1, 0, ui.CursorResizeEW},
		{"right", width - edge, corner, edge, height - 2*corner, 1, 0, ui.CursorResizeEW},
		{"top", corner, 0, width - 2*corner, edge, 0, -1, ui.CursorResizeNS},
		{"bottom", corner, height - edge, width - 2*corner, edge, 0, 1, ui.CursorResizeNS},
		{"top-left", 0, 0, corner, corner, -1, -1, ui.CursorResizeNWSE},
		{"top-right", width - corner, 0, corner, corner, 1, -1, ui.CursorResizeNESW},
		{"bottom-left", 0, height - corner, corner, corner, -1, 1, ui.CursorResizeNESW},
		{"bottom-right", width - corner, height - corner, corner, corner, 1, 1, ui.CursorResizeNWSE},
	}
	for _, region := range regions {
		handle := ui.Box(c.Key("widget-edge-"+region.name)).ZIndex(10).Absolute().Left(region.x).Top(region.y).
			Size(region.width, region.height).Cursor(region.cursor).Label("Resize widget " + region.name)
		m.resizeDrag(handle, region.horizontal, region.vertical)
	}
}

type widgetResizeGesture struct {
	active             bool
	pointerX, pointerY float32
	bounds             mygo.Rectangle
}

func (m *menuBar) resizeDrag(handle ui.Element, horizontal, vertical int) {
	_, _, held := handle.Dragged()
	gesture := ui.Local(handle, "resize-gesture", func() widgetResizeGesture { return widgetResizeGesture{} })
	if !held {
		gesture.active = false
		return
	}
	x, y, _ := handle.PointerPosition()
	bounds := handle.Bounds()
	x, y = x+bounds.X, y+bounds.Y
	window := m.window
	if m.pinned {
		window = m.pinnedWindow
	}
	frame := mygo.Rectangle{Width: m.width, Height: m.height}
	if window != nil {
		frame = window.Bounds()
	}
	x, y = x+float32(frame.X), y+float32(frame.Y)
	if !gesture.active {
		*gesture = widgetResizeGesture{active: true, pointerX: x, pointerY: y, bounds: frame}
		return
	}
	dx, dy := x-gesture.pointerX, y-gesture.pointerY
	origin := gesture.bounds
	target := manualWidgetSize(origin.Width+int(dx)*horizontal, origin.Height+int(dy)*vertical)
	current := mygo.Size{Width: m.width, Height: m.height}
	if m.resizePending || target == current || target == m.manualSize {
		return
	}
	apply := func() {
		m.resizeTo(target.Width, target.Height)
		if horizontal < 0 || vertical < 0 {
			x, y := origin.X, origin.Y
			if horizontal < 0 {
				x += origin.Width - m.width
			}
			if vertical < 0 {
				y += origin.Height - m.height
			}
			m.position = &mygo.Point{X: x, Y: y}
			if window != nil {
				m.placePosition(window, m.position)
			}
			m.scheduleSave()
		}
	}
	if window == nil {
		apply()
		return
	}
	// Native setters can redraw synchronously. Apply after the input frame.
	m.resizePending = true
	window.Update(func() {
		apply()
		m.resizePending = false
	})
}
