package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestSettingsFormPreservesExistingOptionsAndStableIdentity(t *testing.T) {
	original := settingsAccount{ID: "relay", Provider: "newapi", Label: "Relay", Enabled: true,
		Credential: settingsCredential{Kind: "secret", Name: "relay"},
		Options:    map[string]string{"base_url": "https://relay.example.com", "user_id": "42", "future_option": "preserve"}}
	d := &desktop{}
	d.prefs.doc.Accounts = []settingsAccount{original}
	d.startAccountForm(original, true)
	if d.accountFormDirty() || !reflect.DeepEqual(d.prefs.form.currentAccount(), original) {
		t.Fatal("opening a legacy account changed its implicit New API mode or saved options")
	}
	d.prefs.form.account.Label = "Relay work"
	d.prefs.form.baseURL = "https://other.example.com"
	if !d.accountFormDirty() || original.Label != "Relay" || original.Options["base_url"] != "https://relay.example.com" {
		t.Fatal("the draft changed the stored account before saving")
	}
	current := d.prefs.form.currentAccount()
	if current.ID != original.ID || current.Options["future_option"] != "preserve" || current.Options["user_id"] != "42" {
		t.Fatalf("existing settings were lost: %+v", current)
	}
	if problems := validateSettingsAccount(current, original.ID, d.prefs.doc.Accounts); len(problems) != 0 {
		t.Fatalf("a supported legacy account cannot be edited: %v", problems)
	}
	d.prefs.form.mode = "token"
	if _, retained := d.prefs.form.currentAccount().Options["user_id"]; retained {
		t.Fatal("token mode retained the account-only user ID")
	}
	d.resetAccountForm()
	if d.accountFormDirty() || d.prefs.form.initialized {
		t.Fatal("discarding the form left a dirty draft")
	}
}

func TestSettingsFormNativeInputsAndCredentialSwitchKeepDrafts(t *testing.T) {
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "minimax"}, false)
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsForm(c) }, 1090, 560)
	if _, present := view.AccessByRole(ui.RoleSwitch, "Monitor account"); present {
		t.Fatal("new MiniMax setup contains a management-only monitoring control")
	}
	fill := func(label, value string) {
		t.Helper()
		input, found := view.AccessByRole(ui.RoleTextField, label)
		if !found {
			t.Fatalf("missing native text input %q", label)
		}
		view.ClickAt(input.Bounds.X+input.Bounds.W/2, input.Bounds.Y+input.Bounds.H/2)
		view.Key(ui.Cmd, ui.KeyA)
		view.Type(value)
	}
	fill("Variable name", "MY_MINIMAX_TOKEN")
	if d.prefs.form.credentialName != "MY_MINIMAX_TOKEN" {
		t.Fatal("editing the text field did not update the draft")
	}
	choose := func(label string) {
		t.Helper()
		if err := view.Click("Credential source"); err != nil {
			t.Fatal(err)
		}
		if err := view.Click(label); err != nil {
			t.Fatal(err)
		}
	}
	choose("Secret reference")
	if d.prefs.form.sourceKind != "secret" {
		t.Fatal("the native select did not change credential kind")
	}
	fill("Secret name", "minimax_ref")
	choose("Environment variable")
	if d.prefs.form.credentialName != "MY_MINIMAX_TOKEN" {
		t.Fatalf("changing source discarded the environment reference: %q", d.prefs.form.credentialName)
	}
	choose("Secret reference")
	if d.prefs.form.credentialName != "minimax_ref" {
		t.Fatal("changing back discarded the secret reference")
	}
}

func TestSettingsEditingIDIsReadOnlyAndNewIDIsUnique(t *testing.T) {
	d := &desktop{}
	account := settingsAccount{ID: "studio", Label: "Studio", Provider: "codex", Credential: settingsCredential{Kind: "file", Name: "/tmp/auth.json"}, Enabled: true}
	d.startAccountForm(account, true)
	view := ui.NewTester(func(c *ui.Context) { d.drawSettingsForm(c) }, 1090, 560)
	id, found := view.AccessByRole(ui.RoleTextField, "Account ID")
	if !found || !id.ReadOnly {
		t.Fatal("the saved account ID can be edited")
	}
	if _, found := view.AccessByRole(ui.RoleSwitch, "Monitor account"); !found {
		t.Fatal("the existing account is missing its monitoring control")
	}
	if !view.HasText("Paused accounts skip refreshes and stay out of Overview.") {
		t.Fatal("monitoring does not explain its effect")
	}
	existing := []settingsAccount{{ID: "studio"}, {ID: "studio-2"}}
	if id := uniqueSettingsAccountID("Studio", "codex", existing); id != "studio-3" {
		t.Fatalf("suggested account ID = %q", id)
	}
	if id := uniqueSettingsAccountID("中文", "zai", nil); id != "zai" {
		t.Fatalf("non-ASCII label fallback = %q", id)
	}
}

