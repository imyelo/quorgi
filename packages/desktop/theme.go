package main

import (
	"time"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

const windowMaterial = mygo.VibrancyHUD

// The desktop window and the menu-bar panel share the Tokyo Night palette.
var (
	nightBG      = ui.Hex("#1A1B26")
	nightSurface = ui.Hex("#292E42")
	nightText    = ui.Hex("#C0CAF5")
	nightMuted   = ui.Hex("#A9B1D6")
	nightLine    = ui.Hex("#3B4261")
	nightBlue    = ui.Hex("#7AA2F7")
	nightAmber   = ui.Hex("#E0AF68")
	nightRed     = ui.Hex("#F7768E")
)

var nightTheme = func() *ui.Theme {
	t := ui.DarkTheme().WithAccent(nightBlue)
	t.Background, t.Surface, t.Border = nightBG, nightSurface, nightLine
	t.Text, t.TextMuted = nightText, nightMuted
	t.SurfaceHover, t.SurfacePressed = ui.Hex("#343B54"), ui.Hex("#394B70")
	t.Warning, t.Danger = nightAmber, nightRed
	t.Font = "Inter, sans-serif"
	return t
}()

func applyNight(c *ui.Context) {
	c.SetTheme(nightTheme.WithPreferences(c.Preferences()))
}

func windowBackground(c *ui.Context) ui.Color {
	c.Root().Background(ui.Transparent)
	if c.Vibrancy() && !c.Preferences().ReduceTransparency {
		return nightBG.Alpha(0.4)
	}
	return nightBG
}

func lineIcon(paths string) *ui.SVG {
	return ui.MustParseSVG([]byte(`<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">` + paths + `</svg>`))
}

var (
	refreshIcon         = lineIcon(`<path d="M3 12a9 9 0 0 1 9-9c2.7 0 4.9 1 6.7 2.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-9 9c-2.7 0-4.9-1-6.7-2.7L3 16M8 16H3v5"/>`)
	spinningRefreshIcon = ui.MustParseSVG([]byte(`<svg xmlns="http://www.w3.org/2000/svg" width="28" height="28" viewBox="0 0 27.5 27.5" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 13.75a9 9 0 0 1 15.364-6.364l2.636 2.636v-5m0 5h-5M22.75 13.75a9 9 0 0 1-15.364 6.364L4.75 17.478v5m0-5h5"/></svg>`))
	backIcon            = lineIcon(`<path d="m15 18-6-6 6-6"/>`)
	openFileIcon        = lineIcon(`<path d="M14 3H5v18h14V9zM14 3v6h5"/>`)
	guideIcon           = lineIcon(`<path d="M3 4.5c3.5-1.3 6.3-.8 9 1.2 2.7-2 5.5-2.5 9-1.2v15c-3.5-1.3-6.3-.8-9 1.2-2.7-2-5.5-2.5-9-1.2zM12 5.7v15"/>`)
)

// Standard and quiet controls share their keyboard, pointer and disabled states.
func actionButton(c *ui.Context, label string, height float32, quiet, active, disabled bool) ui.Element {
	fill, stroke := nightSurface, nightLine
	if quiet {
		fill, stroke = ui.Transparent, ui.Transparent
		if active {
			fill = ui.Hex("#293550")
		}
	}
	radius := float32(9)
	if height <= 22 {
		radius = 5
	}
	button := ui.ButtonBase(c).Height(height).Radius(radius).Label(label).Disabled(disabled).DimDisabled(false)
	switch {
	case disabled:
		button.Opacity(.42)
	case button.Pressed():
		if quiet {
			fill = ui.Hex("#394B70")
		} else {
			fill, stroke = ui.Hex("#22283B"), ui.Hex("#7384A9")
		}
	case button.FocusVisible():
		stroke = ui.Hex("#A7BFFF")
	case button.Hovered():
		if quiet {
			fill = nightSurface
		} else {
			fill, stroke = ui.Hex("#343C55"), ui.Hex("#596487")
		}
	}
	return button.Background(fill).Border(1, stroke)
}

// Match the design shader's one-second rotation without a separate render loop.
func drawRefreshIcon(c *ui.Context, size float32, color ui.Color, busy bool) {
	glyph := refreshIcon
	if busy {
		glyph = spinningRefreshIcon
	}
	icon := ui.Icon(c, glyph).Size(size, size)
	start := ui.Local(icon, "spin-start", func() time.Time { return time.Time{} })
	if !busy {
		*start = time.Time{}
		icon.TextColor(color)
		return
	}
	icon.TextColor(ui.Hex("#777E94"))
	if c.Preferences().ReduceMotion || c.WindowHidden() {
		return
	}
	if start.IsZero() {
		*start = c.Now()
	}
	elapsed := c.Now().Sub(*start) % time.Second
	icon.Rotate(float32(elapsed) / float32(time.Second) * 360)
	c.After(time.Second / 60)
}

func iconButton(c *ui.Context, label string, icon *ui.SVG, disabled bool) bool {
	button := actionButton(c, label, 32, false, false, disabled).Width(32).Tooltip(label)
	button.Children(func() {
		if icon == refreshIcon {
			button.Opacity(1)
			drawRefreshIcon(c, 16, nightMuted, disabled)
		} else {
			ui.Icon(c, icon).Size(16, 16).TextColor(nightMuted)
		}
	})
	return button.Clicked()
}

func quietIconButton(c *ui.Context, label string, icon *ui.SVG, size float32, active, disabled, busy bool) bool {
	button := actionButton(c, label, size, true, active, disabled || busy).Width(size).Tooltip(label)
	button.Children(func() {
		if icon == refreshIcon {
			if busy {
				button.Opacity(1)
			}
			drawRefreshIcon(c, 14, nightMuted, busy)
			return
		}
		color := nightMuted
		if active {
			color = nightBlue
		}
		ui.Icon(c, icon).Size(14, 14).TextColor(color)
	})
	return button.Clicked()
}

func toolbarButton(c *ui.Context, label string, icon *ui.SVG, disabled bool) bool {
	button := actionButton(c, label, 27, false, false, disabled).Padding(0, 12).Gap(6)
	button.Children(func() {
		ui.Icon(c, icon).Size(13, 13).TextColor(nightMuted)
		ui.Text(c, label).FontSize(12).FontWeight(500).TextColor(nightText)
	})
	return button.Clicked()
}
