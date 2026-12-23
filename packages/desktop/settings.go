package main

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

func installSettingsMenu(open func()) {
	if runtime.GOOS != "darwin" {
		return
	}
	mygo.App.SetMenu(mygo.NewMenu([]*mygo.MenuItem{
		{Role: mygo.RoleAppMenu, Submenu: []*mygo.MenuItem{
			{Role: mygo.RoleAbout}, mygo.Separator(),
			{Label: "Settings…", Accelerator: "CmdOrCtrl+,", Click: func(*mygo.MenuItem, *mygo.Window) { open() }},
			mygo.Separator(), {Role: mygo.RoleServices}, mygo.Separator(),
			{Role: mygo.RoleHide}, {Role: mygo.RoleHideOthers}, {Role: mygo.RoleUnhide},
			mygo.Separator(), {Role: mygo.RoleQuit},
		}},
		{Role: mygo.RoleFileMenu}, {Role: mygo.RoleEditMenu}, {Role: mygo.RoleViewMenu}, {Role: mygo.RoleWindowMenu},
	}))
}

// Follow the same QUORGI_HOME and XDG precedence as the bundled CLI.
func configFile() string {
	if root := os.Getenv("QUORGI_HOME"); root != "" {
		return filepath.Join(root, "config.toml")
	}
	root := os.Getenv("XDG_CONFIG_HOME")
	if root == "" {
		root = filepath.Join(os.Getenv("HOME"), ".config")
	}
	return filepath.Join(root, "quorgi", "config.toml")
}

type settingsState struct {
	measured                            settingsMeasurements
	page                                string
	breadcrumbIndex                     int
	doc                                 settingsDocument
	ctx                                 context.Context
	cancel                              context.CancelFunc
	form                                settingsFormState
	misc                                settingsMiscState
	sources                             []settingsSource
	access                              map[string]bool
	checking                            map[string]bool
	accessErrors                        map[string]error
	scanning, loading, saving, conflict bool
	reportScanResult                    bool
	scanID                              int
	scanErr, problem                    error
	pending                             func()
	removeID                            string
	accountDrag                         settingsAccountDragState
}

func (d *desktop) touchSettings() {
	if d.invalidate != nil {
		d.invalidate()
	}
}

func settingsBackButton(c *ui.Context, label string, disabled bool) bool {
	button := actionButton(c, label, 40, true, false, disabled).Width(44).Shrink(0).Tooltip(label)
	button.Children(func() { ui.Icon(c, backIcon).Size(16, 16).TextColor(nightMuted) })
	return button.Clicked()
}

func (d *desktop) openSettings() {
	if d.settings {
		return
	}
	d.selected, d.settings = "", true
	parent := d.ctx
	if parent == nil {
		parent = context.Background()
	}
	ctx, stop := context.WithCancel(parent)
	d.prefs = settingsState{ctx: ctx, cancel: stop, page: "accounts", access: map[string]bool{}, checking: map[string]bool{}, accessErrors: map[string]error{}}
	if d.fitWindow != nil {
		d.fitWindow()
	}
	d.loadSettings()
}

// Work runs off the UI thread. A callback from a closed settings session cannot change a later one.
func (d *desktop) settingsTask(work func(context.Context) error, done func(error)) {
	ctx := d.prefs.ctx
	if ctx == nil || ctx.Err() != nil || d.update == nil {
		return
	}
	d.worker.Go(func() {
		err := work(ctx)
		if ctx.Err() != nil {
			return
		}
		d.update(func() {
			if ctx != d.prefs.ctx || ctx.Err() != nil {
				return
			}
			done(err)
			d.touchSettings()
		})
	})
}

func (d *desktop) loadSettings() {
	s := &d.prefs
	s.loading = true
	s.problem = nil
	var doc settingsDocument
	d.settingsTask(func(ctx context.Context) (err error) { doc, err = readSettings(ctx); return }, func(err error) {
		s.loading = false
		s.problem = err
		if err != nil {
			return
		}
		s.doc = doc
		s.conflict = false
		d.showSettingsPage("accounts")
	})
	d.touchSettings()
}

