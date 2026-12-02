package main

import (
	"embed"
	"encoding/json"
	"fmt"
	"path/filepath"
	"slices"
	"strings"
	"sync"

	"github.com/egoist/mygo/ui"
)

// Exported at 3× from the 24-point Provider logo component in gui.pen.
//
//go:embed resources/provider-logos/*.png
var settingsProviderArt embed.FS

var settingsProviderLogos = sync.OnceValue(func() map[string]*ui.Bitmap {
	logos := make(map[string]*ui.Bitmap, len(accountSettingsProviders))
	for _, provider := range accountSettingsProviders {
		data, err := settingsProviderArt.ReadFile("resources/provider-logos/" + provider.id + ".png")
		if err == nil {
			logos[provider.id], _ = ui.DecodeBitmap(data)
		}
	}
	return logos
})

func drawSettingsProviderLogo(c *ui.Context, provider string) {
	if logo := settingsProviderLogos()[provider]; logo != nil {
		ui.Image(c, logo).Size(24, 24).Shrink(0).AccessHidden(true)
	} else {
		ui.Box(c).Size(24, 24).Shrink(0)
	}
}

var accountSettingsProviders = []accountSettingsProvider{
	{id: "opencode-go", label: "OpenCode Go", kinds: []string{"env", "secret", "file"}, environment: "OPENCODE_GO_TOKEN", endpoint: "https://opencode.ai/zen/go"},
	{id: "deepseek", label: "DeepSeek", kinds: []string{"env", "secret", "file"}, environment: "DEEPSEEK_API_KEY", endpoint: "https://api.deepseek.com"},
	{id: "zai", label: "GLM (Z.ai)", kinds: []string{"env", "secret", "file"}, environment: "ZAI_API_KEY", endpoint: "https://api.z.ai"},
	{id: "minimax", label: "MiniMax", kinds: []string{"env", "secret", "file"}, environment: "MINIMAX_API_KEY", endpoint: "https://api.minimax.io"},
	{id: "qianwen", label: "Qianwen", kinds: []string{"keychain", "file", "managed"}, keychain: "qianwen-cli/cli_credentials", endpoint: "https://cli.qianwenai.com"},
	{id: "newapi", label: "New API", kinds: []string{"env", "secret", "file"}, environment: "RELAY_API_TOKEN"},
	{id: "codex", label: "Codex", kinds: []string{"file"}, endpoint: "https://chatgpt.com/backend-api"},
	{id: "antigravity", label: "Antigravity", kinds: []string{"none", "keychain"}, keychain: "gemini/antigravity", endpoint: "https://daily-cloudcode-pa.googleapis.com"},
	{id: "pen", label: "Pen", kinds: []string{"file"}, endpoint: "https://api.pen.dev"},
	{id: "magpie", label: "Magpie", kinds: []string{"none"}, endpoint: "http://127.0.0.1:3425"},
}

type accountSettingsProvider struct {
	id, label, environment, keychain, endpoint string
	kinds                                      []string
}

func accountSettingsDefinition(id string) (accountSettingsProvider, bool) {
	for _, provider := range accountSettingsProviders {
		if provider.id == id {
			return provider, true
		}
	}
	return accountSettingsProvider{id: id, label: providerName(id)}, false
}

func accountSettingsName(id string) string {
	provider, _ := accountSettingsDefinition(id)
	return provider.label
}

func sortSettingsSources(sources []settingsSource) {
	order := []string{"codex", "antigravity", "pen", "magpie"}
	priority := func(provider string) int {
		if index := slices.Index(order, provider); index >= 0 {
			return index
		}
		return len(order)
	}
	slices.SortStableFunc(sources, func(a, b settingsSource) int {
		return priority(a.Provider) - priority(b.Provider)
	})
}

func settingsCandidateKey(candidate settingsCandidate) string {
	identity, _ := json.Marshal(struct {
		Provider   string
		Credential settingsCredential
		Options    map[string]string
	}{candidate.Provider, candidate.Credential, candidate.Options})
	return string(identity)
}

