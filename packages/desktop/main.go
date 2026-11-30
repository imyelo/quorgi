package main

import (
	"context"
	_ "embed"
	"errors"
	"fmt"
	"log"
	"os/exec"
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
	ctx       context.Context
	update    func(func())
	logo      *ui.Bitmap
	busy      bool
	loaded    bool
	problem   error
	nextCheck time.Time
	worker    sync.WaitGroup
}

// Only the UI thread changes the view state.
func (d *desktop) refresh(explicit bool) {
	if d.busy || d.ctx.Err() != nil {
		return
	}
	d.busy = true
	d.worker.Go(func() {
		result, err := loadLedger(d.ctx, explicit, func(cached ledger) {
			d.update(func() { d.ledger, d.loaded, d.problem = cached, true, nil })
		})
		if d.ctx.Err() != nil {
			return
		}
		d.update(func() {
			if err == nil {
				d.ledger, d.loaded = result, true
			}
			d.problem, d.busy = err, false
			d.nextCheck = time.Now().Add(30 * time.Second)
		})
	})
}

func (d *desktop) view(c *ui.Context) {
	if !d.busy && !d.nextCheck.IsZero() {
		if delay := d.nextCheck.Sub(c.Now()); delay > 0 {
			c.After(delay)
		} else {
			d.refresh(false)
		}
	}
	t := c.Theme()
	ui.Column(c).Fill().Background(t.Background).Children(func() {
		ui.Row(c).Padding(16, 28).Gap(12).Children(func() {
			if d.logo != nil {
				ui.Image(c, d.logo).Size(48, 48)
			}
			ui.Column(c).Grow(1).Gap(3).Children(func() {
				ui.Text(c, "Quota ledger").FontSize(24).Bold()
				if d.loaded && len(d.accounts) > 0 {
					count := fmt.Sprintf("%d accounts", len(d.accounts))
					if len(d.accounts) == 1 {
						count = "1 account"
					}
					ui.Text(c, count).FontSize(13).TextColor(t.TextMuted)
				}
			})
			label := "Refresh"
			if d.busy {
				label = "Refreshing…"
			}
			if ui.Button(c.Key("refresh"), label).Disabled(d.busy).Clicked() || c.Shortcut(ui.Cmd, ui.KeyR) {
				d.refresh(true)
			}
		})
		ui.Divider(c)
		ui.Scroll(c.Key("ledger")).Grow(1).Padding(24, 32).Gap(20).Children(func() {
			if d.problem != nil {
				ui.Column(c).Gap(6).Children(func() {
					ui.Text(c, "Couldn’t update the ledger").Bold()
					ui.Text(c, d.problem.Error()).TextColor(t.Danger).Selectable()
					if errors.Is(d.problem, exec.ErrNotFound) {
						ui.Text(c, "Install quorgi-cli or set QUORGI_BIN to its executable, then refresh.").TextColor(t.TextMuted)
					}
				})
			}
			switch {
			case len(d.accounts) > 0:
				drawAccounts(c, d.accounts, d.labels)
			case d.problem != nil:
				// The diagnostic above gives the reason.
			case !d.loaded:
				ui.Text(c, "Reading saved usage…").TextColor(t.TextMuted)
			default:
				ui.Column(c).Gap(8).Children(func() {
					ui.Text(c, "No enabled accounts").FontSize(19).Bold()
					if len(d.labels) > 0 {
						ui.Text(c, "Enable an account in config.toml, then refresh.")
					} else {
						ui.Text(c, "Add your first account to the Quorgi configuration, then refresh.")
						ui.Link(c, "Account setup guide", "https://github.com/imyelo/quorgi#quick-start")
					}
				})
			}
		})
	})
}

func main() {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	logo, err := ui.DecodeBitmapScaled(iconPNG, 128)
	if err != nil {
		log.Fatal(err)
	}
	d := &desktop{ctx: ctx, logo: logo}
	mygo.App.SetName("Quorgi")
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "Quorgi", Width: 820, Height: 640, MinWidth: 720, MinHeight: 360,
			Content: ui.View(d.view),
		})
		d.update = window.Update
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
