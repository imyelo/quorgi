package main

import (
	"errors"
	"fmt"
	"slices"
	"testing"

	"github.com/egoist/mygo/ui"
)

func TestSettingsAddKeepsManualProvidersBesideLocalSources(t *testing.T) {
	for _, width := range []int{1090, 660} {
		t.Run(fmt.Sprintf("%dpx", width), func(t *testing.T) {
			d := &desktop{}
			d.prefs.page = "add"
			for index := range 12 {
				d.prefs.sources = append(d.prefs.sources, settingsSource{Provider: "pen", Candidates: []settingsCandidate{{Provider: "pen", Source: "file", SuggestedID: "pen", Credential: settingsCredential{Kind: "file", Name: fmt.Sprintf("/tmp/session-%d.json", index)}}}})
			}
			view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsAdd(c) }, width, 560)
			for _, name := range []string{"On this device", "Choose a provider", "Set up OpenCode Go", "Set up DeepSeek"} {
				bounds, found := view.Find(name)
				if !found || bounds.X < 0 || bounds.Y < 0 || bounds.X+bounds.W > float32(width) || bounds.Y+bounds.H > 560 {
					t.Fatalf("%q is outside the first screen: %+v", name, bounds)
				}
			}
			previousY := float32(-1)
			for _, name := range []string{"OpenCode Go", "DeepSeek", "GLM (Z.ai)", "MiniMax", "Qianwen", "New API", "Codex", "Antigravity", "Pen", "Magpie"} {
				bounds, found := view.Find("Set up " + name)
				if !found {
					t.Fatalf("missing direct provider entry %s", name)
				}
				if bounds.Y <= previousY {
					t.Errorf("provider %s is out of order at y=%v after y=%v", name, bounds.Y, previousY)
				}
				previousY = bounds.Y
			}
			if err := view.Click("Set up GLM (Z.ai)"); err != nil {
				t.Fatal(err)
			}
			if d.prefs.page != "form" || d.prefs.form.account.Provider != "zai" {
				t.Fatal("GLM did not open its provider form directly")
			}
		})
	}
}

func TestSettingsSourcesFollowLocalProviderPriority(t *testing.T) {
	sources := []settingsSource{
		{Provider: "qianwen", Candidates: []settingsCandidate{{SuggestedID: "qianwen"}}},
		{Provider: "magpie", Candidates: []settingsCandidate{{SuggestedID: "magpie-first"}, {SuggestedID: "magpie-second"}}},
		{Provider: "pen", Candidates: []settingsCandidate{{SuggestedID: "pen-first"}}},
		{Provider: "antigravity", Candidates: []settingsCandidate{{SuggestedID: "antigravity"}}},
		{Provider: "codex", Candidates: []settingsCandidate{{SuggestedID: "codex-first"}}},
		{Provider: "pen", Candidates: []settingsCandidate{{SuggestedID: "pen-second"}}},
		{Provider: "codex", Candidates: []settingsCandidate{{SuggestedID: "codex-second"}}},
	}
	sortSettingsSources(sources)
	var got []string
	for _, source := range sources {
		for _, candidate := range source.Candidates {
			got = append(got, candidate.SuggestedID)
		}
	}
	want := []string{"codex-first", "codex-second", "antigravity", "pen-first", "pen-second", "magpie-first", "magpie-second", "qianwen"}
	if !slices.Equal(got, want) {
		t.Fatalf("local source order = %v, want %v", got, want)
	}
}

func TestSettingsSourceActionDoesNotResumeOrDuplicatePausedAccounts(t *testing.T) {
	file := settingsCandidate{Provider: "pen", Credential: settingsCredential{Kind: "file", Name: "/tmp/desktop.json"}}
	paused := settingsAccount{ID: "paused", Provider: "pen", Credential: file.Credential, Enabled: false}
	if got := settingsCandidateAction(file, []settingsAccount{paused}, false, false, nil); got != "Added" {
		t.Fatalf("paused source action = %q", got)
	}
	magpie := settingsCandidate{Provider: "magpie", Credential: settingsCredential{Kind: "none"}, Options: map[string]string{"base_url": "http://127.0.0.1:3425/", "upstream": "zai/plan"}}
	existing := settingsAccount{ID: "local", Provider: "magpie", Enabled: false, Credential: magpie.Credential, Options: map[string]string{"upstream": "zai/plan"}}
	if !configuredSettingsCandidate(magpie, []settingsAccount{existing}) {
		t.Fatal("the default service URL did not match the configured upstream")
	}
	other := magpie
	other.Options = map[string]string{"base_url": "http://127.0.0.1:3425", "upstream": "deepseek/balance"}
	if configuredSettingsCandidate(other, []settingsAccount{existing}) {
		t.Fatal("a distinct upstream was treated as already added")
	}
	keychain := settingsCandidate{Provider: "qianwen", Credential: settingsCredential{Kind: "keychain", Name: "qianwen-cli/cli_credentials"}}
	for _, test := range []struct {
		access, checking bool
		err              error
		want             string
	}{{want: "Check access"}, {checking: true, want: "Checking…"}, {err: errors.New("denied"), want: "Retry"}, {access: true, want: "Add"}} {
		if got := settingsCandidateAction(keychain, nil, test.access, test.checking, test.err); got != test.want {
			t.Errorf("keychain action = %q, want %q", got, test.want)
		}
	}
}