func (d *desktop) scanSettings(reportResult bool) {
	s := &d.prefs
	s.scanID++
	request := s.scanID
	s.scanning = true
	s.reportScanResult = reportResult
	s.scanErr = nil
	var sources []settingsSource
	d.settingsTask(func(ctx context.Context) (err error) { sources, err = discoverSettingsSources(ctx, ""); return }, func(err error) {
		if request != s.scanID {
			return
		}
		s.scanning = false
		s.scanErr = err
		if err == nil {
			sortSettingsSources(sources)
			s.sources = sources
		}
	})
	d.touchSettings()
}

func (d *desktop) checkSource(provider string) {
	s := &d.prefs
	if s.checking[provider] || s.saving {
		return
	}
	s.checking[provider] = true
	delete(s.accessErrors, provider)
	d.settingsTask(func(ctx context.Context) error {
		_, err := runCLI(ctx, "settings", "check-keychain", provider)
		return err
	}, func(err error) {
		delete(s.checking, provider)
		s.access[provider] = err == nil
		if err != nil {
			s.accessErrors[provider] = err
		}
	})
	d.touchSettings()
}

func (d *desktop) applySettings(op map[string]any, success func()) {
	s := &d.prefs
	if s.saving || s.loading || s.conflict || s.doc.Revision == "" {
		return
	}
	op["revision"] = s.doc.Revision
	s.saving = true
	s.problem = nil
	var updated settingsDocument
	d.settingsTask(func(ctx context.Context) (err error) { updated, err = writeSettings(ctx, op); return }, func(err error) {
		s.saving = false
		s.problem = err
		if err != nil {
			var exit *exec.ExitError
			s.conflict = errors.As(err, &exit) && exit.ExitCode() == 3
			if s.conflict {
				s.problem = errors.New("Settings changed on disk. Reload to see the latest version.")
			}
			return
		}
		s.doc = updated
		if success != nil {
			success()
		}
		// A ledger request started before this write may still be in flight.
		if d.busy {
			d.refreshAfterSettings = true
		} else {
			d.refresh(false)
		}
	})
	d.touchSettings()
}

func (d *desktop) guardSettings(next func()) {
	s := &d.prefs
	if s.saving || s.pending != nil {
		return
	}
	if s.page == "form" && d.accountFormDirty() || s.page == "misc" && d.miscSettingsDirty() {
		s.pending = next
		d.touchSettings()
		return
	}
	next()
}

func (d *desktop) goSettings(page string) {
	d.guardSettings(func() { d.showSettingsPage(page) })
}

func (d *desktop) showSettingsPage(page string) {
	s := &d.prefs
	s.accountDrag = settingsAccountDragState{}
	if s.page == "form" {
		d.resetAccountForm()
	}
	if page == "overview" {
		d.leaveSettings("")
		return
	}
	if page == "accounts" && len(s.doc.Accounts) == 0 {
		page = "add"
	}
	s.page = page
	if !s.conflict {
		s.problem = nil
	}
	s.removeID = ""
	switch page {
	case "misc":
		d.startSettingsMisc()
	case "add":
		d.scanSettings(false)
	}
	d.touchSettings()
}

func (d *desktop) askRemoveAccount(id string) {
	d.guardSettings(func() { d.prefs.removeID = id; d.touchSettings() })
}

func (d *desktop) settingsBack() {
	s := &d.prefs
	if s.accountDrag.id != "" {
		s.accountDrag = settingsAccountDragState{}
		d.touchSettings()
		return
	}
	if s.saving || s.pending != nil || s.removeID != "" {
		return
	}
	switch s.page {
	case "form":
		d.goSettings(d.accountFormBackPage())
	case "misc":
		if !d.miscSettingsBack() {
			d.goSettings("overview")
		}
	case "add":
		if len(s.doc.Accounts) > 0 {
			d.goSettings("accounts")
		} else {
			d.goSettings("overview")
		}
	default:
		d.goSettings("overview")
	}
}