func TestSettingsValidationRejectsInvalidReferencesWithoutDroppingDraft(t *testing.T) {
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "newapi"}, false)
	d.prefs.form.credentialName = "2INVALID"
	d.prefs.form.baseURL = "relative-url"
	d.saveSettingsAccount()
	if d.prefs.page != "form" || d.prefs.form.errors["credential"] == "" || d.prefs.form.errors["base_url"] == "" {
		t.Fatalf("invalid draft was not retained and explained: %+v", d.prefs.form)
	}
	if d.prefs.form.credentialName != "2INVALID" || d.prefs.form.baseURL != "relative-url" {
		t.Fatal("validation discarded the user's edits")
	}
	magpie := settingsAccount{ID: "local", Provider: "magpie", Credential: settingsCredential{Kind: "none"}, Options: map[string]string{"upstream": "zai/plan"}}
	if problems := validateSettingsAccount(magpie, "local", nil); len(problems) != 0 {
		t.Fatalf("the default Magpie service URL stopped working: %v", problems)
	}
}

func TestSettingsManagedLoginStreamsAuthorizationBeforeCompletion(t *testing.T) {
	d, events, finish := settingsManagedLoginFixture(t)
	opened := make(chan string, 4)
	settingsAuthorizationOpener = func(link string) error { opened <- link; return nil }
	d.startSettingsManagedLogin()
	select {
	case update := <-events:
		update()
	case <-time.After(3 * time.Second):
		t.Fatal("authorization URL was buffered until command completion")
	}
	select {
	case link := <-opened:
		if link != "https://accounts.example.test/verify?user_code=ABCD" {
			t.Fatal("wrong authorization address")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("browser was not opened before CLI completion")
	}
	if !d.prefs.form.signingIn {
		t.Fatal("sign-in did not wait for approval")
	}
	view := ui.NewTester(func(c *ui.Context) { d.drawSettingsForm(c) }, 1090, 620)
	if strings.Contains(strings.Join(view.Texts(), " "), "accounts.example.test") {
		t.Fatal("authorization URL leaked into the page")
	}
	if err := os.WriteFile(finish, nil, 0600); err != nil {
		t.Fatal(err)
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if len(opened) != 0 {
		t.Fatal("repeated addresses opened more than one browser")
	}
	if d.prefs.form.signingIn || d.prefs.form.loginError != nil || d.prefs.form.loginStatus != "Signed in. You can refresh this account." || d.accountFormDirty() {
		t.Fatalf("managed login did not complete independently of the config draft: %+v", d.prefs.form)
	}
}

func TestSettingsManagedLoginCannotPublishIntoAnotherSettingsSession(t *testing.T) {
	d, events, _ := settingsManagedLoginFixture(t)
	d.startSettingsManagedLogin()
	var queued func()
	select {
	case queued = <-events:
	case <-time.After(3 * time.Second):
		t.Fatal("no queued authorization URL")
	}
	oldCancel := d.prefs.cancel
	oldCancel()
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)
	d.prefs = settingsState{ctx: ctx, cancel: cancel}
	d.startAccountForm(settingsAccount{ID: "other", Provider: "qianwen", Credential: settingsCredential{Kind: "managed", Name: "other"}}, true)
	queued()
	if d.prefs.form.loginStatus != "" {
		t.Fatal("a canceled session published into another account")
	}
	d.worker.Wait()
}

func settingsManagedLoginFixture(t *testing.T) (*desktop, chan func(), string) {
	t.Helper()
	previous := settingsAuthorizationOpener
	settingsAuthorizationOpener = func(string) error { return nil }
	t.Cleanup(func() { settingsAuthorizationOpener = previous })
	dir := t.TempDir()
	finish := filepath.Join(dir, "finish")
	binary := filepath.Join(dir, "quorgi-auth")
	script := "#!/bin/sh\nprintf '%s\\n' 'open this URL to authorize quorgi:' '  https://accounts.example.test/verify?user_code=ABCD' 'https://accounts.example.test/verify?user_code=ABCD'\nwhile [ ! -f \"$QUORGI_AUTH_TEST_FINISH\" ]; do sleep 0.01; done\nprintf '%s\\n' authorized\n"
	if err := os.WriteFile(binary, []byte(script), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("QUORGI_BIN", binary)
	t.Setenv("QUORGI_AUTH_TEST_FINISH", finish)
	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan func(), 8)
	d := &desktop{ctx: ctx, update: func(f func()) { events <- f }}
	d.prefs = settingsState{ctx: ctx, cancel: cancel}
	d.startAccountForm(settingsAccount{ID: "work", Label: "Work", Provider: "qianwen", Credential: settingsCredential{Kind: "managed", Name: "work"}}, true)
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	return d, events, finish
}

func TestSettingsFormNavigationKeepsConflictDiagnostic(t *testing.T) {
	failure := errors.New("configuration changed on disk")
	d := &desktop{}
	d.prefs.conflict, d.prefs.problem = true, failure
	d.startAccountForm(settingsAccount{Provider: "zai"}, false)
	if d.prefs.problem != failure || !d.prefs.conflict {
		t.Fatal("opening a form hid the unresolved conflict and Reload settings action")
	}
}

func TestSettingsFormOpeningKeepsExplicitEmptyAndInactiveOptions(t *testing.T) {
	for _, account := range []settingsAccount{
		{ID: "wallet", Provider: "deepseek", Credential: settingsCredential{Kind: "env", Name: "DEEPSEEK_API_KEY"}, Options: map[string]string{"base_url": ""}},
		{ID: "relay", Provider: "newapi", Credential: settingsCredential{Kind: "env", Name: "RELAY_TOKEN"}, Options: map[string]string{"base_url": "https://relay.example.com", "mode": "token", "user_id": "42"}},
	} {
		d := &desktop{}
		d.startAccountForm(account, true)
		if d.accountFormDirty() || !reflect.DeepEqual(account, d.prefs.form.currentAccount()) {
			t.Fatalf("opening %s silently rewrote its options", account.ID)
		}
	}
}

func TestSettingsGLMCreationUsesDirectEnabledDefaults(t *testing.T) {
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "zai"}, false)
	view := ui.NewTester(func(c *ui.Context) { d.drawSettingsForm(c) }, 1090, 560)
	if !d.prefs.form.currentAccount().Enabled {
		t.Fatal("a directly added account is not enabled by default")
	}
	if _, found := view.AccessByRole(ui.RoleSwitch, "Monitor account"); found {
		t.Fatal("new GLM setup contains a management-only switch")
	}
}

