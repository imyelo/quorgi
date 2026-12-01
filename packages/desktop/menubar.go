package main

import (
	_ "embed"
	"runtime"
	"time"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

//go:embed resources/status.png
var statusIconPNG []byte

//go:embed resources/corgi-head.svg
var corgiHeadSVG []byte

const widgetRadius = 15

var (
	corgiHeadIcon     = ui.MustParseSVG(corgiHeadSVG)
	uprightPinIcon    = lineIcon(`<path d="M9 3h6M10 3v6l-3 4v2h10v-2l-3-4V3M12 15v6"/>`)
	pinIcon           = lineIcon(`<path d="m16 3 5 5-4 1-3 5v3l-3-3-5 3 3-5-3-3h3l5-3 1-3zM8 16l-5 5"/>`)
	openWindowIcon    = lineIcon(`<path d="M15 3h6v6M21 3l-9 9M10 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-5"/>`)
	widgetWarningIcon = lineIcon(`<path d="m12 3 10 18H2L12 3zM12 9v5M12 17h.01"/>`)
)

// Both widgets share the desktop's ledger and refresh worker. The pinned
// window remains visible when the desktop opens, and stops with the app.
type menuBar struct {
	desktop         *desktop
	window          *mygo.Window
	pinnedWindow    *mygo.Window
	openDesktop     func()
	quitting        bool
	pinned          bool
	width           int
	height          int
	manualSize      mygo.Size
	tray            *mygo.Tray
	position        *mygo.Point
	resizeOrigin    *mygo.Point
	resizePending   bool
	positioning     bool
	preferencesPath string
	saveTimer       *time.Timer
	lastTrayClick   time.Time
}

func newMenuBar(d *desktop, openDesktop func()) (*menuBar, error) {
	tray, err := mygo.NewTray(mygo.TrayOptions{
		ID: "quorgi", Icon: statusIconPNG, IconIsTemplate: true, ToolTip: "Quorgi — quota ledger",
	})
	if err != nil {
		return nil, err
	}
	m := &menuBar{desktop: d, openDesktop: openDesktop, tray: tray, width: 400, height: 340, preferencesPath: widgetPreferencesFile()}
	m.loadPreferences()
	m.resize()
	m.window = mygo.NewFlyout(mygo.FlyoutOptions{
		Tray: tray, Placement: mygo.PlacementBottom, Gap: 6,
		Width: m.width, Height: m.height, Hidden: true, Focusable: true,
		Shadow: true, CornerRadius: widgetRadius, Vibrancy: windowMaterial, Content: ui.View(m.view),
	})
	m.pinnedWindow = mygo.NewWindow(mygo.WindowOptions{
		Title: "Quorgi widget", Width: m.width, Height: m.height, UseContentSize: true,
		Hidden: true, Frameless: true, Transparent: true, Vibrancy: windowMaterial, CornerRadius: widgetRadius,
		// AppKit panels track the pointer even while another app is active.
		Panel: runtime.GOOS == "darwin", AlwaysOnTop: true, SkipTaskbar: true, DisableResize: true,
		DisableMinimize: true, DisableMaximize: true, DisableFullScreen: true,
		Content: ui.View(m.pinnedView),
	})
	m.configureNativeWidgetResize()
	// Keep the native material consistent while the widget floats over another app.
	m.window.SetActiveAppearance(true)
	m.pinnedWindow.SetActiveAppearance(true)
	m.window.OnClose(func(event *mygo.CloseEvent) {
		if !m.quitting {
			event.PreventDefault()
			m.window.Hide()
		}
	})
	m.pinnedWindow.OnClose(func(event *mygo.CloseEvent) {
		if !m.quitting {
			event.PreventDefault()
			m.pinned = false
			m.pinnedWindow.Hide()
		}
	})
	m.window.OnShow(m.invalidate)
	m.pinnedWindow.OnShow(m.invalidate)
	m.watchWidgetGeometry(m.window)
	m.watchWidgetGeometry(m.pinnedWindow)
	m.window.OnHide(m.savePreferences)
	m.pinnedWindow.OnHide(m.savePreferences)
	menu := mygo.NewMenu([]*mygo.MenuItem{
		{Label: "Show quota widget", Click: func(*mygo.MenuItem, *mygo.Window) { m.show() }},
		{Label: "Open Quorgi", Click: func(*mygo.MenuItem, *mygo.Window) { m.open() }},
		{Label: "Settings…", Click: func(*mygo.MenuItem, *mygo.Window) { m.desktop.openSettings(); m.open() }},
		mygo.Separator(), {Role: mygo.RoleQuit},
	})
	if runtime.GOOS == "linux" {
		tray.SetMenu(menu)
	} else {
		tray.OnClick(func() {
			if m.trayDoubleClicked() {
				m.open()
				return
			}
			if m.window.IsVisible() {
				m.window.Hide()
			} else {
				m.show()
			}
		})
		tray.OnRightClick(func() {
			m.window.Hide()
			tray.SetMenu(menu)
			defer tray.SetMenu(nil)
			tray.PopUpMenu()
		})
	}
	mygo.App.OnBeforeQuit(func(*mygo.QuitEvent) { m.quitting = true; m.savePreferences() })
	mygo.App.OnWillQuit(func(*mygo.QuitEvent) { tray.Destroy() })
	return m, nil
}

func (m *menuBar) trayDoubleClicked() bool {
	now := time.Now()
	double := nativeTrayDoubleClicked(now.Sub(m.lastTrayClick))
	m.lastTrayClick = now
	if double {
		m.lastTrayClick = time.Time{}
	}
	return double
}

func (m *menuBar) show() {
	m.resizeOrigin = nil
	m.resize()
	if m.pinned && m.pinnedWindow != nil {
		m.restorePosition(m.pinnedWindow)
		m.pinnedWindow.Show()
		return
	}
	if m.window != nil {
		// Showing a flyout does not update its anchor in mygo. Reapply its
		// size to place it against the current tray icon before it appears.
		m.positioning = true
		m.window.SetSize(m.width, m.height)
		m.restorePosition(m.window)
		m.positioning = false
		m.window.Show()
		m.window.Invalidate()
	}
}

func (m *menuBar) open() {
	if m.window != nil {
		m.window.Hide()
	}
	if m.openDesktop != nil {
		m.openDesktop()
	}
}

func (m *menuBar) openAccount(id string) {
	m.desktop.selectAccount(id)
	m.open()
}

func (m *menuBar) togglePin() {
	m.pinned = !m.pinned
	m.resize()
	if m.pinned {
		if m.window != nil && m.pinnedWindow != nil {
			anchor := m.window.Bounds()
			m.positioning = true
			m.pinnedWindow.SetContentSize(m.width, m.height)
			m.pinnedWindow.SetPosition(anchor.X, anchor.Y)
			m.positioning = false
			m.pinnedWindow.Show()
			m.window.Hide()
		}
	} else {
		m.show()
		if m.pinnedWindow != nil {
			m.pinnedWindow.Hide()
		}
	}
}

func (m *menuBar) invalidate() {
	m.resize()
	if m.window != nil {
		m.window.Invalidate()
	}
	if m.pinnedWindow != nil {
		m.pinnedWindow.Invalidate()
	}
}

func (m *menuBar) resize() {
	if m.manualSize.Width > 0 {
		m.setSize(m.manualSize.Width, m.manualSize.Height)
		return
	}
	width, height := 400, widgetContentHeight(m.desktop)
	if len(m.desktop.accounts) == 0 {
		width, height = 288, 232
	}
	m.setSize(width, height)
}

func (m *menuBar) setSize(width, height int) {
	width, height = m.limitSize(width, height)
	if m.width == width && m.height == height {
		return
	}
	m.width, m.height = width, height
	position := m.position
	if position == nil {
		position = m.resizeOrigin
	}
	m.positioning = true
	defer func() { m.positioning = false }()
	if m.window != nil {
		m.window.SetSize(width, height)
		m.placePosition(m.window, position)
	}
	if m.pinnedWindow != nil {
		m.pinnedWindow.SetContentSize(width, height)
		m.placePosition(m.pinnedWindow, position)
	}
}

func widgetIconButton(c *ui.Context, name string, icon *ui.SVG, active, disabled bool, action func()) {
	if quietIconButton(c, name, icon, 22, active, disabled, disabled && name == "Refresh quotas") {
		action()
	}
}

func (m *menuBar) shortcuts(c *ui.Context, pinned bool) {
	if c.Shortcut(ui.Cmd, ui.KeyR) {
		m.desktop.refresh(true)
	}
	c.OnShortcut(ui.Cmd, ui.KeyQ, mygo.App.Quit)
	// Consume Escape in the pinned panel too, so AppKit leaves it open.
	escape := c.Shortcut(0, ui.KeyEscape)
	if !pinned && (escape || c.Shortcut(ui.Cmd, ui.KeyW)) && m.window != nil {
		m.window.Hide()
	}
}

func (m *menuBar) view(c *ui.Context) { m.draw(c, false) }

func (m *menuBar) draw(c *ui.Context, pinned bool) {
	applyNight(c)
	m.desktop.poll(c)
	m.shortcuts(c, pinned)
	ui.Column(c).Fill().Background(windowBackground(c)).Radius(widgetRadius).Clip().TextColor(nightText).FontFeatures("tnum").Children(func() {
		header := ui.Row(c).FillWidth().Height(38).Shrink(0).Padding(0, 6, 0, 6).Gap(6).AlignItems(ui.Center).DragWindow()
		header.Children(func() {
			brand := actionButton(c.Key("widget-brand"), "Open Quorgi", 28, true, false, false).Radius(5).Padding(4, 6).Gap(6).Tooltip("Open main window")
			brand.Children(func() {
				ui.Icon(c, corgiHeadIcon).Size(18, 18).TextColor(nightText)
				ui.Text(c, "Quorgi").FontSize(14).FontWeight(600)
			})
			if brand.Clicked() {
				m.open()
			}
			ui.Box(c.Key("widget-drag")).Grow(1).FillHeight().Label("Move widget").DragWindow()
			widgetIconButton(c.Key("widget-refresh"), "Refresh quotas", refreshIcon, false, m.desktop.busy, func() { m.desktop.refresh(true) })
			label := "Pin widget"
			if pinned {
				label = "Unpin widget"
			}
			pin := pinIcon
			if pinned {
				pin = uprightPinIcon
			}
			widgetIconButton(c.Key("widget-pin"), label, pin, pinned, false, m.togglePin)
			widgetIconButton(c.Key("widget-open"), "Open main window", openWindowIcon, false, false, m.open)
		})
		ui.Scroll(c.Key("widget-content")).FillWidth().Grow(1).MinHeight(0).Padding(2, 12).Children(func() {
			if m.desktop.problem != nil {
				ui.Text(c, m.desktop.problem.Error()).FontSize(11).TextColor(nightAmber).MaxLines(2).Tooltip(m.desktop.problem.Error()).Padding(6, 0)
			}
			switch {
			case !m.desktop.loaded && m.desktop.problem == nil:
				ui.Text(c, "Reading saved usage…").FontSize(12).TextColor(nightMuted)
			case len(m.desktop.accounts) > 0:
				m.accounts(c)
			case m.desktop.loaded:
				m.empty(c)
			}
		})
		m.resizeHandle(c)
		m.resizeEdges(c)
	})
}

func (m *menuBar) accounts(c *ui.Context) {
	width, totalHeight := c.Size()
	extraHeight := max(float32(0), totalHeight-float32(widgetContentHeight(m.desktop))) / float32(max(1, len(m.desktop.accounts)))
	for index, account := range m.desktop.accounts {
		ui.Row(c.Key("widget-account-"+account.Account)).FillWidth().MinHeight(float32(widgetAccountHeight(account))+extraHeight).Padding(3, 0).Gap(10).AlignItems(ui.Center).
			Role(ui.RoleButton).Focusable().Label("Show " + accountLabel(account, m.desktop.labels)).OnClick(func() { m.openAccount(account.Account) }).Children(func() {
			ui.Column(c).Grow(1).MinWidth(0).Gap(3).Children(func() {
				ui.Text(c, accountLabel(account, m.desktop.labels)).FontSize(14).FontWeight(600).MaxLines(1)
				metadata, color := accountMetadata(account), nightMuted
				if account.Status != "ok" || account.Stale {
					metadata += " · " + accountState(account)
					color = overviewStatusColor(account)
				}
				ui.Text(c, metadata).FontSize(11).TextColor(color).MaxLines(1)
			})
			readingWidth := float32(94)
			if width >= 360 {
				readingWidth = 145
			} else if width >= 280 {
				readingWidth = 100
			} else if widgetHasOnlyPercentages(account) {
				readingWidth = 50
			}
			ui.Column(c).Width(readingWidth).Gap(6).Children(func() { m.readings(c, account) })
		})
		if index < len(m.desktop.accounts)-1 {
			ui.Box(c).FillWidth().Height(1).Background(ui.Hex("#34394E"))
		}
	}
}

func (m *menuBar) readings(c *ui.Context, account accountSnapshot) {
	width, _ := c.Size()
	for _, window := range account.Windows {
		ui.Row(c.Key(window.ID)).FillWidth().Height(16).Gap(7).Justify(ui.End).AlignItems(ui.Center).Children(func() {
			if width >= 360 {
				ui.Text(c, windowName(window)).FontSize(12).TextColor(nightMuted).Grow(1).MinWidth(0).MaxLines(1)
			}
			if percent, known := remainingPercent(window); known {
				if width >= 280 {
					widgetMeter(c, percent, quotaColor(percent), 4)
				}
				label := windowPercent(window)
				labelWidth, _ := c.MeasureText(0, ui.Span{Text: label, Size: 13, Weight: 600})
				ui.Text(c, label).Width(max(48, labelWidth+2)).Shrink(0).MaxLines(1).FontSize(13).FontWeight(600).TextColor(quotaColor(percent)).TextAlign(ui.End)
			} else {
				ui.Text(c, windowRemaining(window)).FontSize(13).FontWeight(600)
			}
		})
	}
	for _, balance := range account.displayedBalances() {
		ui.Row(c).FillWidth().Height(16).Children(func() {
			if width >= 360 {
				ui.Text(c, "Balance").FontSize(12).TextColor(nightMuted).Grow(1)
			} else {
				ui.Spacer(c)
			}
			ui.Text(c, formatAmount(balance)).FontSize(13).FontWeight(600)
		})
	}
	if len(account.Windows) == 0 && len(account.Balances) == 0 {
		text := "No usage yet"
		if account.Unlimited {
			text = "Unlimited"
		}
		ui.Text(c, text).FontSize(12).TextColor(nightMuted)
	}
}

func widgetMeter(c *ui.Context, percent float64, color ui.Color, height float32) {
	ui.Box(c).Width(36).Height(height).Radius(2).Clip().Background(nightLine).Children(func() { ui.Box(c).Width(float32(percent) * .36).Height(height).Radius(2).Background(color) })
}

func (m *menuBar) empty(c *ui.Context) {
	ui.Column(c).FillWidth().MinHeight(170).Gap(7).Justify(ui.Center).AlignItems(ui.Center).Children(func() {
		if m.desktop.logo != nil {
			ui.Image(c, m.desktop.logo).Size(52, 52)
		}
		ui.Text(c, "No enabled accounts").FontSize(17).FontWeight(600)
		ui.Text(c, "Add an account or resume monitoring in Settings.").FillWidth().MaxWidth(300).FontSize(12).TextColor(nightMuted).TextAlign(ui.Center)
		if toolbarButton(c.Key("widget-setup"), "Open account settings", settingsIcon, false) {
			m.desktop.openSettings()
			m.open()
		}
	})
}
