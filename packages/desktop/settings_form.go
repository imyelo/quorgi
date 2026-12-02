package main

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"io"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"regexp"
	"slices"
	"strings"
	"unicode"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

type settingsFormState struct {
	account, original settingsAccount
	initialized       bool
	editing           bool
	generation        uint64
	sourceKind        string
	credentialName    string
	credentialNames   map[string]string
	baseURL           string
	mode              string
	binary            string
	userID            string
	upstream          string
	submitted         bool
	errors            map[string]string
	loadingUpstreams  bool
	upstreamsURL      string
	upstreams         []string
	upstreamError     error
	pickingFile       bool
	signingIn         bool
	advancedOpen      bool
	loginAttempt      uint64
	loginOpenFailed   bool
	loginStatus       string
	loginError        error
	loginCancel       context.CancelFunc
}

func cloneSettingsOptions(options map[string]string) map[string]string {
	if options == nil {
		return nil
	}
	result := make(map[string]string, len(options))
	for key, value := range options {
		result[key] = value
	}
	return result
}

func copySettingsAccount(account settingsAccount) settingsAccount {
	account.Options = cloneSettingsOptions(account.Options)
	return account
}

func settingsAccountSlug(value string) string {
	var result strings.Builder
	separator := false
	for _, char := range strings.ToLower(value) {
		if char >= 'a' && char <= 'z' || char >= '0' && char <= '9' {
			if separator && result.Len() > 0 {
				result.WriteByte('-')
			}
			result.WriteRune(char)
			separator = false
		} else {
			separator = true
		}
	}
	return result.String()
}

func uniqueSettingsAccountID(suggestion, fallback string, accounts []settingsAccount) string {
	id := settingsAccountSlug(suggestion)
	if id == "" {
		id = settingsAccountSlug(fallback)
	}
	if id == "" {
		id = "account"
	}
	base := id
	for suffix := 2; slices.ContainsFunc(accounts, func(account settingsAccount) bool { return account.ID == id }); suffix++ {
		id = fmt.Sprintf("%s-%d", base, suffix)
	}
	return id
}

func settingsCredentialDefault(provider accountSettingsProvider, kind, id string) string {
	switch kind {
	case "env":
		return provider.environment
	case "keychain":
		return provider.keychain
	case "secret", "managed":
		return id
	case "file":
		home, _ := os.UserHomeDir()
		if provider.id == "codex" {
			root := os.Getenv("CODEX_HOME")
			if root == "" {
				root = filepath.Join(home, ".codex")
			}
			return filepath.Join(root, "auth.json")
		}
		if provider.id == "pen" {
			return filepath.Join(home, ".pencil", "session-desktop.json")
		}
	}
	return ""
}

// accountMode is the mode an account actually runs in, which is what the form shows.
//
// An Antigravity account with no `mode` runs the CLI: that is the adapter's default, so
// the form selects it rather than offering an "automatic" entry nobody asked for. Every
// other provider keeps its stored value, because theirs is not a default worth naming.
func accountMode(account settingsAccount) string {
	mode := account.Options["mode"]
	if account.Provider != "antigravity" {
		return mode
	}
	if strings.EqualFold(strings.TrimSpace(mode), "http") {
		return "http"
	}
	return "command"
}

func (d *desktop) resetAccountForm() {
	generation := d.prefs.form.generation + 1
	if d.prefs.form.loginCancel != nil {
		d.prefs.form.loginCancel()
	}
	d.prefs.form = settingsFormState{generation: generation}
}

func (d *desktop) startAccountForm(account settingsAccount, editing bool) {
	d.resetAccountForm()
	provider, known := accountSettingsDefinition(account.Provider)
	account = copySettingsAccount(account)
	if !editing && known {
		account.Enabled = true
		if account.ID == "" {
			account.ID = uniqueSettingsAccountID(account.Label, provider.id, d.prefs.doc.Accounts)
		}
		if account.Credential.Kind == "" {
			account.Credential.Kind = provider.kinds[0]
			account.Credential.Name = settingsCredentialDefault(provider, account.Credential.Kind, account.ID)
		}
		if account.Options == nil {
			account.Options = make(map[string]string)
		}
		if provider.id == "newapi" && account.Options["mode"] == "" {
			account.Options["mode"] = "account"
		}
		if provider.id == "antigravity" && account.Options["mode"] == "" {
			account.Options["mode"] = "command"
		}
		if provider.id == "magpie" && account.Options["base_url"] == "" {
			account.Options["base_url"] = provider.endpoint
		}
	}
	generation := d.prefs.form.generation
	d.prefs.form = settingsFormState{
		account: account, original: copySettingsAccount(account), initialized: true, editing: editing,
		generation: generation, sourceKind: account.Credential.Kind,
		credentialName: account.Credential.Name, credentialNames: map[string]string{account.Credential.Kind: account.Credential.Name},
		baseURL: account.Options["base_url"], mode: accountMode(account), binary: account.Options["binary"],
		userID: account.Options["user_id"], upstream: account.Options["upstream"],
	}
	d.prefs.page = "form"
	if !d.prefs.conflict {
		d.prefs.problem = nil
	}
	d.touchSettings()
}