func settingsSourceMatches(account settingsAccount, candidate settingsCandidate) bool {
	if account.Provider != candidate.Provider || account.Credential.Kind != candidate.Credential.Kind {
		return false
	}
	if account.Credential.Kind == "file" {
		if filepath.Clean(account.Credential.Name) != filepath.Clean(candidate.Credential.Name) {
			return false
		}
	} else if account.Credential.Name != candidate.Credential.Name {
		return false
	}
	for key, value := range candidate.Options {
		existing := account.Options[key]
		if key == "base_url" {
			if existing == "" {
				provider, _ := accountSettingsDefinition(account.Provider)
				existing = provider.endpoint
			}
			if strings.TrimRight(existing, "/") == strings.TrimRight(value, "/") {
				continue
			}
		}
		if existing != value {
			return false
		}
	}
	return true
}

func configuredSettingsCandidate(candidate settingsCandidate, accounts []settingsAccount) bool {
	for _, account := range accounts {
		if candidate.CoveredBy != "" && account.ID == candidate.CoveredBy || settingsSourceMatches(account, candidate) {
			return true
		}
	}
	return false
}

func settingsCandidateAction(candidate settingsCandidate, accounts []settingsAccount, access, checking bool, accessError error) string {
	if configuredSettingsCandidate(candidate, accounts) {
		return "Added"
	}
	if checking {
		return "Checking…"
	}
	if candidate.Credential.Kind == "keychain" && !access {
		if accessError != nil {
			return "Retry"
		}
		return "Check access"
	}
	return "Add"
}

func settingsCandidateTitle(candidate settingsCandidate) string {
	switch candidate.Provider {
	case "codex":
		return "Codex CLI"
	case "pen":
		if strings.Contains(filepath.Base(candidate.Credential.Name), "desktop") {
			return "Pen · Desktop session"
		}
		return "Pen · CLI session"
	case "magpie":
		return "Magpie · " + candidate.Options["upstream"]
	default:
		return accountSettingsName(candidate.Provider)
	}
}

func settingsCandidateDetail(candidate settingsCandidate) string {
	switch candidate.Credential.Kind {
	case "file":
		return candidate.Credential.Name
	case "keychain":
		return "Keychain · " + candidate.Credential.Name
	default:
		if candidate.Provider == "magpie" {
			url := candidate.Options["base_url"]
			if url == "" {
				url = "http://127.0.0.1:3425"
			}
			return url
		}
		if candidate.Provider == "antigravity" {
			return "Runs the agy CLI"
		}
		return candidate.Source
	}
}

func accountSettingsButton(c *ui.Context, label string, primary, disabled bool, accessible ...string) bool {
	button := actionButton(c, label, 28, false, false, disabled).Padding(0, 10)
	if len(accessible) > 0 {
		button.Label(accessible[0])
	}
	if primary && !disabled && !button.Hovered() && !button.Pressed() {
		button.Background(nightBlue).Border(1, nightBlue)
	}
	button.Children(func() {
		color := nightText
		if primary && !disabled && !button.Hovered() && !button.Pressed() {
			color = nightBG
		}
		ui.Text(c, label).FontSize(12).TextColor(color)
	})
	return button.Clicked()
}

func settingsScanButton(c *ui.Context, scanning, saving bool) bool {
	label := "Scan again"
	if scanning {
		label = "Scanning…"
	}
	button := actionButton(c, label, 28, false, false, scanning || saving).Padding(0, 8).Gap(6).DimDisabled(false)
	button.Children(func() {
		drawRefreshIcon(c, 14, nightMuted, scanning)
		ui.Text(c, label).FontSize(12).TextColor(nightMuted)
	})
	return button.Clicked()
}