func (d *desktop) drawAccountBreadcrumbs(c *ui.Context) {
	s := &d.prefs
	if s.page != "add" && s.page != "form" {
		return
	}
	items := []string{"Accounts"}
	if s.page == "add" || !s.form.editing {
		items = append(items, "Add account")
	}
	if s.page == "form" {
		items = append(items, s.form.title())
	}
	path := ui.Breadcrumbs(c.Key("settings-path"), items, &s.breadcrumbIndex).
		Label("Settings breadcrumb").FillWidth().Height(22).Shrink(0).FontSize(12).Disabled(s.saving)
	if !path.Changed() {
		return
	}
	switch s.breadcrumbIndex {
	case 0:
		if s.page != "add" || len(s.doc.Accounts) > 0 {
			d.goSettings("accounts")
		}
	case 1:
		d.goSettings("add")
	}
}

func (d *desktop) drawSettings(c *ui.Context, parent ui.Element) {
	s := &d.prefs
	if s.doc.Revision == "" {
		d.drawSettingsPage(c, parent)
		return
	}

	// Accounts and Misc share the top row. First-run Add takes Accounts' place
	// to the left of Misc until the first account is configured.
	key, order := "settings-destinations", 0
	switch s.page {
	case "add":
		key, order = "add", 1
		if len(s.doc.Accounts) == 0 {
			order = -1
		}
	case "form":
		key, order = "form", 2
	}
	page := settingsNavigationPage(c, parent, key, order)
	page.Gap(12).Children(func() { d.drawSettingsPage(c, page) })
}

func (d *desktop) drawSettingsPage(c *ui.Context, parent ui.Element) {
	s := &d.prefs
	if s.doc.Revision == "" && settingsBackButton(c.Key("unloaded-settings-back"), "Back to Overview", false) {
		d.goSettings("overview")
		return
	}
	if s.loading {
		ui.Text(c, "Loading settings…").TextColor(nightMuted)
		return
	}
	if s.doc.Revision != "" {
		d.drawAccountBreadcrumbs(c)
	}
	if s.problem != nil {
		if s.doc.Revision == "" && d.fitSettings != nil {
			d.fitSettings(s.windowLayout())
		}
		ui.Row(c).FillWidth().Gap(12).AlignItems(ui.Center).Children(func() {
			ui.Text(c, s.problem.Error()).Grow(1).MinWidth(0).TextColor(nightAmber).MaxLines(3).Tooltip(s.problem.Error())
			if s.conflict || s.doc.Revision == "" {
				if toolbarButton(c.Key("reload-settings"), "Reload settings", refreshIcon, s.saving) {
					d.guardSettings(d.loadSettings)
				}
			}
			if s.doc.Revision == "" && toolbarButton(c.Key("config-recovery"), "Open config.toml", openFileIcon, false) {
				if err := mygo.Shell.OpenPath(configFile()); err != nil {
					s.problem = err
				}
			}
		})
	}
	if s.doc.Revision != "" {
		if s.page == "accounts" || s.page == "misc" {
			ui.Row(c.Key("settings-tabs")).FillWidth().Gap(14).AlignItems(ui.Center).Children(func() {
				if settingsBackButton(c.Key("settings-back"), "Back to Overview", s.saving) {
					d.goSettings("overview")
				}
				ui.Row(c.Key("settings-destinations")).Gap(20).Margin(0, 0, 0, -6).AlignItems(ui.Baseline).Children(func() {
					d.settingsDestination(c, "accounts", "Accounts")
					d.settingsDestination(c, "misc", "Misc")
				})
				ui.Box(c).Grow(1)
				if s.page == "misc" && settingsMiscInline(c) {
					d.drawSettingsMiscTabs(c)
				}
				if s.page == "accounts" && toolbarButton(c.Key("add-account"), "Add account…", addSettingsIcon, s.saving) {
					d.goSettings("add")
				}
			})
			if s.page == "misc" && !settingsMiscInline(c) {
				d.drawSettingsMiscTabs(c)
			}
			ui.Box(c).FillWidth().Height(1).Background(nightLine)
		}
		switch s.page {
		case "add":
			d.drawSettingsAdd(c)
		case "form":
			d.drawSettingsForm(c)
		case "misc":
			settingsNavigationPage(c, parent, "misc", 1).Children(func() { d.drawSettingsMisc(c) })
		default:
			settingsNavigationPage(c, parent, "accounts", 0).Children(func() { d.drawConfiguredAccounts(c) })
		}
	}
	if s.pending != nil {
		d.drawDiscardSettings(c)
	}
	if s.removeID != "" {
		d.drawRemoveAccount(c)
	}
}

