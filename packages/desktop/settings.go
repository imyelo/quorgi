package main

import (
	"os"
	"path/filepath"
	"runtime"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

func (d *desktop) openSettings() {
	d.selected, d.settings = "", true
	if d.fitWindow != nil {
		d.fitWindow()
	}
	if d.invalidate != nil {
		d.invalidate()
	}
}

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

func (d *desktop) drawSettings(c *ui.Context) {
	ui.Scroll(c.Key("settings-content")).FillWidth().Grow(1).Padding(12, 24).Children(func() {
		ui.Column(c).FillWidth().AlignItems(ui.Start).Gap(12).Children(func() {
			if quietIconButton(c.Key("settings-back"), "Back to all accounts", backIcon, 32, false, false, false) {
				d.selectAccount("")
			}
			ui.Text(c, "Settings").FontSize(25).FontWeight(600).Padding(18, 0)
			ui.Text(c, "Account configuration").FontSize(15).FontWeight(600)
			path := configFile()
			ui.Text(c, path).FontSize(13).TextColor(nightMuted).Selectable()
			ui.Row(c).Gap(8).Wrap().Children(func() {
				if toolbarButton(c.Key("open-config"), "Open config.toml", openFileIcon, false) {
					d.configError = mygo.Shell.OpenPath(path)
				}
				if toolbarButton(c.Key("settings-guide"), "Account setup guide", guideIcon, false) {
					c.OpenURL(setupGuideURL)
				}
			})
			if d.configError != nil {
				ui.Text(c, d.configError.Error()).FontSize(13).TextColor(nightAmber)
			}
		})
	})
}