func (d *desktop) drawSettingsAdd(c *ui.Context) {
	const scanResultID = "settings-scan-result"
	if d.prefs.reportScanResult && !d.prefs.scanning {
		d.prefs.reportScanResult = false
		title := "Couldn’t scan local sources"
		if d.prefs.scanErr == nil {
			count := 0
			for _, source := range d.prefs.sources {
				count += len(source.Candidates)
			}
			title = fmt.Sprintf("Scan complete · %d local sources found", count)
			if count == 1 {
				title = "Scan complete · 1 local source found"
			}
		}
		c.AddToast(ui.Toast{ID: scanResultID, Title: title})
	}
	width, _ := c.Size()
	gap := float32(40)
	if width < 850 {
		gap = 20
	}
	ui.Column(c.Key("settings-add-content")).Fill().MinHeight(0).Gap(13).Children(func() {
		ui.Row(c).FillWidth().Height(48).Shrink(0).Gap(12).AlignItems(ui.Center).Children(func() {
			backLabel := "Back to accounts"
			if len(d.prefs.doc.Accounts) == 0 {
				backLabel = "Back to Overview"
			}
			if settingsBackButton(c.Key("add-back"), backLabel, d.prefs.saving) {
				d.finishSettingsAdd()
			}
			ui.Text(c, "Add account").FontSize(24).FontWeight(600)
		})
		overviewDivider(c)
		ui.Row(c).FillWidth().Grow(1).MinHeight(0).Gap(gap).AlignItems(ui.Start).Children(func() {
			ui.Column(c.Key("local-sources")).FillWidth().FillHeight().Grow(1).MinWidth(0).MinHeight(0).Gap(10).Children(func() {
				ui.Row(c).FillWidth().Height(32).Shrink(0).Gap(8).AlignItems(ui.Center).Children(func() {
					ui.Text(c, "On this device").FontSize(17).FontWeight(600)
					ui.Box(c).Grow(1)
					if settingsScanButton(c.Key("scan-sources"), d.prefs.scanning, d.prefs.saving) {
						c.CloseToast(scanResultID)
						d.scanSettings(true)
					}
				})
				d.settingsScroll(c, "source-list", 0, 12, func() { d.drawSettingsSources(c) })
			})
			ui.Column(c.Key("provider-choices")).FillWidth().FillHeight().Grow(1).MinWidth(0).MinHeight(0).Gap(10).Children(func() {
				ui.Row(c).FillWidth().Height(32).Shrink(0).AlignItems(ui.Center).Children(func() {
					ui.Text(c, "Choose a provider").FontSize(17).FontWeight(600)
				})
				d.settingsScroll(c, "provider-list", 0, 12, func() {
					for _, provider := range accountSettingsProviders {
						choice := ui.Row(c.Key("choose-" + provider.id)).FillWidth().Height(35).Shrink(0).Gap(12).AlignItems(ui.Center).
							Role(ui.RoleButton).Focusable().Label("Set up " + provider.label).Disabled(d.prefs.saving)
						if choice.Hovered() || choice.FocusVisible() {
							choice.Background(ui.Hex("#24283B"))
						}
						choice.Children(func() {
							drawSettingsProviderLogo(c, provider.id)
							ui.Text(c, provider.label).FontSize(14).FontWeight(500).Grow(1).MinWidth(0).MaxLines(1)
							ui.Icon(c, accountSettingsNextIcon).Size(14, 14).TextColor(nightMuted)
						})
						if choice.Clicked() {
							d.startAccountForm(settingsAccount{Provider: provider.id}, false)
						}
						overviewDivider(c)
					}
				})
			})
		})
	})
}

var accountSettingsNextIcon = lineIcon(`<path d="m9 6 6 6-6 6"/>`)
var accountSettingsAddedIcon = lineIcon(`<path d="m5 12 4 4L19 6"/>`)

func (d *desktop) finishSettingsAdd() {
	page := "accounts"
	if len(d.prefs.doc.Accounts) == 0 {
		page = "overview"
	}
	d.goSettings(page)
}