func TestSettingsAddedSourceHasNoMutationControl(t *testing.T) {
	candidate := settingsCandidate{Provider: "pen", Credential: settingsCredential{Kind: "file", Name: "/tmp/session-desktop.json"}}
	d := &desktop{}
	d.prefs.doc.Accounts = []settingsAccount{{ID: "pen", Provider: "pen", Credential: candidate.Credential}}
	view := ui.NewTester(func(c *ui.Context) { d.drawSettingsSource(c, candidate, false) }, 450, 80)
	if _, found := view.AccessByRole(ui.RoleButton, "Add Pen · Desktop session"); found {
		t.Fatal("an existing source still offers Add")
	}
	if !view.HasText("Added") {
		t.Fatal("the paused existing source is missing its read-only status")
	}
	if d.prefs.doc.Accounts[0].Enabled {
		t.Fatal("drawing the source resumed its account")
	}
}

func TestSettingsAddWheelScrollsOnlyThePointedColumn(t *testing.T) {
	for _, width := range []int{1090, 660} {
		t.Run(fmt.Sprintf("%dpx", width), func(t *testing.T) {
			d := &desktop{settings: true, loaded: true}
			d.prefs.page = "add"
			d.prefs.doc.Revision = "fixture"
			d.prefs.checking = make(map[string]bool)
			d.prefs.accessErrors = make(map[string]error)
			for index := range 24 {
				d.prefs.sources = append(d.prefs.sources, settingsSource{Provider: "codex", Candidates: []settingsCandidate{{
					Provider: "codex", SuggestedID: fmt.Sprintf("codex-%d", index),
					Credential: settingsCredential{Kind: "file", Name: fmt.Sprintf("/tmp/auth-%02d.json", index)},
				}}})
			}
			d.prefs.sources = append(d.prefs.sources, settingsSource{Provider: "qianwen", Candidates: []settingsCandidate{{
				Provider: "qianwen", SuggestedID: "qianwen-last", Credential: settingsCredential{Kind: "keychain", Name: "test/last"},
			}}})
			view := ui.NewTester(d.view, width, 300)
			find := func(name string) ui.Rect {
				t.Helper()
				bounds, found := view.Find(name)
				if !found {
					t.Fatalf("missing %q", name)
				}
				return bounds
			}
			localHeading := find("On this device")
			providerHeading := find("Choose a provider")
			firstProvider := find("Set up OpenCode Go")
			firstSource := find("/tmp/auth-00.json")
			lastBeforeScroll, found := view.AccessByRole(ui.RoleButton, "Set up Magpie")
			if found && !lastBeforeScroll.Offscreen && lastBeforeScroll.Bounds.Y+lastBeforeScroll.Bounds.H <= 300 {
				t.Fatal("the provider fixture must overflow its viewport")
			}
			// These points stay inside the two viewports. They never follow a row.
			localX, providerX, wheelY := float32(width)/4, float32(width)*3/4, firstProvider.Y+firstProvider.H/2
			view.Scroll(localX, wheelY, 0, 400)
			view.Frame()
			if after, found := view.Find("/tmp/auth-00.json"); found && after.Y >= firstSource.Y {
				t.Fatalf("wheel over the source viewport did not move its content: before=%+v after=%+v", firstSource, after)
			}
			if after := find("Set up OpenCode Go"); after != firstProvider {
				t.Fatalf("scrolling sources moved the provider column: before=%+v after=%+v", firstProvider, after)
			}
			if find("On this device") != localHeading || find("Choose a provider") != providerHeading {
				t.Fatal("scrolling sources moved a column heading")
			}
			view.Scroll(localX, wheelY, 0, 10000)
			view.Frame()
			lastSource, found := view.AccessByRole(ui.RoleButton, "Check access Qianwen")
			if !found || lastSource.Offscreen || lastSource.Bounds.Y < localHeading.Y+localHeading.H || lastSource.Bounds.Y+lastSource.Bounds.H > 300 {
				t.Fatalf("the final source cannot be reached: %+v", lastSource)
			}
			if err := view.Click("Check access Qianwen"); err != nil {
				t.Fatalf("the final source is not clickable: %v", err)
			}
			if !d.prefs.checking["qianwen"] {
				t.Fatal("the final source action did not run")
			}
			localAfterClick := find("Checking… Qianwen")
			view.Scroll(providerX, wheelY, 0, 10000)
			view.Frame()
			if after := find("Checking… Qianwen"); after.Y != localAfterClick.Y {
				t.Fatalf("scrolling providers moved the source column: before=%+v after=%+v", localAfterClick, after)
			}
			if find("On this device") != localHeading || find("Choose a provider") != providerHeading {
				t.Fatal("scrolling providers moved a column heading")
			}
			lastProvider, found := view.AccessByRole(ui.RoleButton, "Set up Magpie")
			if !found || lastProvider.Offscreen || lastProvider.Bounds.Y < providerHeading.Y+providerHeading.H || lastProvider.Bounds.Y+lastProvider.Bounds.H > 300 {
				t.Fatalf("the final provider cannot be reached: %+v", lastProvider)
			}
			if err := view.Click("Set up Magpie"); err != nil {
				t.Fatalf("the final provider is not clickable: %v", err)
			}
			if d.prefs.page != "form" || d.prefs.form.account.Provider != "magpie" {
				t.Fatal("the final provider did not open its form")
			}
		})
	}
}