func TestSettingsOptionalDisplayNameRemainsAnEmptyEditableDraft(t *testing.T) {
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "minimax"}, false)
	if d.prefs.form.account.Label != "" || d.prefs.form.account.ID != "minimax" {
		t.Fatalf("new account prefilled a display name: %+v", d.prefs.form.account)
	}
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsForm(c) }, 1090, 620)
	id, ok := view.AccessByRole(ui.RoleTextField, "Account ID")
	if !ok {
		t.Fatal("missing Account ID")
	}
	name, ok := view.AccessByRole(ui.RoleTextField, "Display name")
	if !ok || name.Bounds.Y <= id.Bounds.Y {
		t.Fatal("Display name must immediately follow Account ID")
	}
	if name.Value != "" {
		t.Fatalf("placeholder became saved input: %q", name.Value)
	}
	view.ClickAt(name.Bounds.X+10, name.Bounds.Y+10)
	view.Type("Personal")
	if d.prefs.form.account.ID != "minimax" {
		t.Fatal("editing a display name changed the account ID")
	}
	view.Key(ui.Cmd, ui.KeyA)
	view.Key(0, ui.KeyBackspace)
	current := d.prefs.form.currentAccount()
	if current.Label != "" {
		t.Fatal("cleared display name was replaced with a fallback")
	}
	d.startAccountForm(current, true)
	if d.accountFormDirty() || d.prefs.form.account.Label != "" {
		t.Fatal("reopening an unnamed account populated its display name")
	}
	d.prefs.doc.Accounts = []settingsAccount{current}
	list := ui.NewTester(func(c *ui.Context) { d.drawConfiguredAccounts(c) }, 700, 180)
	if _, found := list.Find("Edit minimax"); !found {
		t.Fatal("account list does not fall back to Account ID")
	}
}