func (d *desktop) drawSettingsSources(c *ui.Context) {
	count := 0
	titles := make(map[string]int)
	for _, source := range d.prefs.sources {
		for _, candidate := range source.Candidates {
			titles[settingsCandidateTitle(candidate)]++
		}
	}
	for _, source := range d.prefs.sources {
		for _, candidate := range source.Candidates {
			count++
			d.drawSettingsSource(c.Key(settingsCandidateKey(candidate)), candidate, titles[settingsCandidateTitle(candidate)] > 1)
			overviewDivider(c)
		}
	}
	if d.prefs.scanErr != nil {
		ui.Text(c, "Couldn’t scan local sources").FontSize(14).FontWeight(500).Padding(12, 0, 4, 0)
		ui.Text(c, d.prefs.scanErr.Error()).FontSize(12).TextColor(nightAmber).MaxLines(4).Selectable()
	} else if count == 0 {
		label := "No local sources found"
		if d.prefs.scanning {
			label = "Looking for local sources…"
		}
		ui.Text(c, label).FontSize(14).Padding(18, 0, 6, 0)
		if !d.prefs.scanning {
			ui.Text(c, "Sign in to a supported CLI, then scan again.").FontSize(12).TextColor(nightMuted)
		}
	}
	for _, source := range d.prefs.sources {
		if source.Status == "unavailable" && source.Note != "" {
			ui.Text(c, accountSettingsName(source.Provider)+" · "+source.Note).FontSize(12).TextColor(nightMuted).Padding(10, 0, 0, 0).MaxLines(3)
		}
	}
}

func (d *desktop) drawSettingsSource(c *ui.Context, candidate settingsCandidate, ambiguousTitle bool) {
	provider := candidate.Provider
	label := settingsCandidateAction(candidate, d.prefs.doc.Accounts, d.prefs.access[provider], d.prefs.checking[provider], d.prefs.accessErrors[provider])
	title := settingsCandidateTitle(candidate)
	actionName := label + " " + title
	if ambiguousTitle {
		actionName += " from " + settingsCandidateDetail(candidate)
	}
	ui.Row(c).FillWidth().MinHeight(55).Padding(5, 0).Gap(12).AlignItems(ui.Center).Children(func() {
		drawSettingsProviderLogo(c, provider)
		ui.Column(c).Grow(1).MinWidth(0).Gap(3).Children(func() {
			ui.Text(c, title).FontSize(14).FontWeight(500).MaxLines(1)
			detail := settingsCandidateDetail(candidate)
			if candidate.Credential.Kind == "keychain" && label != "Added" {
				switch label {
				case "Retry":
					detail = "Keychain access failed. Allow access and retry."
				case "Check access":
					detail = "CLI found · Keychain access not checked"
				case "Add":
					detail = "Keychain access available"
				}
			}
			ui.Text(c, detail).FontSize(11).TextColor(nightMuted).MaxLines(2).Tooltip(settingsCandidateDetail(candidate))
		})
		ui.Row(c).Shrink(0).Justify(ui.End).AlignItems(ui.Center).Gap(5).Children(func() {
			if label == "Added" {
				ui.Icon(c, accountSettingsAddedIcon).Size(13, 13).TextColor(nightMuted)
				ui.Text(c, "Added").FontSize(12).TextColor(nightMuted).Description(title + " already added")
				return
			}
			if accountSettingsButton(c.Key("source-action"), label, false, d.prefs.saving || label == "Checking…", actionName) {
				if candidate.Credential.Kind == "keychain" && !d.prefs.access[provider] {
					d.checkSource(provider)
				} else {
					d.addSettingsCandidate(candidate)
				}
			}
		})
	})
}

func (d *desktop) addSettingsCandidate(candidate settingsCandidate) {
	if d.prefs.saving || configuredSettingsCandidate(candidate, d.prefs.doc.Accounts) {
		return
	}
	if candidate.Credential.Kind == "keychain" && !d.prefs.access[candidate.Provider] {
		return
	}
	id := uniqueSettingsAccountID(candidate.SuggestedID, candidate.Provider, d.prefs.doc.Accounts)
	account := settingsAccount{ID: id, Provider: candidate.Provider, Label: settingsCandidateTitle(candidate), Enabled: true,
		Credential: candidate.Credential, Options: cloneSettingsOptions(candidate.Options)}
	d.applySettings(map[string]any{"op": "add_account", "account": account}, func() {
		d.showSettingsPage("add")
	})
}