func (d *desktop) settingsDestination(c *ui.Context, page, label string) {
	active := d.prefs.page == page
	button := ui.ButtonBase(c.Key(page)).Label(label).Padding(3, 6).Disabled(d.prefs.saving)
	size, color, hoverColor := float32(17), nightMuted, ui.Hex("#DCE4FF")
	if active {
		size, color, hoverColor = 25, nightText, ui.Hex("#EFF2FF")
		button.Current(ui.CurrentPage)
	}
	size = button.AnimateTo("font-size", size, settingsPageAnimation)
	button.Children(func() {
		title := ui.Text(c, label).FontSize(size).FontWeight(600).TextColor(color)
		if !d.prefs.saving && (button.Hovered() || button.FocusVisible()) {
			title.TextColor(hoverColor).TextShadow(0, 1, 3, ui.Hex("#0508148C"))
		}
	})
	if button.Clicked() && !active {
		d.goSettings(page)
	}
}

var addSettingsIcon = lineIcon(`<path d="M12 5v14M5 12h14"/>`)
var settingsIcon = lineIcon(`<path d="M4 7h8m4 0h4M4 17h2m4 0h10"/><circle cx="14" cy="7" r="2.5"/><circle cx="8" cy="17" r="2.5"/>`)

func (d *desktop) drawConfiguredAccounts(c *ui.Context) {
	s := &d.prefs
	if s.accountDrag.id != "" && c.Shortcut(0, ui.KeyEscape) {
		s.accountDrag = settingsAccountDragState{}
	}
	s.accountDrag.target = d.settingsAccountDropTarget()
	s.accountDrag.sourceIndex = slices.IndexFunc(s.doc.Accounts, func(a settingsAccount) bool { return a.ID == s.accountDrag.id })
	if s.accountDrag.rows == nil {
		s.accountDrag.rows = make(map[string]ui.Rect)
	}
	d.settingsScroll(c, "configured-accounts", 0, 0, func() {
		for _, group := range []struct {
			enabled bool
			title   string
		}{{true, "Monitoring"}, {false, "Paused"}} {
			count := 0
			for _, a := range s.doc.Accounts {
				if a.Enabled == group.enabled {
					count++
				}
			}
			if count == 0 {
				continue
			}
			ui.Row(c.Key(group.title)).FillWidth().Gap(24).Padding(12, 0).AlignItems(ui.Start).Children(func() {
				ui.Column(c).Width(184).Padding(8, 0, 0, 0).Gap(4).Children(func() {
					ui.Text(c, group.title).FontSize(17).FontWeight(600)
					noun := "accounts"
					if count == 1 {
						noun = "account"
					}
					ui.Textf(c, "%d %s", count, noun).FontSize(12).TextColor(nightMuted)
				})
				ui.Column(c).Grow(1).MinWidth(0).Children(func() {
					for index, a := range s.doc.Accounts {
						if a.Enabled != group.enabled {
							continue
						}
						d.drawSettingsAccountRow(c, index, a)
					}
				})
			})
		}
	})
	if drag := s.accountDrag; drag.active {
		ui.Overlay(c, func() {
			ui.Row(c.Key("account-drag-preview")).Label("Moving "+drag.label).Absolute().
				Left(0).Top(0).Size(drag.width, 40).Shrink(0).
				Translate(drag.x-drag.offset.X, drag.y-drag.offset.Y).
				Padding(0, 5).Background(nightSurface).Border(1, nightBlue).Radius(4).
				Shadow(0, 4, 12, 0, ui.Hex("#090B1570")).IgnoreInput(true).Children(func() {
				ui.Icon(c, settingsAccountGrip).Size(24, 14).TextColor(nightMuted)
				ui.Text(c, drag.label).FontSize(14).Grow(1).MinWidth(0).MaxLines(1)
				ui.Text(c, drag.provider).FontSize(13).TextColor(nightMuted)
				ui.Text(c, "›").Padding(0, 4).TextColor(nightMuted)
			})
		})
	}
}