func TestSettingsAntigravityDefaultsToTheCLIAndKeepsTheWireOptIn(t *testing.T) {
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "antigravity"}, false)
	form := &d.prefs.form

	if form.sourceKind != "none" {
		t.Fatalf("Antigravity should default to no credential, got %q", form.sourceKind)
	}
	if form.mode != "cli" {
		t.Fatalf("Antigravity should default to CLI mode, got %q", form.mode)
	}

	fresh := form.currentAccount()
	if fresh.Options["mode"] != "cli" {
		t.Fatalf("CLI mode was not written down: %+v", fresh.Options)
	}
	if _, pinned := fresh.Options["binary"]; pinned {
		t.Fatal("an untouched account must not pin a binary path")
	}
	if problems := validateSettingsAccount(fresh, "", nil); len(problems) != 0 {
		t.Fatalf("a fresh CLI-mode account is valid: %v", problems)
	}

	// The wire is opt-in, and it reads the Keychain token: without one the form says so
	// before the CLI has to.
	form.mode = "api"
	wire := form.currentAccount()
	if wire.Options["mode"] != "api" {
		t.Fatalf("API mode was not written down: %+v", wire.Options)
	}
	if problems := validateSettingsAccount(wire, "", nil); problems["credential"] == "" {
		t.Fatal("API mode without a credential must be refused in the form")
	}

	form.sourceKind = "keychain"
	form.credentialName = "gemini/antigravity"
	form.binary = "/opt/homebrew/bin/agy"
	ready := form.currentAccount()
	if problems := validateSettingsAccount(ready, "", nil); len(problems) != 0 {
		t.Fatalf("a wired account with its token is valid: %v", problems)
	}
	if ready.Options["binary"] != "/opt/homebrew/bin/agy" {
		t.Fatalf("the program path was not kept: %+v", ready.Options)
	}

	// Back to the CLI: the host stays out of the account, because nothing would read it.
	form.mode = "cli"
	back := form.currentAccount()
	if _, kept := back.Options["base_url"]; kept {
		t.Fatalf("CLI mode kept a host it never asks: %+v", back.Options)
	}
}

func TestSettingsAntigravityDrawsOnlyTheFieldItsModeUses(t *testing.T) {
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "antigravity"}, false)
	render := func() *ui.Tester {
		view := ui.NewTesterWith(func(c *ui.Context) { applyNight(c); d.drawSettingsForm(c) }, 1090, 760, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
		if err := view.Click("Advanced settings"); err != nil {
			t.Fatal(err)
		}
		return view
	}

	command := render()
	if _, found := command.AccessByRole(ui.RoleTextField, "Program"); !found {
		t.Fatal("CLI mode does not offer the program path")
	}
	if _, found := command.AccessByRole(ui.RoleTextField, "Base URL"); found {
		t.Fatal("CLI mode still offers a host, which it never asks")
	}

	d.prefs.form.mode = "api"
	d.prefs.form.advancedOpen = false
	view := render()
	if _, found := view.AccessByRole(ui.RoleTextField, "Base URL"); !found {
		t.Fatal("API mode does not offer its host")
	}
	if _, found := view.AccessByRole(ui.RoleTextField, "Program"); found {
		t.Fatal("API mode still offers the program path, which it never runs")
	}
}

func TestEditingALegacyAntigravityAccountStaysCommandMode(t *testing.T) {
	original := settingsAccount{ID: "agy", Provider: "antigravity", Label: "Antigravity", Enabled: true,
		Credential: settingsCredential{Kind: "keychain", Name: "gemini/antigravity"}}
	d := &desktop{}
	d.prefs.doc.Accounts = []settingsAccount{original}
	d.startAccountForm(original, true)

	if d.accountFormDirty() {
		t.Fatal("opening an account with no mode wrote one")
	}
	if d.prefs.form.mode != "cli" {
		t.Fatalf("the default mode should be the one shown, got %q", d.prefs.form.mode)
	}
	if _, stated := d.prefs.form.currentAccount().Options["mode"]; stated {
		t.Fatal("showing the default wrote it into the account")
	}
	current := d.prefs.form.currentAccount()
	if problems := validateSettingsAccount(current, original.ID, d.prefs.doc.Accounts); len(problems) != 0 {
		t.Fatalf("a legacy account is editable: %v", problems)
	}
	if !reflect.DeepEqual(current, original) {
		t.Fatalf("the draft changed the stored account: %+v", current)
	}
}