func (f *settingsFormState) currentAccount() settingsAccount {
	account := copySettingsAccount(f.account)
	account.Credential = settingsCredential{Kind: f.sourceKind, Name: f.credentialName}
	if account.Credential.Kind == "none" {
		account.Credential.Name = ""
	}
	options := account.Options
	if options == nil {
		options = make(map[string]string)
	}
	set := func(key, value string) {
		original, existed := f.account.Options[key]
		if value == "" && (!existed || original != "") {
			delete(options, key)
		} else {
			options[key] = value
		}
	}
	set("base_url", f.baseURL)
	if account.Provider == "newapi" {
		set("mode", f.mode)
		if strings.ToLower(strings.TrimSpace(f.mode)) != "token" || strings.EqualFold(strings.TrimSpace(f.account.Options["mode"]), "token") {
			set("user_id", f.userID)
		} else {
			delete(options, "user_id")
		}
	}
	if account.Provider == "antigravity" {
		// Command mode is the default, so an account that never stated one stays
		// unstated: opening the form must not rewrite a line that says nothing new.
		if _, stated := f.original.Options["mode"]; stated || f.mode != "command" {
			set("mode", f.mode)
		}
		set("binary", f.binary)
	}
	if account.Provider == "magpie" {
		set("upstream", f.upstream)
	}
	if len(options) == 0 && f.account.Options == nil {
		options = nil
	}
	account.Options = options
	return account
}

func (d *desktop) accountFormDirty() bool {
	form := &d.prefs.form
	return form.initialized && !reflect.DeepEqual(form.original, form.currentAccount())
}

func (d *desktop) accountFormBackPage() string {
	if d.prefs.form.editing {
		return "accounts"
	}
	return "add"
}