func (d *desktop) drawSettingsAccountRow(c *ui.Context, index int, a settingsAccount) {
	s := &d.prefs
	label := a.Label
	if label == "" {
		label = a.ID
	}
	b := ui.ButtonBase(c.Key(a.ID)).Label("Edit "+label).FillWidth().Height(40).Padding(0, 5).Disabled(d.prefs.saving)
	if b.Hovered() || b.FocusVisible() {
		b.Background(nightSurface)
	}
	b.ContextMenu(func(m *ui.Menu) { d.settingsAccountMenu(m, index, a) })
	s.accountDrag.rows[a.ID] = b.Bounds()
	if s.accountDrag.id == a.ID {
		b.Opacity(0.3)
	}
	if s.accountDrag.active && s.accountDrag.target == a.ID {
		b.DrawOver(func(p *ui.Painter, r ui.Rect) {
			y := r.Y
			if s.accountDrag.sourceIndex < index {
				y += r.H - 2
			}
			p.Fill(ui.Rect{X: r.X, Y: y, W: r.W, H: 2}, nightBlue, 1)
		})
	}

	b.Children(func() {
		handle := ui.ButtonBase(c.Key("reorder")).Size(24, 30).Shrink(0).Label("Reorder " + label).
			Tooltip("Drag to reorder within " + map[bool]string{true: "Monitoring", false: "Paused"}[a.Enabled]).Disabled(d.prefs.saving)
		handle.Cursor(ui.CursorGrab)
		if s.accountDrag.id == a.ID {
			handle.Cursor(ui.CursorGrabbing)
		} else {
			// Captured pointer state can outlive Escape, even outside the handle.
			if _, _, over := handle.PointerPosition(); !over {
				handle.Cursor(ui.CursorDefault)
			}
		}
		handle.Children(func() { ui.Icon(c, settingsAccountGrip).Size(14, 14).TextColor(nightMuted) })
		var rowRef, handleRef ui.Handle
		b.Bind(&rowRef)
		handle.Bind(&handleRef)
		handle.HandleInput(func(ev ui.InputEvent) bool {
			return d.settingsAccountDragInput(a, rowRef.Bounds(c), handleRef.Bounds(c), ev)
		})
		ui.Text(c, label).FontSize(14).Grow(1).MinWidth(0).MaxLines(1)
		ui.Text(c, accountSettingsName(a.Provider)).FontSize(13).TextColor(nightMuted)
		ui.Text(c, "›").Padding(0, 4).TextColor(nightMuted)
	})
	if b.Clicked() {
		d.startAccountForm(a, true)
	}
	ui.Box(c).FillWidth().Height(1).Background(nightLine)
}

var settingsAccountGrip = lineIcon(`<circle cx="9" cy="6" r="1"/><circle cx="15" cy="6" r="1"/><circle cx="9" cy="12" r="1"/><circle cx="15" cy="12" r="1"/><circle cx="9" cy="18" r="1"/><circle cx="15" cy="18" r="1"/>`)

// Pointer capture belongs to the handle, while the preview is a non-interactive
// overlay. Saved account order changes only after a valid release.
type settingsAccountDragState struct {
	id, label, provider string
	target              string
	sourceIndex         int
	viewport            ui.Rect
	enabled, active     bool
	x, y, width         float32
	start, offset       ui.Point
	rows                map[string]ui.Rect
}

func (d *desktop) settingsAccountDropTarget() string {
	drag := &d.prefs.accountDrag
	v := drag.viewport
	if drag.x < v.X || drag.x >= v.X+v.W || drag.y < v.Y || drag.y >= v.Y+v.H {
		return ""
	}
	for _, account := range d.prefs.doc.Accounts {
		if account.ID == drag.id || account.Enabled != drag.enabled {
			continue
		}
		r := drag.rows[account.ID]
		if drag.x >= r.X && drag.x < r.X+r.W && drag.y >= r.Y && drag.y < r.Y+r.H {
			return account.ID
		}
	}
	return ""
}

