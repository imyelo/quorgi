package main

import (
	"context"
	_ "embed"
	"errors"
	"log"
	"os/exec"
	"slices"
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
	labels, err := readAccounts(ctx)
	if err != nil {
		return ledger{}, err
	}
	if explicit {
		accounts, err := readUsage(ctx, "refresh", false)
		return ledger{accounts, labels}, err
	}
	accounts, err := readUsage(ctx, "get", true)
	cached := ledger{accounts, labels}
	if err != nil {
		return cached, err
	}
	for _, account := range accounts {
		if account.Stale || account.ObservedAt == nil {
			preview(cached)
			accounts, err = readUsage(ctx, "get", false)
			return ledger{accounts, labels}, err
		}
	}
	return cached, nil
}

type desktop struct {
	ledger
	ctx         context.Context
	update      func(func())
	logo        *ui.Bitmap
	busy        bool
	loaded      bool
	problem     error
	nextCheck   time.Time
	worker      sync.WaitGroup
	checkedAt   time.Time
	selected    string
	settings    bool
	configError error
	invalidate  func()
	fitWindow   func()
	fitExpanded func(float32)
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
			d.update(func() { d.accept(cached); d.problem = nil })
		})
		if d.ctx.Err() != nil {
			return
		}
		d.update(func() {
			if err == nil {
				d.accept(result)
			}
			d.problem, d.busy = err, false
			d.checkedAt = time.Now()
			d.nextCheck = d.checkedAt.Add(30 * time.Second)
		})
	})
}

const setupGuideURL = "https://github.com/imyelo/quorgi#quick-start"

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
		d.selectAccount("")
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

	const contentBottomPadding = 38
	bar := c.TitleBar()
	titleHeight := bar.Height
	if titleHeight <= 0 {
		titleHeight = 45
	}
	ui.Column(c).Fill().Background(windowBackground(c)).TextColor(nightText).Padding(0, 14, 1, 14).Children(func() {
		ui.Row(c).FillWidth().Height(titleHeight).Shrink(0).DragWindow().
			Padding(0, max(8, bar.Right), 0, max(8, bar.Left)).Gap(6).AlignItems(ui.Center).Children(func() {
			ui.Icon(c, corgiHeadIcon).Size(18, 18).Shrink(0).TextColor(nightText)
			ui.Text(c, "Quorgi").FontSize(15).FontWeight(600).MaxLines(1).Grow(1)
		})
		ui.Box(c).Height(1).Shrink(0)
		if d.problem != nil {
			ui.Column(c).FillWidth().Padding(8, 42).Gap(4).Children(func() {
				ui.Text(c, "Couldn’t update the ledger").FontWeight(600).TextColor(nightAmber)
				ui.Text(c, d.problem.Error()).MaxLines(3).Tooltip(d.problem.Error()).TextColor(nightMuted).Selectable()
				if len(d.accounts) == 0 && iconButton(c.Key("retry-load"), "Refresh", refreshIcon, d.busy) {
					d.refresh(true)
				}
				if errors.Is(d.problem, exec.ErrNotFound) {
					ui.Text(c, "Install quorgi-cli or set QUORGI_BIN to its executable, then refresh.").TextColor(nightMuted)
				}
			})
		}
		if index >= 0 {
			_, windowHeight := c.Size()
			chromeHeight := titleHeight + contentBottomPadding + 2
			ui.Column(c).FillWidth().Grow(1).MinHeight(0).Padding(0, 18, contentBottomPadding, 18).
				Draw(func(_ *ui.Painter, bounds ui.Rect) { chromeHeight = windowHeight - bounds.H + contentBottomPadding }).Children(func() {
				drawExpandedAccountList(c, d.accounts, d.labels, d.selected, d.selectAccount, func(height float32) {
					if d.fitExpanded != nil {
						d.fitExpanded(height + chromeHeight)
					}
				})
			})
			return
		}
		ui.Column(c).FillWidth().Grow(1).MinHeight(0).Padding(10, 18, contentBottomPadding, 18).Gap(14).Children(func() {
			if d.settings {
				d.drawSettings(c)
				return
			}
			if len(d.accounts) > 0 {
				drawAccountsOverview(c, d.accounts, d.labels, d.busy, d.readingStatus(), func() { d.refresh(true) }, d.selectAccount)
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
					ui.Text(c, "Add or enable an account in config.toml.").FontSize(14).TextColor(nightMuted)
					if toolbarButton(c.Key("setup-guide"), "Account setup guide", guideIcon, false) {
						c.OpenURL(setupGuideURL)
					}
				})
				if d.logo != nil {
					ui.Image(c, d.logo).Size(164, 164).Shrink(0)
					ui.Box(c).Width(40).Shrink(0)
				}
			})
		})
	})
}

func (d *desktop) preferredSize() (int, int) {
	if d.loaded && len(d.accounts) == 0 {
		return 790, 318
	}
	return 1090, 620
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
	mygo.Theme.SetSource(mygo.ThemeDark)
	mygo.App.WhenReady(func() {
		width, height := d.preferredSize()
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "Quorgi", Width: width, Height: height, UseContentSize: true, MinWidth: 660, MinHeight: 318,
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