var settingsAccountIDPattern = regexp.MustCompile(`^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$`)
var settingsEnvironmentPattern = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*$`)
var settingsSecretPattern = regexp.MustCompile(`^[A-Za-z0-9_-]+$`)

func validateSettingsAccount(account settingsAccount, editingID string, accounts []settingsAccount) map[string]string {
	problems := make(map[string]string)
	provider, known := accountSettingsDefinition(account.Provider)
	if !known {
		problems["provider"] = "This provider is unavailable in this build."
	}
	if editingID == "" && !settingsAccountIDPattern.MatchString(account.ID) {
		problems["id"] = "Use lowercase letters, digits and inner hyphens."
	}
	if editingID != "" && account.ID != editingID {
		problems["id"] = "The account ID stays fixed after creation."
	}
	for _, existing := range accounts {
		if existing.ID == account.ID && existing.ID != editingID {
			problems["id"] = "This account ID is already in use. Choose another."
		}
	}
	kind, name := account.Credential.Kind, account.Credential.Name
	if known && !slices.Contains(provider.kinds, kind) {
		problems["credential"] = "Choose a credential source supported by this provider."
	}
	if kind != "none" && strings.TrimSpace(name) == "" {
		problems["credential"] = "Enter the credential reference."
	} else {
		switch kind {
		case "env":
			if !settingsEnvironmentPattern.MatchString(name) {
				problems["credential"] = "Use an environment variable name, starting with a letter or underscore."
			}
		case "secret":
			if !settingsSecretPattern.MatchString(name) {
				problems["credential"] = "Use letters, digits, underscores or hyphens for the secret name."
			}
		case "file":
			if !filepath.IsAbs(name) {
				problems["credential"] = "Choose an absolute file path."
			}
		case "keychain":
			service, entry, ok := strings.Cut(name, "/")
			if !ok || strings.TrimSpace(service) == "" || strings.TrimSpace(entry) == "" {
				problems["credential"] = "Use a Keychain reference in service/account form."
			}
		case "managed":
			if strings.HasPrefix(name, ".") || strings.ContainsAny(name, "/\\") || strings.ContainsFunc(name, unicode.IsControl) {
				problems["credential"] = "Use one credential name, without a path."
			}
		case "none":
		default:
			problems["credential"] = "Choose a credential source."
		}
	}
	endpoint := account.Options["base_url"]
	if endpoint == "" && account.Provider == "newapi" {
		problems["base_url"] = "Enter the service URL."
	}
	if endpoint != "" {
		parsed, err := url.Parse(endpoint)
		if err != nil || parsed.Host == "" || (parsed.Scheme != "http" && parsed.Scheme != "https") {
			problems["base_url"] = "Enter an http:// or https:// URL."
		}
	}
	mode := strings.ToLower(strings.TrimSpace(account.Options["mode"]))
	if account.Provider == "newapi" && mode != "account" && mode != "token" && !(mode == "" && editingID != "") {
		problems["mode"] = "Choose account balance or API token quota."
	}
	if account.Provider == "antigravity" {
		if mode != "command" && mode != "http" && !(mode == "" && editingID != "") {
			problems["mode"] = "Choose command mode or HTTP mode."
		}
		if mode == "http" && kind == "none" {
			problems["credential"] = "HTTP mode reads the Keychain token; choose the Keychain credential, or let quorgi run the agy CLI instead."
		}
	}
	if account.Provider == "magpie" {
		parts := strings.Split(account.Options["upstream"], "/")
		if len(parts) != 2 || strings.TrimSpace(parts[0]) == "" || strings.TrimSpace(parts[1]) == "" || strings.ContainsAny(account.Options["upstream"], " \t\r\n") {
			problems["upstream"] = "Choose an upstream in provider/kind form."
		}
	}
	for _, existing := range accounts {
		if existing.ID != editingID && settingsSourceMatches(existing, settingsCandidate{Provider: account.Provider, Credential: account.Credential, Options: account.Options}) {
			problems["credential"] = "This source is already added. Manage it from Accounts."
		}
	}
	return problems
}

func settingsFormSection(c *ui.Context, title string, build func()) {
	width, _ := c.Size()
	if width < 800 {
		ui.Column(c).FillWidth().Gap(8).Padding(4, 0).Children(func() {
			ui.Text(c, title).FontSize(17).FontWeight(600)
			ui.Column(c).FillWidth().Children(build)
		})
		return
	}
	ui.Row(c).FillWidth().Gap(24).Padding(4, 0).AlignItems(ui.Start).Children(func() {
		ui.Text(c, title).FontSize(17).FontWeight(600).Width(184).Shrink(0).Padding(9, 0, 0, 0)
		ui.Column(c).FillWidth().Grow(1).MinWidth(0).Children(build)
	})
}

func settingsFormField(c *ui.Context, label string, value *string, placeholder, problem string, readOnly bool) ui.Element {
	var input ui.Element
	ui.Row(c).FillWidth().MinHeight(39).Gap(10).AlignItems(ui.Center).Children(func() {
		ui.Text(c, label).FontSize(13).TextColor(nightMuted).Width(128).Shrink(0)
		input = ui.TextInput(c, value).FillWidth().Grow(1).MinWidth(0).Height(30).FontSize(13).Label(label).
			Placeholder(placeholder).PlaceholderColor(nightPlaceholder).ReadOnly(readOnly).Error(problem)
	})
	if problem != "" {
		ui.Text(c, problem).FontSize(12).TextColor(nightRed).Padding(0, 0, 4, 138)
	}
	return input
}

var settingsCredentialLabels = map[string]string{
	"env": "Environment variable", "secret": "Secret reference", "file": "Credential file",
	"keychain": "OS Keychain", "managed": "Quorgi sign-in", "none": "No credential",
}

func (f *settingsFormState) title() string {
	if !f.editing {
		return "Connect " + accountSettingsName(f.account.Provider)
	}
	if f.original.Label != "" {
		return "Edit " + f.original.Label
	}
	return "Edit " + f.original.ID
}

func (d *desktop) drawSettingsForm(c *ui.Context) {
	form := &d.prefs.form
	if !form.initialized {
		ui.Text(c, "Choose an account or provider to continue.").TextColor(nightMuted)
		return
	}
	provider, known := accountSettingsDefinition(form.account.Provider)
	current := form.currentAccount()
	editingID := ""
	if form.editing {
		editingID = form.original.ID
	}
	if form.submitted {
		form.errors = validateSettingsAccount(current, editingID, d.prefs.doc.Accounts)
	}
	ui.Column(c.Key("settings-account-form")).Fill().MinHeight(0).Gap(13).Children(func() {
		ui.Row(c).FillWidth().Height(48).Shrink(0).Gap(12).AlignItems(ui.Center).Children(func() {
			if settingsBackButton(c.Key("form-back"), "Back to "+map[bool]string{true: "accounts", false: "add account"}[form.editing], d.prefs.saving) {
				d.goSettings(d.accountFormBackPage())
			}
			ui.Text(c, form.title()).FontSize(24).FontWeight(600).MaxLines(1).MinWidth(0)
			ui.Box(c).Grow(1)
			if accountSettingsButton(c.Key("form-cancel"), "Cancel", false, d.prefs.saving) {
				d.goSettings(d.accountFormBackPage())
			}
			saveLabel := "Add account"
			if form.editing {
				saveLabel = "Save changes"
			}
			if accountSettingsButton(c.Key("form-save"), saveLabel, true, d.prefs.saving || d.prefs.conflict || !known || form.signingIn) {
				d.saveSettingsAccount()
			}
		})
		overviewDivider(c)
		d.settingsScroll(c, "account-form-scroll", 13, 0, func() {
			settingsFormSection(c.Key("identity"), "Account", func() {
				settingsFormField(c.Key("id"), "Account ID", &form.account.ID, "account-id", form.errors["id"], form.editing)
				settingsFormField(c.Key("label"), "Display name", &form.account.Label, form.account.ID, "", false)
				ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
					ui.Text(c, "Provider").FontSize(13).TextColor(nightMuted).Width(128).Shrink(0)
					ui.Text(c, provider.label).FontSize(13)
				})
				if form.editing || provider.id == "newapi" || provider.id == "magpie" {
					ui.Row(c).FillWidth().MinHeight(39).Gap(10).AlignItems(ui.Center).Children(func() {
						ui.Text(c, "Monitoring").FontSize(13).TextColor(nightMuted).Width(128).Shrink(0)
						ui.Switch(c, &form.account.Enabled).Label("Monitor account")
						copy := "When on, refresh and show in Overview after adding."
						if form.editing {
							copy = "Paused accounts skip refreshes and stay out of Overview."
						}
						ui.Text(c, copy).FontSize(11).TextColor(nightMuted).Grow(1).MinWidth(0).MaxLines(2)
					})
				}
			})
			overviewDivider(c)
			settingsFormSection(c.Key("credential"), "Credential", func() { d.drawSettingsCredential(c, provider) })
			overviewDivider(c)
			connection := func() {
				label := "Base URL"
				if provider.id == "magpie" {
					label = "Service URL"
				}
				settingsFormField(c.Key("base-url"), label, &form.baseURL, provider.endpoint, form.errors["base_url"], false)
				if provider.id == "minimax" {
					ui.Text(c, "Leave blank to use MiniMax’s default endpoint and fallback.").FontSize(12).TextColor(nightMuted).Padding(2, 0, 4, 138)
				}
				if provider.id == "newapi" {
					d.drawSettingsNewAPI(c)
				}
			}
			footer := func(remove bool) {
				ui.Row(c.Key("account-footer")).FillWidth().Height(34).Gap(12).AlignItems(ui.Center).Children(func() {
					if d.accountFormDirty() {
						ui.Text(c, "Unsaved changes").FontSize(12).TextColor(nightMuted)
					}
					ui.Box(c).Grow(1)
					if remove && accountSettingsButton(c.Key("remove-account"), "Remove account…", false, d.prefs.saving) {
						d.askRemoveAccount(form.original.ID)
					}
				})
			}
			optionalConnection := known && provider.id != "newapi" && provider.id != "antigravity"
			if provider.id == "newapi" {
				settingsFormSection(c.Key("options"), "Connection", connection)
			}
			if provider.id == "antigravity" {
				settingsFormSection(c.Key("quota-source"), "Quota source", func() { d.drawSettingsAntigravity(c) })
			}
			if provider.id == "magpie" {
				settingsFormSection(c.Key("upstream"), "Upstream", func() { d.drawSettingsMagpie(c) })
			}
			if optionalConnection || form.editing {
				ui.Column(c.Key("advanced")).FillWidth().Gap(8).Children(func() {
					disclosure := ui.CollapsibleBase(c, &form.advancedOpen)
					disclosure.Trigger.FillWidth().Height(40).Gap(8).AlignItems(ui.Center).Label("Advanced settings").Disabled(d.prefs.saving).Children(func() {
						ui.Icon(c, accountSettingsNextIcon).Size(14, 14).TextColor(nightMuted).Rotate(90 * disclosure.Progress())
						ui.Text(c, "Advanced settings").FontSize(14).FontWeight(500)
					})
					if panel := disclosure.Panel(func() {
						if optionalConnection {
							settingsFormSection(c.Key("options"), "Connection", connection)
						}
						if form.editing {
							overviewDivider(c)
							footer(true)
						}
					}); panel.Valid() {
						panel.FillWidth().Gap(13)
					}
				})
			}
			if !form.editing || !form.advancedOpen {
				footer(false)
			}
			if !known {
				ui.Text(c, "This provider is unavailable in this build.").FontSize(13).TextColor(nightAmber)
			}
		})
	})
}

func (d *desktop) drawSettingsCredential(c *ui.Context, provider accountSettingsProvider) {
	form := &d.prefs.form
	// Keep unknown existing references visible until the person chooses a supported source.
	oldKind := form.sourceKind
	var choices ui.SelectParts[string]
	ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
		ui.Text(c, "Source").FontSize(13).TextColor(nightMuted).Width(128).Shrink(0)
		choices = ui.SelectBase[string](c.Key("credential-kind"), &form.sourceKind)
		choices.Trigger.FillWidth().Grow(1).MinWidth(0).Height(30).Padding(0, 10).Radius(5).Background(nightSurface).Border(1, nightLine).Label("Credential source").Disabled(form.signingIn).Children(func() {
			selected := settingsCredentialLabels[form.sourceKind]
			if selected == "" {
				selected = form.sourceKind
			}
			ui.Text(c, selected).FontSize(13).Grow(1).MaxLines(1)
			ui.Icon(c, accountSettingsDownIcon).Size(14, 14).TextColor(nightMuted)
		})
	})
	choices.Popup(func(panel ui.Element) {
		panel.Background(nightSurface).Border(1, nightLine).Radius(5).Padding(4)
		for _, kind := range provider.kinds {
			item := choices.Item(kind).Padding(6, 10).Label(settingsCredentialLabels[kind])
			if item.Highlighted() {
				item.Background(ui.Hex("#394B70"))
			}
			item.Children(func() { ui.Text(c, settingsCredentialLabels[kind]).FontSize(13) })
		}
	})
	if choices.Trigger.Changed() {
		form.credentialNames[oldKind] = form.credentialName
		name, exists := form.credentialNames[form.sourceKind]
		if !exists {
			name = settingsCredentialDefault(provider, form.sourceKind, form.account.ID)
		}
		form.credentialName = name
	}
	if form.sourceKind == "none" {
		ui.Text(c, "This service supplies its upstream credentials.").FontSize(12).TextColor(nightMuted).Padding(4, 0, 4, 138)
		return
	}
	fieldLabel, placeholder := "Credential reference", ""
	switch form.sourceKind {
	case "env":
		fieldLabel, placeholder = "Variable name", provider.environment
	case "secret":
		fieldLabel, placeholder = "Secret name", "Entry in secrets.toml"
	case "file":
		fieldLabel, placeholder = "File", "Absolute credential path"
	case "keychain":
		fieldLabel, placeholder = "Keychain entry", provider.keychain
	case "managed":
		fieldLabel, placeholder = "Credential name", form.account.ID
	}
	if form.sourceKind == "file" {
		ui.Row(c).FillWidth().Gap(8).AlignItems(ui.Center).Children(func() {
			ui.Column(c).FillWidth().Grow(1).MinWidth(0).Children(func() {
				settingsFormField(c.Key("credential-reference"), fieldLabel, &form.credentialName, placeholder, form.errors["credential"], form.signingIn)
			})
			if accountSettingsButton(c.Key("browse-credential"), "Browse…", false, form.pickingFile || d.prefs.saving) {
				d.chooseSettingsCredentialFile()
			}
		})
	} else {
		settingsFormField(c.Key("credential-reference"), fieldLabel, &form.credentialName, placeholder, form.errors["credential"], form.signingIn)
	}
	if form.sourceKind == "managed" {
		d.drawSettingsManagedLogin(c)
	}
}

var accountSettingsDownIcon = lineIcon(`<path d="m6 9 6 6 6-6"/>`)

func (d *desktop) drawSettingsNewAPI(c *ui.Context) {
	form := &d.prefs.form
	var choices ui.SelectParts[string]
	ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
		ui.Text(c, "Mode").FontSize(13).TextColor(nightMuted).Width(128).Shrink(0)
		choices = ui.SelectBase[string](c.Key("newapi-mode"), &form.mode)
		choices.Trigger.FillWidth().Grow(1).Height(30).Padding(0, 10).Radius(5).Background(nightSurface).Border(1, nightLine).Label("New API mode").Error(form.errors["mode"]).Children(func() {
			label := "Account balance"
			if form.mode == "" {
				label = "Automatic (existing configuration)"
			} else if strings.EqualFold(strings.TrimSpace(form.mode), "token") {
				label = "API token quota"
			}
			ui.Text(c, label).FontSize(13).Grow(1)
			ui.Icon(c, accountSettingsDownIcon).Size(14, 14).TextColor(nightMuted)
		})
	})
	choices.Popup(func(panel ui.Element) {
		panel.Background(nightSurface).Border(1, nightLine).Radius(5).Padding(4)
		options := []struct{ value, label string }{{"account", "Account balance"}, {"token", "API token quota"}}
		if form.editing && form.original.Options["mode"] == "" {
			options = append(options, struct{ value, label string }{"", "Automatic (existing configuration)"})
		}
		for _, option := range options {
			item := choices.Item(option.value).Padding(6, 10).Label(option.label)
			if item.Highlighted() {
				item.Background(ui.Hex("#394B70"))
			}
			item.Children(func() { ui.Text(c, option.label).FontSize(13) })
		}
	})
	if !strings.EqualFold(strings.TrimSpace(form.mode), "token") {
		settingsFormField(c.Key("newapi-user-id"), "User ID (optional)", &form.userID, "", "", false)
	}
}

// drawSettingsAntigravity asks where Antigravity's numbers come from.
//
// Two modes with nothing in common but the account: command mode runs the `agy` CLI,
// which owns its own sign-in, so it needs no credential and takes an optional path to the
// program; HTTP mode asks the AI Code service with the Keychain token and needs a host.
// Only the field the chosen mode uses is drawn, because a Base URL in command mode is a
// setting nothing reads.
func (d *desktop) drawSettingsAntigravity(c *ui.Context) {
	form := &d.prefs.form
	provider, _ := accountSettingsDefinition(form.account.Provider)

	var choices ui.SelectParts[string]
	ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
		ui.Text(c, "Read from").FontSize(13).TextColor(nightMuted).Width(128).Shrink(0)
		choices = ui.SelectBase[string](c.Key("antigravity-mode"), &form.mode)
		choices.Trigger.FillWidth().Grow(1).Height(30).Padding(0, 10).Radius(5).Background(nightSurface).Border(1, nightLine).Label("Antigravity mode").Error(form.errors["mode"]).Children(func() {
			label := "Ask agy"
			if strings.EqualFold(strings.TrimSpace(form.mode), "http") {
				label = "Ask Google directly"
			}
			ui.Text(c, label).FontSize(13).Grow(1)
			ui.Icon(c, accountSettingsDownIcon).Size(14, 14).TextColor(nightMuted)
		})
	})
	choices.Popup(func(panel ui.Element) {
		panel.Background(nightSurface).Border(1, nightLine).Radius(5).Padding(4)
		options := []struct{ value, label string }{
			{"command", "Ask agy"},
			{"http", "Ask Google directly"},
		}
		for _, option := range options {
			item := choices.Item(option.value).Padding(6, 10).Label(option.label)
			if item.Highlighted() {
				item.Background(ui.Hex("#394B70"))
			}
			item.Children(func() { ui.Text(c, option.label).FontSize(13) })
		}
	})

	if strings.EqualFold(strings.TrimSpace(form.mode), "http") {
		settingsFormField(c.Key("antigravity-base-url"), "Service URL", &form.baseURL, provider.endpoint, form.errors["base_url"], false)
		ui.Text(c, "Faster, but it tells Google it is agy — which is why it is not the default.").FontSize(12).TextColor(nightMuted).MaxLines(2).Padding(2, 0, 4, 138)
		return
	}

	settingsFormField(c.Key("antigravity-binary"), "Program", &form.binary, "agy", "", false)
	ui.Text(c, "Leave empty to use agy from your PATH; it is already signed in.").FontSize(12).TextColor(nightMuted).MaxLines(2).Padding(2, 0, 4, 138)
}

func (d *desktop) drawSettingsMagpie(c *ui.Context) {
	form := &d.prefs.form
	settingsFormField(c.Key("magpie-upstream"), "Upstream", &form.upstream, "provider/kind", form.errors["upstream"], false)
	ui.Row(c).FillWidth().Gap(8).Padding(3, 0, 3, 138).AlignItems(ui.Center).Children(func() {
		label := "Load upstreams"
		if form.loadingUpstreams {
			label = "Loading…"
		}
		if accountSettingsButton(c.Key("load-magpie-upstreams"), label, false, form.loadingUpstreams || d.prefs.saving) {
			d.loadSettingsUpstreams()
		}
		if form.upstreamError != nil {
			ui.Text(c, form.upstreamError.Error()).FontSize(12).TextColor(nightAmber).MaxLines(3).Grow(1)
		}
	})
	endpoint := form.baseURL
	if endpoint == "" {
		endpoint = "http://127.0.0.1:3425"
	}
	if form.upstreamsURL == endpoint && len(form.upstreams) > 0 {
		ui.Column(c).FillWidth().Padding(3, 0, 3, 138).Children(func() {
			for _, upstream := range form.upstreams {
				if accountSettingsButton(c.Key("upstream-"+upstream), upstream, false, d.prefs.saving) {
					form.upstream = upstream
				}
			}
		})
	}
}

func (d *desktop) loadSettingsUpstreams() {
	form := &d.prefs.form
	if form.loadingUpstreams {
		return
	}
	endpoint := form.baseURL
	if endpoint == "" {
		endpoint = "http://127.0.0.1:3425"
	}
	parsed, err := url.Parse(endpoint)
	if err != nil || parsed.Host == "" || (parsed.Scheme != "http" && parsed.Scheme != "https") {
		form.upstreamError = errors.New("Enter an http:// or https:// service URL first.")
		return
	}
	generation := form.generation
	form.loadingUpstreams, form.upstreamError = true, nil
	var upstreams []string
	d.settingsTask(func(ctx context.Context) error {
		sources, err := discoverSettingsSources(ctx, endpoint)
		if err != nil {
			return err
		}
		for _, source := range sources {
			if source.Provider != "magpie" {
				continue
			}
			if source.Status == "unavailable" {
				return fmt.Errorf("Magpie is unavailable: %s", source.Note)
			}
			for _, candidate := range source.Candidates {
				upstream := candidate.Options["upstream"]
				if upstream != "" && !slices.Contains(upstreams, upstream) {
					upstreams = append(upstreams, upstream)
				}
			}
		}
		return nil
	}, func(err error) {
		if d.prefs.form.generation != generation {
			return
		}
		form := &d.prefs.form
		form.loadingUpstreams, form.upstreamError = false, err
		if err == nil {
			form.upstreamsURL, form.upstreams = endpoint, upstreams
			if len(upstreams) == 0 {
				form.upstreamError = errors.New("This service returned no upstreams.")
			}
		}
	})
}

func (d *desktop) chooseSettingsCredentialFile() {
	form := &d.prefs.form
	if form.pickingFile {
		return
	}
	generation, path := form.generation, form.credentialName
	parent := mygo.FocusedWindow()
	form.pickingFile = true
	var selected string
	d.settingsTask(func(context.Context) error {
		paths, err := mygo.Dialog.Open(mygo.OpenDialogOptions{Parent: parent, Title: "Choose credential file", DefaultPath: path, ShowHiddenFiles: true})
		if err == nil && len(paths) > 0 {
			selected = paths[0]
		}
		return err
	}, func(err error) {
		if d.prefs.form.generation != generation {
			return
		}
		d.prefs.form.pickingFile = false
		if err != nil {
			d.prefs.problem = err
		} else if selected != "" {
			d.prefs.form.credentialName = selected
		}
	})
}

func (d *desktop) drawSettingsManagedLogin(c *ui.Context) {
	form := &d.prefs.form
	ui.Column(c).FillWidth().Gap(7).Padding(6, 0, 6, 138).Children(func() {
		canLogin := form.editing && !d.accountFormDirty() && form.original.Credential.Kind == "managed" && form.original.Credential.Name == form.credentialName
		if !canLogin && !form.signingIn {
			ui.Text(c, "Save this managed credential reference, then open the account to sign in.").FontSize(12).TextColor(nightMuted)
			return
		}
		ui.Row(c).FillWidth().Gap(8).AlignItems(ui.Center).Children(func() {
			label := "Sign in…"
			if form.signingIn {
				label = "Waiting for approval…"
			}
			if accountSettingsButton(c.Key("managed-sign-in"), label, false, form.signingIn || d.prefs.saving) {
				d.startSettingsManagedLogin()
			}
			if form.signingIn && accountSettingsButton(c.Key("cancel-sign-in"), "Cancel sign-in", false, false) && form.loginCancel != nil {
				form.loginCancel()
			}
		})
		if form.loginStatus != "" {
			ui.Text(c, form.loginStatus).FontSize(12).TextColor(nightMuted)
		}
		if form.loginError != nil {
			ui.Text(c, form.loginError.Error()).FontSize(12).TextColor(nightAmber).MaxLines(4)
		}
	})
}

func settingsLoginURL(line string) string {
	parsed, err := url.Parse(strings.TrimSpace(line))
	if err != nil || parsed.Host == "" || parsed.User != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") {
		return ""
	}
	return parsed.String()
}

// The opener is replaceable in tests; authorization URLs never enter view state.
var settingsAuthorizationOpener = mygo.Shell.OpenExternal

func (d *desktop) startSettingsManagedLogin() {
	form := &d.prefs.form
	if form.signingIn || !form.editing || d.accountFormDirty() || form.original.Credential.Kind != "managed" {
		return
	}
	parent := d.ctx
	if parent == nil {
		parent = context.Background()
	}
	ctx, cancel := context.WithCancel(parent)
	generation, id := form.generation, form.original.ID
	form.loginAttempt++
	attempt := form.loginAttempt
	form.signingIn, form.loginCancel, form.loginError, form.loginOpenFailed = true, cancel, nil, false
	form.loginStatus = "Requesting authorization…"
	d.settingsTask(func(session context.Context) error {
		stop := context.AfterFunc(session, cancel)
		defer stop()
		defer cancel()
		command := exec.CommandContext(ctx, cliBinary(), "auth", "login", id)
		stdout, err := command.StdoutPipe()
		if err != nil {
			return err
		}
		command.Stderr = io.Discard
		if err := command.Start(); err != nil {
			return err
		}
		scanner := bufio.NewScanner(stdout)
		queuedBrowser := false
		for scanner.Scan() {
			link := settingsLoginURL(scanner.Text())
			if link == "" || queuedBrowser {
				continue
			}
			queuedBrowser = true
			d.update(func() {
				if d.prefs.ctx != session || session.Err() != nil || ctx.Err() != nil || d.prefs.form.generation != generation || d.prefs.form.loginAttempt != attempt {
					return
				}
				d.prefs.form.loginStatus = "Opening your browser for authorization…"
				d.settingsTask(func(context.Context) error {
					if ctx.Err() != nil {
						return ctx.Err()
					}
					return settingsAuthorizationOpener(link)
				}, func(err error) {
					if d.prefs.form.generation != generation || d.prefs.form.loginAttempt != attempt || !d.prefs.form.signingIn {
						return
					}
					if err != nil {
						d.prefs.form.loginOpenFailed = true
						d.prefs.form.loginStatus = ""
						d.prefs.form.loginError = errors.New("Could not open your browser. Try signing in again.")
						cancel()
					} else {
						d.prefs.form.loginStatus = "Approve access in your browser, then return here."
					}
				})
				d.touchSettings()
			})
		}
		scanError := scanner.Err()
		if scanError != nil {
			_ = command.Process.Kill()
		}
		err = command.Wait()
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if scanError != nil {
			return scanError
		}
		if err != nil {
			return errors.New("Sign-in did not complete. Try again.")
		}
		return nil
	}, func(err error) {
		if d.prefs.form.generation != generation || d.prefs.form.loginAttempt != attempt {
			return
		}
		form := &d.prefs.form
		form.signingIn, form.loginCancel = false, nil
		if form.loginOpenFailed {
			return
		}
		if errors.Is(err, context.Canceled) {
			form.loginStatus, form.loginError = "Sign-in canceled.", nil
		} else if err != nil {
			form.loginStatus, form.loginError = "", err
		} else {
			form.loginStatus, form.loginError = "Signed in. You can refresh this account.", nil
		}
	})
}

func (d *desktop) saveSettingsAccount() {
	form := &d.prefs.form
	if !form.initialized || d.prefs.saving || form.signingIn {
		return
	}
	account := form.currentAccount()
	editingID := ""
	if form.editing {
		editingID = form.original.ID
	}
	form.submitted = true
	form.errors = validateSettingsAccount(account, editingID, d.prefs.doc.Accounts)
	if len(form.errors) > 0 {
		if form.errors["base_url"] != "" || form.errors["mode"] != "" || form.errors["user_id"] != "" {
			form.advancedOpen = true
		}
		d.touchSettings()
		return
	}
	op := "add_account"
	if form.editing {
		op = "edit_account"
	}
	d.applySettings(map[string]any{"op": op, "account": account}, func() {
		d.showSettingsPage("accounts")
	})
}