func (d *desktop) settingsAccountDragInput(a settingsAccount, row, handle ui.Rect, ev ui.InputEvent) bool {
	s := &d.prefs
	drag := &s.accountDrag
	if ev.Button != 0 || s.saving {
		return false
	}
	x, y := handle.X+ev.X, handle.Y+ev.Y
	switch ev.Kind {
	case ui.InputPointerDown:
		label := a.Label
		if label == "" {
			label = a.ID
		}
		*drag = settingsAccountDragState{id: a.ID, label: label, provider: accountSettingsName(a.Provider), enabled: a.Enabled,
			x: x, y: y, width: row.W, start: ui.Point{X: x, Y: y}, offset: ui.Point{X: x - row.X, Y: y - row.Y}, rows: drag.rows, viewport: drag.viewport}
	case ui.InputPointerMove:
		if drag.id != a.ID {
			return false
		}
		drag.x, drag.y = x, y
		dx, dy := x-drag.start.X, y-drag.start.Y
		drag.active = drag.active || dx*dx+dy*dy >= 16
	case ui.InputPointerUp:
		if drag.id != a.ID {
			return false
		}
		drag.x, drag.y = x, y
		target, source, active := d.settingsAccountDropTarget(), drag.id, drag.active
		*drag = settingsAccountDragState{}
		if active && !ev.Canceled {
			if ids, changed := settingsAccountOrder(s.doc.Accounts, source, target); changed {
				d.applySettings(map[string]any{"op": "reorder_accounts", "ids": ids}, nil)
			}
		}
	default:
		return false
	}
	d.touchSettings()
	return true
}

// Move within the monitoring group, retaining the other group's global slots.
// Dropping on a row moves the source into that row's former group position.
func settingsAccountOrder(accounts []settingsAccount, source, target string) ([]string, bool) {
	from, to := -1, -1
	for i, account := range accounts {
		if account.ID == source {
			from = i
		}
		if account.ID == target {
			to = i
		}
	}
	if from < 0 || to < 0 || from == to || accounts[from].Enabled != accounts[to].Enabled {
		return nil, false
	}
	var slots []int
	var group []string
	groupFrom, groupTo := 0, 0
	ids := make([]string, len(accounts))
	for i, account := range accounts {
		ids[i] = account.ID
		if account.Enabled != accounts[from].Enabled {
			continue
		}
		if i == from {
			groupFrom = len(group)
		}
		if i == to {
			groupTo = len(group)
		}
		slots = append(slots, i)
		group = append(group, account.ID)
	}
	moved := group[groupFrom]
	group = slices.Delete(group, groupFrom, groupFrom+1)
	group = slices.Insert(group, groupTo, moved)
	for i, slot := range slots {
		ids[slot] = group[i]
	}
	return ids, true
}

func (d *desktop) settingsAccountMenu(m *ui.Menu, index int, a settingsAccount) {
	s := &d.prefs

	state := "Resume monitoring"
	if a.Enabled {
		state = "Pause monitoring"
	}
	if m.Item(state).Chosen() {
		d.applySettings(map[string]any{"op": "set_monitoring", "id": a.ID, "enabled": !a.Enabled}, nil)
	}
	m.Separator()
	for _, step := range []struct {
		label  string
		offset int
	}{{"Move up", -1}, {"Move down", 1}} {
		dest := index + step.offset
		for dest >= 0 && dest < len(s.doc.Accounts) && s.doc.Accounts[dest].Enabled != a.Enabled {
			dest += step.offset
		}
		if m.Item(step.label).Disabled(dest < 0 || dest >= len(s.doc.Accounts)).Chosen() {
			ids := make([]string, len(s.doc.Accounts))
			for i, v := range s.doc.Accounts {
				ids[i] = v.ID
			}
			ids[index], ids[dest] = ids[dest], ids[index]
			d.applySettings(map[string]any{"op": "reorder_accounts", "ids": ids}, nil)
		}
	}
	m.Separator()
	if m.Item("Remove account…").Chosen() {
		d.askRemoveAccount(a.ID)
	}
}

func settingsDialog(c *ui.Context, open *bool, width float32, title string, body, actions func()) ui.Element {
	windowWidth, windowHeight := c.Size()
	panelWidth := min(width, max(240, windowWidth-32))
	bodyHeight := max(80, windowHeight-90)
	return ui.DialogBase(c, open, func(backdrop, panel ui.Element) {
		backdrop.Background(ui.Hex("#090B159E"))
		panel.Label(title).Width(panelWidth).MaxWidth(panelWidth).MaxHeight(max(120, windowHeight-32)).
			Background(ui.Hex("#202231")).Border(1, ui.Hex("#525A7A")).Radius(8).
			Shadow(0, 10, 25, 0, ui.Hex("#090B147D")).Column()
		ui.Scroll(c.Key("dialog-body")).FillWidth().MaxHeight(bodyHeight).MinHeight(0).Children(func() {
			ui.Column(c).FillWidth().Padding(24).Gap(16).Children(func() {
				ui.Text(c, title).FontSize(20).FontWeight(600).LetterSpacing(-.4)
				body()
			})
		})
		ui.Box(c).FillWidth().Height(1).Shrink(0).Background(nightLine)
		ui.Row(c.Key("dialog-actions")).FillWidth().Shrink(0).Padding(12, 24).Gap(12).Justify(ui.End).AlignItems(ui.Center).Children(actions)
	})
}

