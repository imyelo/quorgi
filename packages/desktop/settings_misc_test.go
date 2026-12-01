package main

import (
	"context"
	"math"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/egoist/mygo/ui"
)

func TestSettingsMiscDraftsDiscardWithoutMutatingDocument(t *testing.T) {
	d := &desktop{}
	d.prefs.doc.Display = settingsDisplay{Currency: "CNY", Rate: map[string]float64{"USD": 7.1}}
	d.prefs.doc.Protection = settingsProtection{Enabled: true, Expect: []string{"203.0.113.7"}}
	d.startSettingsMisc()
	d.prefs.misc.display.Rates[0].Rate = "8"
	if !d.miscSettingsDirty() || d.prefs.doc.Display.Rate["USD"] != 7.1 || d.prefs.misc.displaySaved.Rates[0].Rate != "7.1" {
		t.Fatal("editing a rate changed the saved document or its discard snapshot")
	}
	d.startSettingsMisc()
	if d.miscSettingsDirty() || d.prefs.misc.display.Rates[0].Rate != "7.1" {
		t.Fatal("discard did not restore the saved rate")
	}
	d.prefs.misc.section = "protection"
	d.prefs.misc.protection.Addresses[0] = "2001:db8::1"
	if d.prefs.doc.Protection.Expect[0] != "203.0.113.7" || d.prefs.misc.protectionSaved.Addresses[0] != "203.0.113.7" {
		t.Fatal("editing an address changed saved state")
	}
	d.startSettingsMisc()
	if d.miscSettingsDirty() || d.prefs.misc.protection.Addresses[0] != "203.0.113.7" {
		t.Fatal("discard did not restore the saved address")
	}
}

func TestSettingsDisplayRejectsNonfiniteAndDuplicateRates(t *testing.T) {
	for _, rate := range []string{"NaN", "+Inf", "-Inf", "0", "-1", ""} {
		draft := settingsDisplayDraft{Currency: "CNY", Rates: []settingsRateDraft{{"USD", rate}}}
		if _, err := draft.value(); err == nil {
			t.Errorf("accepted invalid exchange rate %q", rate)
		}
	}
	draft := settingsDisplayDraft{Currency: "cny", Rates: []settingsRateDraft{{"USD", "7.1"}, {"usd", "7.2"}}}
	if _, err := draft.value(); err == nil {
		t.Fatal("accepted duplicate currencies with different case")
	}
	draft.Rates = draft.Rates[:1]
	value, err := draft.value()
	if err != nil || value.Currency != "CNY" || value.Rate["USD"] != 7.1 {
		t.Fatalf("valid rate did not survive conversion: %#v, %v", value, err)
	}
}

func TestSettingsBalancePreviewUsesStoredReadingAndMissingRate(t *testing.T) {
	d := &desktop{ledger: ledger{
		accounts: []accountSnapshot{{Account: "wallet", Balances: []amount{{Value: 64.99, Unit: "USD"}}}},
		labels:   map[string]string{"wallet": "Team relay"},
	}}
	draft := settingsDisplayDraft{Currency: "CNY", Rates: []settingsRateDraft{{"USD", "7.10"}}}
	label, source, converted := d.settingsBalancePreview(draft)
	if label != "Team relay" || source != "$64.99" || converted != "¥461.43 CNY" {
		t.Fatalf("wrong stored-balance preview: %q, %q, %q", label, source, converted)
	}
	draft.Rates = nil
	_, _, converted = d.settingsBalancePreview(draft)
	if converted != "Add a USD rate" {
		t.Fatalf("missing rate produced %q", converted)
	}
}

func TestSettingsRefreshPreservesPartialOverridesAndSupportsZero(t *testing.T) {
	minimum := uint64(90)
	config := settingsRefresh{DefaultMinIntervalSecs: 60, DefaultTTLSecs: 300, MinIntervalSecs: &minimum}
	draft := newSettingsRefreshDraft("zai", config, time.Now())
	draft.Minimum = "120"
	min, stale, err := draft.values()
	if err != nil || min == nil || *min != 120 || stale != nil {
		t.Fatalf("editing the minimum introduced a stale override: %v, %v, %v", min, stale, err)
	}
	draft.Stale = "0"
	_, stale, err = draft.values()
	if err != nil || stale == nil || *stale != 0 {
		t.Fatalf("zero seconds, supported by the real config, was rejected: %v, %v", stale, err)
	}
	draft.Custom = false
	min, stale, err = draft.values()
	if err != nil || min != nil || stale != nil {
		t.Fatal("restoring defaults did not remove both overrides")
	}
	for _, input := range []string{"-1", "1.5", "", "9223372036854775808"} {
		if _, err := settingsRefreshSeconds(input); err == nil {
			t.Errorf("accepted invalid seconds %q", input)
		}
	}
}

func TestSettingsRefreshClockDoesNotOverflowDuration(t *testing.T) {
	observed := time.Date(2026, 12, 1, 23, 59, 50, 0, time.UTC)
	if got := settingsRefreshClock(observed, 20); got != "00:00:10 +1d" {
		t.Fatalf("day rollover = %q", got)
	}
	if got := settingsRefreshClock(observed, math.MaxInt64); !strings.Contains(got, "+106751991167301d") {
		t.Fatalf("large seconds overflowed: %q", got)
	}
}

