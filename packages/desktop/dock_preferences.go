package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"

	"github.com/egoist/mygo"
)

type dockPreferences struct {
	HideDockIcon bool `json:"hide_dock_icon"`
}

func dockPreferencesFile() string {
	return filepath.Join(filepath.Dir(configFile()), "desktop-dock.json")
}

// Set the launch policy before App.Run so a hidden icon never flashes in the Dock.
func (d *desktop) restoreDock() {
	d.dock = &dockPreferences{}
	data, err := os.ReadFile(dockPreferencesFile())
	var prefs dockPreferences
	if err == nil {
		err = json.Unmarshal(data, &prefs)
	}
	if err != nil {
		if !errors.Is(err, os.ErrNotExist) {
			log.Printf("Read Dock preferences: %v", err)
		}
		return
	}
	d.applyDock(prefs)
}

func (d *desktop) applyDock(prefs dockPreferences) {
	*d.dock = prefs
	if prefs.HideDockIcon {
		mygo.App.Dock.Hide()
	} else {
		mygo.App.Dock.Show()
	}
}

func (d *desktop) saveDock() {
	prefs := dockPreferences{HideDockIcon: d.prefs.misc.hideDockIcon}
	d.prefs.saving = true
	d.prefs.problem = nil
	d.settingsTask(func(context.Context) error {
		return writeDesktopPreferences(dockPreferencesFile(), prefs)
	}, func(err error) {
		d.prefs.saving = false
		if err != nil {
			d.prefs.problem = fmt.Errorf("Could not save Dock preference: %w", err)
			return
		}
		d.applyDock(prefs)
	})
}