func TestSettingsAdvancedSettingsPreservesOriginalSectionsAndFooter(t *testing.T) {
	for _, provider := range accountSettingsProviders {
		for _, editing := range []bool{false, true} {
			t.Run(provider.id+map[bool]string{false: "/new", true: "/edit"}[editing], func(t *testing.T) {
				d := &desktop{}
				account := settingsAccount{ID: "work", Provider: provider.id, Enabled: true, Credential: settingsCredential{Kind: provider.kinds[0]}, Options: map[string]string{}}
				d.prefs.doc.Accounts = []settingsAccount{account}
				d.startAccountForm(account, editing)
				view := ui.NewTesterWith(func(c *ui.Context) { applyNight(c); d.drawSettingsForm(c) }, 1090, 760, ui.TesterOptions{Preferences: ui.Preferences{ReduceMotion: true}})
				field := "Base URL"
				if provider.id == "magpie" {
					field = "Service URL"
				}
				_, visible := view.AccessByRole(ui.RoleTextField, field)
				// NewAPI requires its host. Antigravity draws one only in API mode, and a
				// form opened without a mode is CLI mode.
				if visible != (provider.id == "newapi") {
					t.Fatal("incorrect default Connection visibility")
				}
				if provider.id == "magpie" {
					if _, found := view.AccessByRole(ui.RoleTextField, "Upstream"); !found {
						t.Fatal("required upstream is hidden")
					}
				}
				if _, found := view.Find("Remove account…"); found {
					t.Fatal("Remove is exposed before opening Advanced settings")
				}
				// A provider whose connection is always on screen has no Advanced panel of
				// its own to open: NewAPI's host is required, so it never hides.
				hasAdvanced := provider.id != "newapi" || editing
				_, found := view.AccessByRole(ui.RoleDisclosure, "Advanced settings")
				if found != hasAdvanced {
					t.Fatal("empty or missing Advanced settings disclosure")
				}
				if !hasAdvanced {
					return
				}
				if err := view.Click("Advanced settings"); err != nil {
					t.Fatal(err)
				}
				if !d.prefs.form.advancedOpen {
					t.Fatal("Advanced settings cannot be expanded")
				}
				var disclosures int
				for _, node := range view.AccessAll() {
					if node.Role == ui.RoleDisclosure {
						disclosures++
					}
				}
				if disclosures != 1 {
					t.Fatalf("got %d disclosures, want one shared Advanced settings", disclosures)
				}
				if provider.id == "antigravity" {
					// Its own section carries the mode, and the program field stands where
					// the host would.
					field = "Program"
				}
				id, _ := view.AccessByRole(ui.RoleTextField, "Account ID")
				connection, found := view.AccessByRole(ui.RoleTextField, field)
				if !found || connection.Bounds.X != id.Bounds.X || connection.Bounds.W != id.Bounds.W {
					t.Fatal("expanded Connection lost the original field column alignment")
				}
				credentialTitle, _ := view.Find("Credential")
				connectionTitle, _ := view.Find("Connection")
				if credentialTitle.X != connectionTitle.X {
					t.Fatal("expanded Connection lost the original title column")
				}
				if editing {
					remove, found := view.Find("Remove account…")
					if !found || remove.X+remove.W != id.Bounds.X+id.Bounds.W || remove.Y <= connection.Bounds.Y {
						t.Fatal("Remove did not retain its original right-aligned footer layout")
					}
					if err := view.Click("Remove account…"); err != nil {
						t.Fatal(err)
					}
					if d.prefs.removeID != "work" {
						t.Fatal("Remove did not request confirmation")
					}
				} else if _, found := view.Find("Remove account…"); found {
					t.Fatal("new account exposes a removal action")
				}
			})
		}
	}
	d := &desktop{}
	d.startAccountForm(settingsAccount{Provider: "minimax"}, false)
	d.prefs.form.baseURL = "invalid-url"
	d.saveSettingsAccount()
	if !d.prefs.form.advancedOpen || d.prefs.form.errors["base_url"] == "" {
		t.Fatal("validation left the invalid advanced field inaccessible")
	}
	d.startAccountForm(settingsAccount{Provider: "unknown"}, false)
	view := ui.NewTester(func(c *ui.Context) { d.drawSettingsForm(c) }, 1090, 620)
	if _, found := view.AccessByRole(ui.RoleDisclosure, "Advanced settings"); found {
		t.Fatal("unknown provider has an empty disclosure")
	}
}