func settingsDialogButton(c *ui.Context, label string, quiet, danger, disabled bool) bool {
	button := actionButton(c, label, 28, quiet, false, disabled).Padding(0, 10).Radius(6)
	ink := nightText
	if danger {
		fill := nightRed
		if button.Hovered() && !disabled {
			fill = ui.Hex("#FF91A5")
		}
		edge := fill
		if button.FocusVisible() {
			edge = ui.Hex("#A7BFFF")
		}
		button.Background(fill).Border(1, edge)
		ink = nightBG
	}
	button.Children(func() { ui.Text(c, label).FontSize(13).FontWeight(500).TextColor(ink) })
	return button.Clicked()
}

func (d *desktop) drawDiscardSettings(c *ui.Context) {
	s := &d.prefs
	open := true
	dialog := settingsDialog(c.Key("discard-draft"), &open, 500, "Discard unsaved changes?", func() {
		ui.Text(c, "Your edits will be discarded. The saved settings stay in place.").FontSize(13).TextColor(nightMuted)
	}, func() {
		if settingsDialogButton(c.Key("keep-editing"), "Keep editing", true, false, false) {
			s.pending = nil
		}
		if settingsDialogButton(c.Key("discard"), "Discard changes", false, false, false) {
			next := s.pending
			s.pending = nil
			if s.page == "form" && s.form.initialized {
				d.startAccountForm(s.form.original, s.form.editing)
			} else if s.page == "misc" {
				d.startSettingsMisc()
			}
			if next != nil {
				next()
			}
		}
	})
	if dialog.Dismissed() {
		s.pending = nil
	}
}

func (d *desktop) drawRemoveAccount(c *ui.Context) {
	s := &d.prefs
	idx := slices.IndexFunc(s.doc.Accounts, func(a settingsAccount) bool { return a.ID == s.removeID })
	if idx < 0 {
		s.removeID = ""
		return
	}
	a := s.doc.Accounts[idx]
	label := strings.TrimSpace(a.Label)
	if label == "" {
		label = a.ID
	}
	open := true
	dialog := settingsDialog(c.Key("remove-account"), &open, 500, "Remove "+label+"?", func() {
		ui.Text(c, "This account will leave Quorgi and stop monitoring.").FontSize(13).TextColor(nightMuted)
		ui.Row(c).FillWidth().Gap(14).AlignItems(ui.Start).Children(func() {
			ui.Text(c, "Account ID").Width(96).Shrink(0).FontSize(12).TextColor(nightMuted)
			ui.Text(c, a.ID).Grow(1).MinWidth(0).FontSize(12).Selectable()
		})
		if a.Credential.Name != "" {
			ui.Column(c).FillWidth().Gap(5).Children(func() {
				ui.Text(c, "Your credential source is kept.").FontSize(12).TextColor(nightMuted)
				ui.Text(c, a.Credential.Name).FillWidth().FontSize(12).Selectable()
			})
		}
		if s.problem != nil {
			ui.Text(c, s.problem.Error()).FontSize(12).TextColor(nightRed).MaxLines(3)
		}
	}, func() {
		if settingsDialogButton(c.Key("cancel-remove"), "Cancel", true, false, s.saving) {
			s.removeID = ""
		}
		if settingsDialogButton(c.Key("confirm-remove"), "Remove account", false, true, s.saving || s.conflict) {
			d.applySettings(map[string]any{"op": "remove_account", "id": a.ID}, func() { d.showSettingsPage("accounts") })
		}
	})
	if dialog.Dismissed() && !s.saving {
		s.removeID = ""
	}
}
