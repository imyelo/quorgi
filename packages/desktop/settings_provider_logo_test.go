package main

import (
	"image"
	"math"
	"testing"

	"github.com/egoist/mygo/ui"
)

func TestSettingsProviderLogosAppearBeforeBothEntryLabels(t *testing.T) {
	for _, provider := range accountSettingsProviders {
		t.Run(provider.id, func(t *testing.T) {
			// Exercise both real call sites, including providers without local discovery today.
			candidate := settingsCandidate{Provider: provider.id, Credential: settingsCredential{Kind: "file", Name: "/tmp/desktop.json"}, Options: map[string]string{"upstream": "test"}}
			d := &desktop{}
			d.prefs.sources = []settingsSource{{Provider: provider.id, Candidates: []settingsCandidate{candidate}}}
			view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsAdd(c) }, 1090, 620)
			data, err := settingsProviderArt.ReadFile("resources/provider-logos/" + provider.id + ".png")
			if err != nil {
				t.Fatal(err)
			}
			bitmap, err := ui.DecodeBitmap(data)
			if err != nil {
				t.Fatal(err)
			}
			// Render the asset independently of the production helper: an empty placeholder
			// or removing either call must fail, even if both columns change together.
			reference := ui.NewTester(func(c *ui.Context) { applyNight(c); ui.Image(c, bitmap).Size(24, 24) }, 24, 24).Image()
			choice, ok := view.Find("Set up " + provider.label)
			if !ok {
				t.Fatal("missing provider choice")
			}
			heading, ok := view.Find("On this device")
			if !ok {
				t.Fatal("missing local sources column")
			}
			action, ok := view.Find("Add " + settingsCandidateTitle(candidate))
			if !ok {
				t.Fatal("missing discovered source")
			}
			pixels := view.Image()
			for side, origin := range map[string][2]float32{
				"source":   {heading.X, action.Y + action.H/2 - 12},
				"provider": {choice.X, choice.Y + choice.H/2 - 12},
			} {
				if !settingsLogoPatchMatches(pixels, reference, int(math.Round(float64(origin[0]))), int(math.Round(float64(origin[1])))) {
					t.Errorf("%s entry is missing the 24×24 %s artwork before its text", side, provider.id)
				}
			}
		})
	}
}

// Compare only the small logo region, allowing a one-pixel layout rounding shift.
func settingsLogoPatchMatches(actual, expected *image.RGBA, x, y int) bool {
	for dy := -1; dy <= 1; dy++ {
		for dx := -1; dx <= 1; dx++ {
			matches, visible := 0, 0
			for py := range 24 {
				for px := range 24 {
					want := expected.RGBAAt(px, py)
					if want.A < 250 { // Transparent asset margins do not establish visibility.
						continue
					}
					visible++
					if actual.RGBAAt(x+dx+px, y+dy+py) == want {
						matches++
					}
				}
			}
			if visible > 24 && matches*100 >= visible*95 {
				return true
			}
		}
	}
	return false
}