func TestSettingsManagedLoginOpenFailureIsSafeAndRetryable(t *testing.T) {
	d, events, finish := settingsManagedLoginFixture(t)
	opened := make(chan string, 4)
	settingsAuthorizationOpener = func(link string) error { opened <- link; return errors.New("unsafe diagnostic " + link) }
	d.startSettingsManagedLogin()
	select {
	case update := <-events:
		update()
	case <-time.After(3 * time.Second):
		t.Fatal("missing authorization event")
	}
	select {
	case <-opened:
	case <-time.After(3 * time.Second):
		t.Fatal("browser not invoked")
	}
	select {
	case update := <-events:
		update()
	case <-time.After(3 * time.Second):
		t.Fatal("missing opener failure")
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if d.prefs.form.signingIn || d.prefs.form.loginError == nil || strings.Contains(d.prefs.form.loginError.Error(), "https:") {
		t.Fatal("browser failure leaked an address or prevented retry")
	}
	settingsAuthorizationOpener = func(link string) error { opened <- link; return nil }
	d.startSettingsManagedLogin()
	select {
	case update := <-events:
		update()
	case <-time.After(3 * time.Second):
		t.Fatal("retry did not request authorization")
	}
	select {
	case <-opened:
	case <-time.After(3 * time.Second):
		t.Fatal("retry did not reopen browser")
	}
	if err := os.WriteFile(finish, nil, 0600); err != nil {
		t.Fatal(err)
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if d.prefs.form.loginError != nil || d.prefs.form.signingIn {
		t.Fatal("retry did not complete")
	}
	if len(opened) != 0 {
		t.Fatal("a repeated CLI address opened the browser more than once per attempt")
	}
}

func TestSettingsManagedLoginCancelBeforeQueuedAddressDoesNotOpenBrowser(t *testing.T) {
	d, events, _ := settingsManagedLoginFixture(t)
	opened := make(chan string, 1)
	settingsAuthorizationOpener = func(link string) error { opened <- link; return nil }
	d.startSettingsManagedLogin()
	select {
	case update := <-events:
		d.prefs.form.loginCancel()
		update()
	case <-time.After(3 * time.Second):
		t.Fatal("missing authorization event")
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if len(opened) != 0 || d.prefs.form.signingIn || d.prefs.form.loginError != nil || d.prefs.form.loginStatus != "Sign-in canceled." {
		t.Fatal("cancelled sign-in opened a browser or reported an error")
	}
}

func TestSettingsManagedLoginHidesCLIErrorAddresses(t *testing.T) {
	d, events, _ := settingsManagedLoginFixture(t)
	if err := os.WriteFile(cliBinary(), []byte("#!/bin/sh\necho 'https://accounts.example.test/verify?user_code=SECRET' >&2\nexit 7\n"), 0700); err != nil {
		t.Fatal(err)
	}
	d.startSettingsManagedLogin()
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if d.prefs.form.loginError == nil || strings.Contains(d.prefs.form.loginError.Error(), "SECRET") || strings.Contains(d.prefs.form.loginError.Error(), "https:") {
		t.Fatal("CLI diagnostics exposed an authorization address")
	}
}

func TestSettingsManagedLoginIgnoresAStaleBrowserResultAfterRetry(t *testing.T) {
	d, events, finish := settingsManagedLoginFixture(t)
	opened := make(chan int, 4)
	release := make(chan struct{})
	defer func() {
		select {
		case <-release:
		default:
			close(release)
		}
	}()
	var calls atomic.Int32
	settingsAuthorizationOpener = func(string) error {
		call := int(calls.Add(1))
		opened <- call
		if call == 1 {
			<-release
			return errors.New("stale browser failure")
		}
		return nil
	}
	next := func() {
		t.Helper()
		select {
		case update := <-events:
			update()
		case <-time.After(3 * time.Second):
			t.Fatal("missing sign-in update")
		}
	}
	d.startSettingsManagedLogin()
	next()
	select {
	case <-opened:
	case <-time.After(3 * time.Second):
		t.Fatal("first opener did not start")
	}
	d.prefs.form.loginCancel()
	next() // The CLI exits while its browser request is still pending.
	if d.prefs.form.signingIn {
		t.Fatal("cancelled CLI remained active")
	}
	d.startSettingsManagedLogin()
	next()
	select {
	case call := <-opened:
		if call != 2 {
			t.Fatal("retry did not create a separate attempt")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("retry opener did not start")
	}
	if err := os.WriteFile(finish, nil, 0600); err != nil {
		t.Fatal(err)
	}
	close(release)
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if d.prefs.form.loginError != nil || d.prefs.form.loginStatus != "Signed in. You can refresh this account." {
		t.Fatal("a stale opener result overwrote the completed retry")
	}
}

func TestDesktopManagedLoginWithRealCLIAndLoopbackApproval(t *testing.T) {
	home := contractHome(t)
	t.Setenv("HOME", home)
	writeContractFile(t, filepath.Join(home, "config.toml"), `[[accounts]]
id = "qianwen-smoke"
provider = "qianwen"
credential = { kind = "managed", name = "qianwen-smoke" }
`)
	var approved atomic.Bool
	var requests, opens atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests.Add(1)
		w.Header().Set("Content-Type", "application/json")
		if r.Method != http.MethodPost {
			t.Error("authorization request is not POST")
		}
		switch r.URL.Path {
		case "/cli/device/code":
			fmt.Fprintf(w, `{"Success":true,"Data":{"Token":"synthetic-device-code","ExpiresIn":30,"VerificationUrl":"http://%s/approve?code=synthetic-only","Interval":1}}`, r.Host)
		case "/cli/device/token":
			if !approved.Load() {
				fmt.Fprint(w, `{"Success":true,"Data":{"Status":"authorization_pending"}}`)
				return
			}
			fmt.Fprint(w, `{"Success":true,"Data":{"Status":"complete","Credentials":{"AccessToken":"synthetic-access-token","ExpireTime":"2099-01-01T00:00:00Z","User":{"AliyunId":"synthetic-user"}}}}`)
		default:
			t.Error("unexpected authorization request path")
			http.NotFound(w, r)
		}
	}))
	t.Cleanup(server.Close)
	t.Setenv("QUORGI_QIANWEN_AUTH_URL", server.URL)
	previous := settingsAuthorizationOpener
	settingsAuthorizationOpener = func(link string) error {
		opens.Add(1)
		if link != server.URL+"/approve?code=synthetic-only" {
			return errors.New("unexpected synthetic authorization address")
		}
		approved.Store(true)
		return nil
	}
	t.Cleanup(func() { settingsAuthorizationOpener = previous })
	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan func(), 16)
	d := &desktop{ctx: ctx, update: func(f func()) { events <- f }}
	d.prefs = settingsState{ctx: ctx, cancel: cancel}
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	var err error
	d.prefs.doc, err = readSettings(ctx)
	if err != nil {
		t.Fatal(err)
	}
	d.startAccountForm(d.prefs.doc.Accounts[0], true)
	view := ui.NewTester(func(c *ui.Context) { d.drawSettingsForm(c) }, 1090, 760)
	d.startSettingsManagedLogin()
	deadline := time.After(8 * time.Second)
	for d.prefs.form.signingIn {
		select {
		case update := <-events:
			update()
			view.Frame()
			text := strings.Join(view.Texts(), " ")
			if strings.Contains(text, server.URL) || strings.Contains(text, "synthetic-only") || strings.Contains(text, "synthetic-access-token") {
				t.Fatal("authorization material leaked into the page")
			}
		case <-deadline:
			t.Fatal("real CLI authorization did not finish against the loopback service")
		}
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	if opens.Load() != 1 || requests.Load() != 2 || !approved.Load() {
		t.Fatalf("opener calls=%d, loopback requests=%d", opens.Load(), requests.Load())
	}
	if d.prefs.form.loginError != nil || d.prefs.form.loginStatus != "Signed in. You can refresh this account." || d.accountFormDirty() {
		t.Fatal("approved login did not finish in the clean signed-in state")
	}
	credential, err := os.Stat(filepath.Join(home, "credentials", "qianwen-smoke.json"))
	if err != nil || credential.Mode().Perm() != 0600 {
		t.Fatal("real CLI did not store a private synthetic managed credential")
	}
	t.Log("opener calls=1; no authorization URL in UI; status=Signed in. You can refresh this account.")
}