func TestSettingsProtectionValidationAndDefaultLookup(t *testing.T) {
	draft := settingsProtectionDraft{Enabled: true, Addresses: []string{"203.0.113.7", "2001:db8::1"}, Service: "Custom endpoint", Endpoint: "https://network.example.com/ip"}
	value, err := draft.value()
	if err != nil || !reflect.DeepEqual(value.Expect, draft.Addresses) || value.Endpoint != draft.Endpoint {
		t.Fatalf("valid IP restriction changed: %#v, %v", value, err)
	}
	draft.Addresses[0] = "203.0.113.700"
	if _, err := draft.value(); err == nil {
		t.Fatal("accepted an invalid IPv4 address")
	}
	draft.Addresses[0] = "203.0.113.7"
	draft.Endpoint = "file:///private/ip"
	if _, err := draft.value(); err == nil {
		t.Fatal("accepted a non-HTTP lookup URL")
	}
	draft.Service = "Default lookup service"
	value, err = draft.value()
	if err != nil || value.Endpoint != "" {
		t.Fatal("default lookup retained a custom endpoint")
	}
	draft.Enabled = false
	draft.Addresses = nil
	if value, err = draft.value(); err != nil || value.Enabled {
		t.Fatal("turning off the guard required addresses")
	}
}

func TestSettingsMiscRefreshDialogCancelRestoresOriginal(t *testing.T) {
	minimum, stale := uint64(90), uint64(480)
	d := &desktop{}
	d.prefs.page = "misc"
	d.prefs.doc.Refresh = map[string]settingsRefresh{"zai": {DefaultMinIntervalSecs: 60, DefaultTTLSecs: 300, MinIntervalSecs: &minimum, TTLSecs: &stale}}
	d.startSettingsMisc()
	d.prefs.misc.section = "refresh"
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsMisc(c) }, 1090, 620)
	if err := view.Click("Edit GLM (Z.ai) frequency"); err != nil {
		t.Fatal(err)
	}
	if !d.prefs.misc.limitsOpen || !view.HasText("Next refresh allowed") || !view.HasText("Data becomes stale") {
		t.Fatal("the native refresh editor did not open with its preview")
	}
	d.prefs.misc.refresh.Minimum = "120"
	view.Frame()
	if !d.miscSettingsDirty() {
		t.Fatal("refresh draft edits did not participate in the navigation guard")
	}
	if err := view.Click("Cancel"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.misc.limitsOpen || *d.prefs.doc.Refresh["zai"].MinIntervalSecs != 90 {
		t.Fatal("Cancel changed the configured refresh limit")
	}
	if err := view.Click("Edit GLM (Z.ai) frequency"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.misc.refresh.Minimum != strconv.FormatUint(minimum, 10) {
		t.Fatal("reopening restored the canceled refresh draft")
	}
}

func TestSettingsMiscSaveFailureKeepsDisplayDraft(t *testing.T) {
	t.Setenv("QUORGI_BIN", filepath.Join(t.TempDir(), "missing-quorgi"))
	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan func(), 8)
	d := &desktop{update: func(callback func()) { events <- callback }}
	d.prefs.ctx = ctx
	d.prefs.page = "misc"
	d.prefs.doc.Revision = "test-revision"
	d.prefs.doc.Display = settingsDisplay{Currency: "CNY", Rate: map[string]float64{"USD": 7.1}}
	d.startSettingsMisc()
	d.prefs.misc.display.Rates[0].Rate = "8.2"
	t.Cleanup(func() { cancel(); d.worker.Wait() })
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsMisc(c) }, 1090, 620)
	if err := view.Click("Save changes"); err != nil {
		t.Fatal(err)
	}
	d.worker.Wait()
	for len(events) > 0 {
		(<-events)()
	}
	view.Frame()
	if d.prefs.problem == nil || d.prefs.saving || !d.miscSettingsDirty() {
		t.Fatalf("failed save lost its draft or failure state: %+v", d.prefs)
	}
	if d.prefs.misc.display.Rates[0].Rate != "8.2" || d.prefs.doc.Display.Rate["USD"] != 7.1 {
		t.Fatal("failed save changed the saved value or discarded the draft")
	}
}

func TestSettingsRefreshUsesSharedProvidersAndDocumentDefaults(t *testing.T) {
	d := &desktop{}
	d.prefs.doc.Refresh = make(map[string]settingsRefresh)
	for _, provider := range accountSettingsProviders {
		d.prefs.doc.Refresh[provider.id] = settingsRefresh{DefaultMinIntervalSecs: 7, DefaultTTLSecs: 11}
	}
	d.startSettingsMisc()
	d.prefs.misc.section = "refresh"
	view := ui.NewTester(func(c *ui.Context) { applyNight(c); d.drawSettingsMisc(c) }, 1090, 620)
	for _, provider := range accountSettingsProviders {
		if _, found := view.Find("Edit " + provider.label + " frequency"); !found {
			t.Errorf("missing shared provider %s", provider.label)
		}
	}
	if !view.HasText("7 sec") || !view.HasText("11 sec") {
		t.Fatal("the refresh list did not use the document's default policies")
	}
	if err := view.Click("Edit GLM (Z.ai) frequency"); err != nil {
		t.Fatal(err)
	}
	if d.prefs.misc.refresh.Saved.DefaultMinIntervalSecs != 7 || d.prefs.misc.refresh.Saved.DefaultTTLSecs != 11 {
		t.Fatal("the editor replaced the document defaults")
	}
}
