package main

import (
	"context"
	_ "embed"
	"errors"
	"log"
	"os/exec"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

//go:embed resources/icon.png
var iconPNG []byte

type ledger struct {
	accounts []accountSnapshot
	labels   map[string]string
}

// Read the cache before any provider request. The CLI decides whether an
// implicit or explicit refresh may contact each provider.
func loadLedger(ctx context.Context, explicit bool, preview func(ledger)) (ledger, error) {
	config, err := readSettings(ctx)
	labels := make(map[string]string, len(config.Accounts))
	for _, a := range config.Accounts {
		label := a.Label
		if label == "" {
			label = a.ID
		}
		labels[a.ID] = label
	}
	// An older explicitly selected CLI can still back the usage ledger.
	if err != nil && strings.Contains(err.Error(), `unknown command "settings"`) {
		labels, err = readAccounts(ctx)
	}
	if err != nil {
		return ledger{}, err
	}
	present := func(accounts []accountSnapshot) ledger {
		for i := range accounts {
			accounts[i].display = config.Display
		}
		return ledger{accounts: accounts, labels: labels}
	}
	if explicit {
		accounts, err := readUsage(ctx, "refresh", false)
		return present(accounts), err
	}
	accounts, err := readUsage(ctx, "get", true)
	cached := present(accounts)
	if err != nil {
		return cached, err
	}
	for _, account := range accounts {
		if account.Stale || account.ObservedAt == nil {
			preview(cached)
			accounts, err = readUsage(ctx, "get", false)
			return present(accounts), err
		}
	}
	return cached, nil
}

type desktop struct {
	ledger
	ctx                  context.Context
	update               func(func())
	logo                 *ui.Bitmap
	busy                 bool
	loaded               bool
	problem              error
	nextCheck            time.Time
	worker               sync.WaitGroup
	checkedAt            time.Time
	selected             string
	settings             bool
	prefs                settingsState
	dock                 *dockPreferences
	refreshAfterSettings bool
	invalidate           func()
	fitWindow            func()
	fitExpanded          func(float32)
	fitOverview          func(float32)
	fitSettings          func(settingsWindowSize)
}

// Only the UI thread changes the view state.
func (d *desktop) refresh(explicit bool) {
	if d.busy || d.ctx == nil || d.ctx.Err() != nil {
		return
	}
	d.busy = true
	if d.invalidate != nil {
		d.invalidate()
	}
	d.worker.Go(func() {
		result, err := loadLedger(d.ctx, explicit, func(cached ledger) {
			d.update(func() {
				if !d.refreshAfterSettings {
					d.accept(cached)
					d.problem = nil
				}
			})
		})
		if d.ctx.Err() != nil {
			return
		}
		d.update(func() {
			if d.refreshAfterSettings {
				d.busy, d.refreshAfterSettings = false, false
				d.refresh(false)
				return
			}
			if err == nil {
				d.accept(result)
			}
			d.problem, d.busy = err, false
			d.checkedAt = time.Now()
			d.nextCheck = d.checkedAt.Add(30 * time.Second)
		})
	})
}

func (d *desktop) accept(l ledger) {
	d.ledger, d.loaded = l, true
	if d.selected != "" && d.selectedIndex() < 0 {
		d.selected = ""
	}
	if d.fitWindow != nil {
		d.fitWindow()
	}
}

func (d *desktop) selectedIndex() int {
	return slices.IndexFunc(d.accounts, func(account accountSnapshot) bool {
		return account.Account == d.selected
	})
}

func (d *desktop) selectAccount(id string) {
	if d.settings {
		d.guardSettings(func() { d.leaveSettings(id) })
		return
	}
	d.activateAccount(id)
}

func (d *desktop) leaveSettings(id string) {
	if d.prefs.cancel != nil {
		d.prefs.cancel()
	}
	d.resetAccountForm()
	d.prefs = settingsState{}
	d.activateAccount(id)
}

func (d *desktop) activateAccount(id string) {
	d.selected, d.settings = id, false
	if d.fitWindow != nil {
		d.fitWindow()
	}
	if d.invalidate != nil {
		d.invalidate()
	}
}

// A visible surface schedules the next check. Both windows use the same deadline.
func (d *desktop) poll(c *ui.Context) {
	if c.WindowHidden() || d.busy || d.ctx == nil {
		return
	}
	if d.nextCheck.IsZero() {
		if !d.loaded && d.problem == nil {
			d.refresh(false)
		}
		return
	}
	if delay := d.nextCheck.Sub(c.Now()); delay > 0 {
		c.After(delay)
	} else {
		d.refresh(false)
	}
}

func (d *desktop) readingStatus() string {
	switch {
	case d.busy:
		return "Checking…"
	case d.problem != nil:
		return "Update failed"
	case d.loaded && len(d.accounts) == 0:
		return "0 accounts"
	case !d.checkedAt.IsZero():
		return "Last checked at " + d.checkedAt.Local().Format("15:04")
	default:
		return ""
	}
}

func (d *desktop) view(c *ui.Context) {
	applyNight(c)
	d.poll(c)
	if c.Shortcut(ui.Cmd, ui.KeyR) {
		d.refresh(true)
	}
	if c.Shortcut(ui.Cmd, ui.KeyComma) {
		d.openSettings()
	}
	if d.settings && c.Shortcut(0, ui.KeyEscape) {
		d.settingsBack()
	}
	index := d.selectedIndex()
	if index >= 0 && !accountNavigationBusy(c) {
		switch {
		case c.Shortcut(0, ui.KeyEscape):
			navigateAccount(c, "", d.selectAccount)
		case index > 0 && c.Shortcut(0, ui.KeyUp):
			navigateAccount(c, d.accounts[index-1].Account, d.selectAccount)
		case index+1 < len(d.accounts) && c.Shortcut(0, ui.KeyDown):
			navigateAccount(c, d.accounts[index+1].Account, d.selectAccount)
		}
		index = d.selectedIndex()
	}

	const windowSidePadding = 14
	bar := c.TitleBar()
	titleHeight := bar.Height
	if titleHeight <= 0 {
		titleHeight = 45
	}
	ui.Column(c).Fill().Background(windowBackground(c)).TextColor(nightText).Padding(0, windowSidePadding, 1, windowSidePadding).Children(func() {
		ui.Row(c).FillWidth().Height(titleHeight).Shrink(0).DragWindow().
			Padding(0, max(8, bar.Right), 0, max(8, bar.Left)).Gap(6).AlignItems(ui.Center).Children(func() {
			ui.Icon(c, corgiHeadIcon).Size(18, 18).Shrink(0).TextColor(nightText)
			title := "Quorgi"
			if d.settings {
				title = "Settings"
			}
			ui.Text(c, title).FontSize(15).FontWeight(600).MaxLines(1).Grow(1)
			if d.settings && d.prefs.page == "add" && len(d.prefs.doc.Accounts) == 0 && d.prefs.doc.Revision != "" {
				if action := ui.Button(c.Key("first-run-misc"), "Misc"); action.Clicked() {
					d.goSettings("misc")
				}
			}
		})
		ui.Box(c).Height(1).Shrink(0)
		if d.settings {
			const compactInset = 24 - windowSidePadding
			const defaultInset = ledgerViewportInset + ledgerContentInset
			width, _ := c.Size()
			inset := compactInset + (defaultInset-compactInset)*windowWidthFraction(width)
			page := settingsNavigationPage(c, c.Root(), "settings", 1)
			page.Padding(28, inset, 44, inset).Gap(12).Children(func() { d.drawSettings(c, page) })
			return
		}
		settingsNavigationPage(c, c.Root(), "ledger", 0).Children(func() {
			d.drawLedger(c, index, titleHeight)
		})
	})
}

func (d *desktop) drawLedger(c *ui.Context, index int, titleHeight float32) {
	const contentBottomPadding = 38
	if d.problem != nil {
		ui.Column(c).FillWidth().Padding(8, 42).Gap(4).Children(func() {
			ui.Text(c, "Couldn’t update the ledger").FontWeight(600).TextColor(nightAmber)
			ui.Text(c, d.problem.Error()).MaxLines(3).Tooltip(d.problem.Error()).TextColor(nightMuted).Selectable()
			if len(d.accounts) == 0 {
				ui.Row(c).Gap(10).Children(func() {
					if iconButton(c.Key("retry-load"), "Refresh", refreshIcon, d.busy) {
						d.refresh(true)
					}
					if !d.loaded && iconButton(c.Key("open-settings"), "Open settings", settingsIcon, false) {
						d.openSettings()
					}
				})
			}
			if errors.Is(d.problem, exec.ErrNotFound) {
				ui.Text(c, "Install quorgi-cli or set QUORGI_BIN to its executable, then refresh.").TextColor(nightMuted)
			}
		})
	}
	if index >= 0 {
		_, windowHeight := c.Size()
		chromeHeight := titleHeight + contentBottomPadding + 2
		ui.Column(c).FillWidth().Grow(1).MinHeight(0).Padding(0, ledgerViewportInset, contentBottomPadding, ledgerViewportInset).
			Draw(func(_ *ui.Painter, bounds ui.Rect) { chromeHeight = windowHeight - bounds.H + contentBottomPadding }).Children(func() {
			drawExpandedAccountList(c, d.accounts, d.labels, d.selected, d.selectAccount, func(height float32) {
				if d.fitExpanded != nil {
					d.fitExpanded(height + chromeHeight)
				}
			})
		})
		return
	}
	ui.Column(c).FillWidth().Grow(1).MinHeight(0).Padding(10, ledgerViewportInset, contentBottomPadding, ledgerViewportInset).Gap(14).Children(func() {
		if len(d.accounts) > 0 {
			drawAccountsOverview(c, d.accounts, d.labels, d.busy, d.readingStatus(), func() { d.refresh(true) }, d.openSettings, d.selectAccount, d.fitOverview)
			return
		}
		if !d.loaded {
			if d.problem == nil {
				ui.Text(c, "Reading saved usage…").Padding(18, 42).TextColor(nightMuted)
			}
			return
		}
		ui.Row(c).Fill().Padding(18, 42).AlignItems(ui.Center).Gap(16).Children(func() {
			ui.Column(c).Grow(1).MinWidth(0).Gap(10).AlignItems(ui.Start).Children(func() {
				ui.Text(c, "No enabled accounts").FontSize(32).FontWeight(600).LetterSpacing(-1)
				ui.Text(c, "Add an account or resume monitoring in Settings.").FontSize(14).TextColor(nightMuted)
				if toolbarButton(c.Key("setup-settings"), "Open account settings", settingsIcon, false) {
					d.openSettings()
				}
			})
			if d.logo != nil {
				ui.Image(c, d.logo).Size(164, 164).Shrink(0)
				ui.Box(c).Width(40).Shrink(0)
			}
		})
	})
}

func (d *desktop) preferredSize() (int, int) {
	if !d.settings && d.loaded && len(d.accounts) == 0 {
		return 790, 318
	}
	return mainMaxWidth, 620
}

func main() {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	logo, err := ui.DecodeBitmapScaled(iconPNG, 328)
	if err != nil {
		log.Fatal(err)
	}
	d := &desktop{ctx: ctx, logo: logo}
	mygo.App.SetName("Quorgi")
	if runtime.GOOS == "darwin" {
		d.restoreDock()
	}
	mygo.Theme.SetSource(mygo.ThemeDark)
	mygo.App.WhenReady(func() {
		width, height := d.preferredSize()
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "Quorgi", Width: width, Height: height, UseContentSize: true, MinWidth: mainMinWidth, MinHeight: 318,
			MaxWidth: mainMaxWidth, DisableFullScreen: true,
			TitleBarStyle: mygo.TitleBarHidden, TitleBarHeight: 45,
			TrafficLightPosition: &mygo.Point{X: 24, Y: 16}, Transparent: true, Vibrancy: windowMaterial, Content: ui.View(d.view),
		})
		window.SetActiveAppearance(true)
		installWindowSizing(d, window, width, height)
		showMain := func() {
			if window.IsMinimized() {
				window.Restore()
			}
			window.Show()
			window.Focus()
		}
		installSettingsMenu(func() {
			d.openSettings()
			showMain()
		})
		menu, err := newMenuBar(d, showMain)
		if err != nil {
			log.Printf("Menu bar unavailable: %v", err)
			if d.dock != nil {
				mygo.App.Dock.Show()
				d.dock = nil
			}
		}
		d.update = func(fn func()) {
			window.Update(func() {
				fn()
				if menu != nil {
					menu.invalidate()
				}
			})
		}
		d.invalidate = func() {
			window.Invalidate()
			if menu != nil {
				menu.invalidate()
			}
		}
		if menu != nil {
			window.OnClose(func(e *mygo.CloseEvent) {
				if !menu.quitting {
					e.PreventDefault()
					window.Hide()
				}
			})
			mygo.App.OnActivate(func(visible bool) {
				if !visible && !menu.pinned && !menu.window.IsVisible() && !menu.pinnedWindow.IsVisible() {
					showMain()
				}
			})
		}
		window.OnClosed(cancel)
		d.refresh(false)
	})
	err = mygo.App.Run()
	cancel()
	d.worker.Wait()
	if err != nil {
		log.Fatal(err)
	}
}
