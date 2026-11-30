package main

import (
	"encoding/json"
	"errors"
	"log"
	"os"
	"path/filepath"
	"time"

	"github.com/egoist/mygo"
)

type widgetPreferences struct {
	Width    int         `json:"width,omitempty"`
	Height   int         `json:"height,omitempty"`
	Position *mygo.Point `json:"position,omitempty"`
}

func widgetPreferencesFile() string {
	return filepath.Join(filepath.Dir(configFile()), "desktop-widget.json")
}

func (m *menuBar) loadPreferences() {
	data, err := os.ReadFile(m.preferencesPath)
	if err != nil {
		if !errors.Is(err, os.ErrNotExist) {
			log.Printf("Read widget preferences: %v", err)
		}
		return
	}
	var state widgetPreferences
	if err := json.Unmarshal(data, &state); err != nil {
		log.Printf("Read widget preferences: %v", err)
		return
	}
	if state.Width >= widgetMinWidth && state.Height >= widgetMinHeight {
		m.manualSize = manualWidgetSize(state.Width, state.Height)
	}
	m.position = state.Position
}

func (m *menuBar) savePreferences() {
	if m.saveTimer != nil {
		m.saveTimer.Stop()
		m.saveTimer = nil
	}
	if m.preferencesPath == "" || m.manualSize.Width == 0 && m.position == nil {
		return
	}
	state := widgetPreferences{Width: m.manualSize.Width, Height: m.manualSize.Height, Position: m.position}
	data, err := json.MarshalIndent(state, "", "  ")
	if err != nil {
		log.Printf("Save widget preferences: %v", err)
		return
	}
	if err := writeWidgetPreferences(m.preferencesPath, data); err != nil {
		log.Printf("Save widget preferences: %v", err)
	}
}

func writeWidgetPreferences(path string, data []byte) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	file, err := os.CreateTemp(filepath.Dir(path), ".desktop-widget-*")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	if _, err = file.Write(data); err != nil {
		file.Close()
		return err
	}
	if err = file.Close(); err != nil {
		return err
	}
	return os.Rename(file.Name(), path)
}

// Coalesce native drag events so moving the widget does not write on every frame.
func (m *menuBar) scheduleSave() {
	if m.preferencesPath == "" {
		return
	}
	if m.saveTimer != nil {
		m.saveTimer.Stop()
	}
	m.saveTimer = time.AfterFunc(300*time.Millisecond, func() {
		mygo.RunOnMain(m.savePreferences)
	})
}

func (m *menuBar) watchWidgetGeometry(window *mygo.Window) {
	lastX, lastY := window.Position()
	window.OnShow(func() { lastX, lastY = window.Position() })
	rememberMove := func() {
		x, y := window.Position()
		if x == lastX && y == lastY {
			return
		}
		lastX, lastY = x, y
		if !m.positioning && window.IsVisible() {
			m.position = &mygo.Point{X: x, Y: y}
			m.scheduleSave()
		}
	}
	window.OnMove(rememberMove)
	onNativeWidgetResize(window, func() {
		// Resizing from the left or top can move the origin without an OnMove.
		rememberMove()
		m.rememberResizedWidget(window.ContentSize())
	})
}

// AppKit has already resized the visible widget. Reapplying SetSize here
// would move a tray flyout back to its anchor in the middle of the drag.
func (m *menuBar) rememberResizedWidget(width, height int) {
	if m.positioning || (width == m.width && height == m.height) {
		return
	}
	m.width, m.height = width, height
	m.manualSize = manualWidgetSize(width, height)
	m.scheduleSave()
}

func (m *menuBar) restorePosition(window *mygo.Window) {
	m.placePosition(window, m.position)
}

func (m *menuBar) placePosition(window *mygo.Window, position *mygo.Point) {
	if position == nil {
		return
	}
	bounds := mygo.Rectangle{X: position.X, Y: position.Y, Width: m.width, Height: m.height}
	work := mygo.Screen.DisplayMatching(bounds).WorkArea
	bounds = widgetBoundsInWorkArea(bounds, work)
	positioning := m.positioning
	m.positioning = true
	window.SetPosition(bounds.X, bounds.Y)
	m.positioning = positioning
}

func widgetBoundsInWorkArea(bounds, work mygo.Rectangle) mygo.Rectangle {
	if work.Width <= 0 || work.Height <= 0 {
		return bounds
	}
	bounds.Width = min(bounds.Width, work.Width)
	bounds.Height = min(bounds.Height, work.Height)
	bounds.X = max(work.X, min(bounds.X, work.X+work.Width-bounds.Width))
	bounds.Y = max(work.Y, min(bounds.Y, work.Y+work.Height-bounds.Height))
	return bounds
}

func (m *menuBar) limitSize(width, height int) (int, int) {
	if m.tray == nil {
		return width, height
	}
	anchor := m.tray.Bounds()
	if m.position != nil {
		anchor = mygo.Rectangle{X: m.position.X, Y: m.position.Y, Width: width, Height: height}
	}
	work := mygo.Screen.DisplayMatching(anchor).WorkArea
	if work.Width > 0 && work.Height > 0 {
		width, height = min(width, work.Width), min(height, max(1, work.Height-12))
	}
	return width, height
}
