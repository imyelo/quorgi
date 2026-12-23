package main

import (
	"fmt"
	"math"
	"net"
	"net/url"
	"reflect"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/egoist/mygo/ui"
)

type settingsMiscState struct {
	section         string
	hideDockIcon    bool
	display         settingsDisplayDraft
	displaySaved    settingsDisplayDraft
	protection      settingsProtectionDraft
	protectionSaved settingsProtectionDraft
	refresh         settingsRefreshDraft
	limitsOpen      bool
}

type settingsRateDraft struct {
	Currency string
	Rate     string
}

type settingsDisplayDraft struct {
	Currency string
	Rates    []settingsRateDraft
}

type settingsProtectionDraft struct {
	Enabled   bool
	Addresses []string
	Service   string
	Endpoint  string
}

type settingsRefreshDraft struct {
	Provider        string
	Custom          bool
	Minimum         string
	Stale           string
	Saved           settingsRefresh
	Observed        time.Time
	OriginalCustom  bool
	OriginalMinimum string
	OriginalStale   string
}

func newSettingsDisplayDraft(config settingsDisplay) settingsDisplayDraft {
	currency := config.Currency
	if currency == "" {
		currency = "Provider currency"
	}
	draft := settingsDisplayDraft{Currency: currency}
	for source, rate := range config.Rate {
		draft.Rates = append(draft.Rates, settingsRateDraft{source, strconv.FormatFloat(rate, 'g', -1, 64)})
	}
	sort.Slice(draft.Rates, func(i, j int) bool { return draft.Rates[i].Currency < draft.Rates[j].Currency })
	return draft
}

func (draft settingsDisplayDraft) value() (settingsDisplay, error) {
	currency := strings.ToUpper(strings.TrimSpace(draft.Currency))
	if draft.Currency == "Provider currency" {
		currency = ""
	} else if currency == "" {
		return settingsDisplay{}, fmt.Errorf("choose a display currency")
	}
	value := settingsDisplay{Currency: currency, Rate: make(map[string]float64, len(draft.Rates))}
	for index, row := range draft.Rates {
		source := strings.ToUpper(strings.TrimSpace(row.Currency))
		if source == "" {
			return settingsDisplay{}, fmt.Errorf("enter the source currency for rate %d", index+1)
		}
		if _, duplicate := value.Rate[source]; duplicate {
			return settingsDisplay{}, fmt.Errorf("keep one conversion rate for %s", source)
		}
		rate, err := strconv.ParseFloat(strings.TrimSpace(row.Rate), 64)
		if err != nil || math.IsNaN(rate) || math.IsInf(rate, 0) || rate <= 0 {
			return settingsDisplay{}, fmt.Errorf("enter a positive conversion rate for %s", source)
		}
		value.Rate[source] = rate
	}
	return value, nil
}

func newSettingsProtectionDraft(config settingsProtection) settingsProtectionDraft {
	service := "Default lookup service"
	if config.Endpoint != "" {
		service = "Custom endpoint"
	}
	return settingsProtectionDraft{config.Enabled, slices.Clone(config.Expect), service, config.Endpoint}
}

func (draft settingsProtectionDraft) value() (settingsProtection, error) {
	value := settingsProtection{Enabled: draft.Enabled}
	if !draft.Enabled {
		return value, nil
	}
	if len(draft.Addresses) == 0 {
		return value, fmt.Errorf("add at least one allowed IP address")
	}
	for index, address := range draft.Addresses {
		address = strings.TrimSpace(address)
		if net.ParseIP(address) == nil {
			return value, fmt.Errorf("enter a valid IPv4 or IPv6 address in row %d", index+1)
		}
		value.Expect = append(value.Expect, address)
	}
	if draft.Service == "Custom endpoint" {
		endpoint := strings.TrimSpace(draft.Endpoint)
		parsed, err := url.Parse(endpoint)
		if err != nil || parsed.Host == "" || (parsed.Scheme != "http" && parsed.Scheme != "https") {
			return value, fmt.Errorf("enter an http:// or https:// IP lookup URL")
		}
		value.Endpoint = endpoint
	}
	return value, nil
}

func newSettingsRefreshDraft(provider string, config settingsRefresh, now time.Time) settingsRefreshDraft {
	minimum, stale := config.DefaultMinIntervalSecs, config.DefaultTTLSecs
	if config.MinIntervalSecs != nil {
		minimum = *config.MinIntervalSecs
	}
	if config.TTLSecs != nil {
		stale = *config.TTLSecs
	}
	custom := config.MinIntervalSecs != nil || config.TTLSecs != nil
	minimumText, staleText := strconv.FormatUint(minimum, 10), strconv.FormatUint(stale, 10)
	return settingsRefreshDraft{
		Provider: provider, Custom: custom, Minimum: minimumText, Stale: staleText,
		Saved: config, Observed: now.Truncate(time.Second), OriginalCustom: custom,
		OriginalMinimum: minimumText, OriginalStale: staleText,
	}
}

func settingsRefreshSeconds(text string) (uint64, error) {
	value, err := strconv.ParseUint(strings.TrimSpace(text), 10, 63)
	if err != nil {
		return 0, fmt.Errorf("enter a whole number of seconds, zero or greater")
	}
	return value, nil
}

func (draft settingsRefreshDraft) values() (*uint64, *uint64, error) {
	if !draft.Custom {
		return nil, nil, nil
	}
	minimum, err := settingsRefreshSeconds(draft.Minimum)
	if err != nil {
		return nil, nil, err
	}
	stale, err := settingsRefreshSeconds(draft.Stale)
	if err != nil {
		return nil, nil, err
	}
	minimumOverride, staleOverride := &minimum, &stale
	if draft.OriginalCustom && draft.Saved.MinIntervalSecs == nil && minimum == draft.Saved.DefaultMinIntervalSecs {
		minimumOverride = nil
	}
	if draft.OriginalCustom && draft.Saved.TTLSecs == nil && stale == draft.Saved.DefaultTTLSecs {
		staleOverride = nil
	}
	return minimumOverride, staleOverride, nil
}

func (draft settingsRefreshDraft) dirty() bool {
	return draft.Custom != draft.OriginalCustom || draft.Minimum != draft.OriginalMinimum || draft.Stale != draft.OriginalStale
}

func settingsRefreshClock(observed time.Time, seconds uint64) string {
	daySeconds := uint64(observed.Hour()*3600 + observed.Minute()*60 + observed.Second())
	days := seconds / 86400
	daySeconds += seconds % 86400
	days += daySeconds / 86400
	daySeconds %= 86400
	clock := fmt.Sprintf("%02d:%02d:%02d", daySeconds/3600, daySeconds/60%60, daySeconds%60)
	if days != 0 {
		clock += fmt.Sprintf(" +%dd", days)
	}
	return clock
}

func (d *desktop) startSettingsMisc() {
	section := d.prefs.misc.section
	sections := d.miscSections()
	if !slices.ContainsFunc(sections, func(tab miscSection) bool { return tab.key == section }) {
		section = sections[0].key
	}
	display := newSettingsDisplayDraft(d.prefs.doc.Display)
	protection := newSettingsProtectionDraft(d.prefs.doc.Protection)
	d.prefs.misc = settingsMiscState{section: section, display: display, protection: protection}
	if d.dock != nil {
		d.prefs.misc.hideDockIcon = d.dock.HideDockIcon
	}
	d.prefs.misc.displaySaved = display
	d.prefs.misc.displaySaved.Rates = slices.Clone(display.Rates)
	d.prefs.misc.protectionSaved = protection
	d.prefs.misc.protectionSaved.Addresses = slices.Clone(protection.Addresses)
}

func (d *desktop) miscSettingsDirty() bool {
	state := &d.prefs.misc
	if state.limitsOpen {
		return state.refresh.dirty()
	}
	switch state.section {
	case "common":
		return state.hideDockIcon != d.dock.HideDockIcon
	case "display":
		return !reflect.DeepEqual(state.display, state.displaySaved)
	case "protection":
		return !reflect.DeepEqual(state.protection, state.protectionSaved)
	default:
		return false
	}
}

func (d *desktop) miscSettingsBack() bool {
	if !d.prefs.misc.limitsOpen {
		return false
	}
	if !d.prefs.saving {
		d.prefs.misc.limitsOpen = false
		d.prefs.misc.refresh = settingsRefreshDraft{}
		d.touchSettings()
	}
	return true
}

type miscSection struct{ key, label string }

var settingsMiscSections = [...]miscSection{
	{"common", "Common"},
	{"display", "Currency & exchange rates"}, {"refresh", "Frequency"}, {"protection", "Precondition"},
}

func (d *desktop) miscSections() []miscSection {
	// The macOS Dock preference is currently the only setting in Common.
	if d.dock == nil {
		return settingsMiscSections[1:]
	}
	return settingsMiscSections[:]
}

func (d *desktop) goSettingsMiscSection(key string) {
	if d.prefs.misc.section == key {
		return
	}
	d.guardSettings(func() {
		d.prefs.misc.section = key
		d.startSettingsMisc()
		d.touchSettings()
	})
}

// Keep the section navigation beside the destinations when the window has room.
func settingsMiscInline(c *ui.Context) bool {
	width, _ := c.Size()
	return width >= 900
}

func (d *desktop) drawSettingsMiscTabs(c *ui.Context) {
	row := ui.Row(c.Key("misc-sections")).Gap(18).Justify(ui.End).Shrink(0)
	if !settingsMiscInline(c) {
		row.FillWidth()
	}
	row.Children(func() {
		for _, section := range d.miscSections() {
			active := d.prefs.misc.section == section.key
			tab := ui.ButtonBase(c.Key(section.key)).Label(section.label).Height(28).Disabled(d.prefs.saving)
			if active {
				tab.Current(ui.CurrentPage).DrawOver(func(p *ui.Painter, r ui.Rect) {
					p.Fill(ui.Rect{X: r.X, Y: r.Y + r.H - 1, W: r.W, H: 1}, nightBlue, 0)
				})
			}
			tab.Children(func() {
				title := ui.Text(c, section.label).FontSize(12).TextColor(nightMuted)
				if active {
					title.FontWeight(600).TextColor(nightText)
				}
				if tab.Hovered() || tab.FocusVisible() {
					title.TextColor(ui.Hex("#EFF2FF"))
				}
			})
			if tab.Clicked() && !active {
				d.goSettingsMiscSection(section.key)
			}
		}
	})
}

func (d *desktop) drawSettingsMisc(c *ui.Context) {
	state := &d.prefs.misc
	page := ui.Column(c).FillWidth().Grow(1).MinHeight(0).Gap(16)
	page.Children(func() {
		order := 0
		for index, section := range d.miscSections() {
			if state.section == section.key {
				order = index
			}
		}
		settingsNavigationPage(c, page, state.section, order).Gap(16).Children(func() {
			d.settingsScroll(c, "misc-content", 16, 0, func() {
				switch state.section {
				case "common":
					d.drawSettingsCommon(c)
				case "refresh":
					d.drawSettingsRefresh(c)
				case "protection":
					d.drawSettingsProtection(c)
				default:
					d.drawSettingsDisplay(c)
				}
			})
			if state.section != "refresh" {
				d.drawSettingsMiscActions(c)
			}
		})
	})
	d.drawSettingsRefreshDialog(c)
}

func settingsMiscButton(c *ui.Context, label string, quiet, disabled bool) bool {
	button := actionButton(c, label, 28, quiet, false, disabled).Padding(0, 10).Radius(5)
	button.Children(func() { ui.Text(c, label).FontSize(13).TextColor(nightText) })
	return button.Clicked()
}

func settingsMiscRemoveButton(c *ui.Context, label string, disabled bool) bool {
	button := actionButton(c, label, 28, true, false, disabled).Width(28).Radius(5)
	button.Children(func() { ui.Text(c, "−").FontSize(16).TextColor(nightMuted) })
	return button.Clicked()
}

func settingsMiscSection(c *ui.Context, label string, content func()) {
	ui.Row(c).FillWidth().Gap(24).AlignItems(ui.Start).Children(func() {
		ui.Text(c, label).Width(184).Shrink(0).Padding(9, 0, 0, 0).FontSize(17).FontWeight(600).LetterSpacing(-.3)
		ui.Column(c).Grow(1).MinWidth(0).Gap(6).Children(content)
	})
}

func settingsMiscField(c *ui.Context, label string, value *string, disabled bool) ui.Element {
	return ui.TextInput(c, value).Label(label).FontSize(13).FillWidth().Height(28).Radius(4).Border(1, nightLine).Background(ui.Hex("#202331")).PlaceholderColor(nightPlaceholder).Disabled(disabled)
}

var settingsMiscDropdownIcon = lineIcon(`<path d="m6 9 6 6 6-6"/>`)

func settingsMiscSelect(c *ui.Context, label string, value *string, choices []string, disabled bool) ui.Element {
	choices = slices.Clone(choices)
	if !slices.Contains(choices, *value) {
		choices = append(choices, *value)
	}
	width, height := c.Size()
	selectControl := ui.SelectBase(c, value)
	trigger := selectControl.Trigger.Label(label).FillWidth().Grow(1).MinWidth(0).Height(28).Padding(0, 8).Gap(6).
		Radius(4).Border(1, nightLine).Background(ui.Hex("#202331")).Disabled(disabled)
	trigger.Children(func() {
		ui.Text(c, *value).Grow(1).MinWidth(0).MaxLines(1).FontSize(13).TextColor(nightText)
		ui.Icon(c, settingsMiscDropdownIcon).Size(14, 14).Shrink(0).TextColor(nightMuted)
	})
	selectControl.Popup(func(panel ui.Element) {
		panel.Width(min(trigger.Bounds().W, max(80, width-32))).MaxWidth(max(80, width-32)).Padding(4).
			Background(nightSurface).Border(1, nightLine).Radius(5)
		ui.Scroll(c.Key("options")).FillWidth().MaxHeight(min(240, max(80, height-80))).Children(func() {
			ui.Column(c).FillWidth().Gap(2).Children(func() {
				for _, choice := range choices {
					item := selectControl.Item(choice).Label(choice).FillWidth().MinWidth(0).Padding(6, 10).Radius(4)
					if item.Highlighted() {
						item.Background(nightBlue).TextColor(nightBG)
					} else if choice == *value {
						item.Background(ui.Hex("#343C55"))
					}
					item.Children(func() { ui.Text(c, choice).FontSize(13).MinWidth(0).MaxLines(1) })
				}
			})
		})
	})
	return trigger
}

func (d *desktop) drawSettingsDisplay(c *ui.Context) {
	draft := &d.prefs.misc.display
	settingsMiscSection(c.Key("currency"), "Currency", func() {
		ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
			ui.Text(c, "Display currency").Width(128).Shrink(0).FontSize(13).TextColor(nightMuted)
			settingsMiscSelect(c.Key("currency-choice"), "Display currency", &draft.Currency, []string{"Provider currency", "CNY", "USD", "EUR", "JPY", "GBP", "HKD"}, d.prefs.saving)
		})
		ui.Text(c, "Choose Provider currency to keep each balance in its original unit.").FontSize(12).TextColor(nightMuted)
	})
	if draft.Currency == "Provider currency" {
		return
	}
	ui.Box(c).FillWidth().Height(1).Background(nightLine)
	settingsMiscSection(c.Key("rates"), "Manual exchange rates", func() {
		ui.Text(c, "Value of one unit of source currency in "+draft.Currency+".").FontSize(12).TextColor(nightMuted)
		ui.Row(c).FillWidth().Gap(14).Children(func() {
			ui.Text(c, "Source currency").Grow(1).FontSize(12).TextColor(nightMuted)
			ui.Text(c, "Rate in "+draft.Currency).Width(160).FontSize(12).TextColor(nightMuted)
			ui.Box(c).Width(28)
		})
		remove := -1
		for index := range draft.Rates {
			row := &draft.Rates[index]
			ui.Row(c.Key(index)).FillWidth().Gap(14).AlignItems(ui.Center).Children(func() {
				ui.Box(c).Grow(1).MinWidth(0).Children(func() {
					settingsMiscField(c.Key("source"), fmt.Sprintf("Source currency %d", index+1), &row.Currency, d.prefs.saving)
				})
				ui.Box(c).Width(160).Children(func() {
					settingsMiscField(c.Key("rate"), fmt.Sprintf("%s conversion rate", row.Currency), &row.Rate, d.prefs.saving)
				})
				if settingsMiscRemoveButton(c.Key("remove"), "Remove "+row.Currency+" conversion rate", d.prefs.saving) {
					remove = index
				}
			})
		}
		if remove >= 0 {
			draft.Rates = slices.Delete(draft.Rates, remove, remove+1)
		}
		if settingsMiscButton(c.Key("add-rate"), "Add rate", true, d.prefs.saving) {
			draft.Rates = append(draft.Rates, settingsRateDraft{})
		}
	})
	ui.Box(c).FillWidth().Height(1).Background(nightLine)
	settingsMiscSection(c.Key("preview"), "Balance preview", func() {
		label, source, converted := d.settingsBalancePreview(*draft)
		ui.Text(c, label).FontSize(12).TextColor(nightMuted)
		ui.Row(c).Gap(18).AlignItems(ui.Center).Children(func() {
			ui.Text(c, source).FontSize(23).FontWeight(500)
			ui.Text(c, "→").FontSize(18).TextColor(nightMuted)
			ui.Text(c, converted).FontSize(23).FontWeight(600)
		})
	})
}

func (d *desktop) settingsBalancePreview(draft settingsDisplayDraft) (string, string, string) {
	for _, account := range d.accounts {
		for _, balance := range account.Balances {
			switch balance.Unit {
			case "tokens", "credits", "requests", "searches", "unknown", "":
				continue
			}
			if !math.IsNaN(balance.Value) && !math.IsInf(balance.Value, 0) {
				label := d.labels[account.Account]
				if label == "" {
					label = account.Account
				}
				source := formatAmount(balance)
				if balance.Unit == draft.Currency || draft.Currency == "Provider currency" {
					return label, source, source
				}
				value, err := draft.value()
				if err != nil {
					return label, source, "Enter a valid rate"
				}
				if rate, ok := value.Rate[balance.Unit]; ok {
					converted := balance.Value * rate
					if !math.IsInf(converted, 0) && !math.IsNaN(converted) {
						return label, source, formatAmount(amount{Value: converted, Unit: value.Currency})
					}
					return label, source, "Rate is too large"
				}
				return label, source, "Add a " + balance.Unit + " rate"
			}
		}
	}
	return "A saved account balance will appear here.", "—", "—"
}

func (d *desktop) settingsProviderRefresh(id string) settingsRefresh {
	return d.prefs.doc.Refresh[id]
}

func (d *desktop) drawSettingsRefresh(c *ui.Context) {
	for _, custom := range []bool{true, false} {
		count := 0
		for _, provider := range accountSettingsProviders {
			value := d.settingsProviderRefresh(provider.id)
			if (value.MinIntervalSecs != nil || value.TTLSecs != nil) == custom {
				count++
			}
		}
		if count == 0 {
			continue
		}
		heading := "Provider defaults"
		if custom {
			heading = "Custom"
		}
		settingsMiscSection(c.Key(heading), heading, func() {
			ui.Row(c).FillWidth().Gap(12).Children(func() {
				ui.Text(c, "Provider").Grow(1).FontSize(11).TextColor(nightMuted)
				ui.Text(c, "Min. interval").Width(110).FontSize(11).TextColor(nightMuted)
				ui.Text(c, "Stale after").Width(100).FontSize(11).TextColor(nightMuted)
				ui.Box(c).Width(24)
			})
			for _, provider := range accountSettingsProviders {
				value := d.settingsProviderRefresh(provider.id)
				if (value.MinIntervalSecs != nil || value.TTLSecs != nil) != custom {
					continue
				}
				minimum, stale := value.DefaultMinIntervalSecs, value.DefaultTTLSecs
				if value.MinIntervalSecs != nil {
					minimum = *value.MinIntervalSecs
				}
				if value.TTLSecs != nil {
					stale = *value.TTLSecs
				}
				button := actionButton(c.Key(provider.id), "Edit "+provider.label+" frequency", 28, true, false, d.prefs.saving).FillWidth()
				button.Children(func() {
					ui.Row(c).FillWidth().Gap(12).AlignItems(ui.Center).Children(func() {
						ui.Text(c, provider.label).Grow(1).FontSize(13).FontWeight(500)
						ui.Text(c, settingsRefreshDuration(minimum)).Width(110).FontSize(13).TextColor(nightMuted)
						ui.Text(c, settingsRefreshDuration(stale)).Width(100).FontSize(13).TextColor(nightMuted)
						ui.Text(c, "›").Width(24).FontSize(16).TextColor(nightMuted)
					})
				})
				if button.Clicked() {
					d.prefs.misc.refresh = newSettingsRefreshDraft(provider.id, value, time.Now())
					d.prefs.misc.limitsOpen = true
				}
				ui.Box(c).FillWidth().Height(1).Background(nightLine.Alpha(.5))
			}
		})
		ui.Box(c).FillWidth().Height(1).Background(nightLine)
	}
}

func settingsRefreshDuration(seconds uint64) string {
	if seconds%60 == 0 && seconds != 0 {
		return fmt.Sprintf("%d min", seconds/60)
	}
	return fmt.Sprintf("%d sec", seconds)
}

func (d *desktop) drawSettingsRefreshDialog(c *ui.Context) {
	state := &d.prefs.misc
	if !state.limitsOpen {
		return
	}
	draft := &state.refresh
	label := draft.Provider
	for _, provider := range accountSettingsProviders {
		if provider.id == draft.Provider {
			label = provider.label
		}
	}
	dialog := settingsDialog(c.Key("refresh-limits-dialog"), &state.limitsOpen, 590, "Edit "+label+" frequency", func() {
		ui.Text(c, "Applies to every "+label+" account on this device.").FontSize(12).TextColor(nightMuted)
		ui.Row(c).FillWidth().Gap(20).AlignItems(ui.Center).Children(func() {
			ui.Column(c).Grow(1).Gap(4).Children(func() {
				ui.Text(c, "Override provider defaults").FontSize(14).FontWeight(500)
				ui.Text(c, fmt.Sprintf("Default minimum interval %d seconds · stale after %d seconds.", draft.Saved.DefaultMinIntervalSecs, draft.Saved.DefaultTTLSecs)).FontSize(12).TextColor(nightMuted)
			})
			if ui.Switch(c.Key("override"), &draft.Custom).Label("Override provider defaults").Disabled(d.prefs.saving).Changed() && !draft.Custom {
				draft.Minimum = strconv.FormatUint(draft.Saved.DefaultMinIntervalSecs, 10)
				draft.Stale = strconv.FormatUint(draft.Saved.DefaultTTLSecs, 10)
			}
		})
		ui.Row(c).FillWidth().Gap(20).AlignItems(ui.Start).Children(func() {
			ui.Column(c).Grow(1).Gap(6).Children(func() {
				ui.Text(c, "Minimum refresh interval (seconds)").FontSize(12).TextColor(nightMuted)
				settingsMiscField(c.Key("minimum"), "Minimum refresh interval in seconds", &draft.Minimum, !draft.Custom || d.prefs.saving)
				ui.Text(c, "Time between attempts for one account.").FontSize(12).TextColor(nightMuted)
			})
			ui.Column(c).Grow(1).Gap(6).Children(func() {
				ui.Text(c, "Mark data stale after (seconds)").FontSize(12).TextColor(nightMuted)
				settingsMiscField(c.Key("stale"), "Mark data stale after seconds", &draft.Stale, !draft.Custom || d.prefs.saving)
				ui.Text(c, "Measured from the last successful observation.").FontSize(12).TextColor(nightMuted)
			})
		})
		minimum, stale, err := draft.values()
		minimumSeconds, staleSeconds := draft.Saved.DefaultMinIntervalSecs, draft.Saved.DefaultTTLSecs
		if minimum != nil {
			minimumSeconds = *minimum
		}
		if stale != nil {
			staleSeconds = *stale
		}
		ui.Column(c).FillWidth().Padding(14, 16).Gap(12).Background(nightBG).Border(1, nightLine).Radius(5).Children(func() {
			ui.Text(c, "After a successful refresh at "+draft.Observed.Format("15:04:05")).FontSize(12).TextColor(nightMuted)
			ui.Row(c).FillWidth().Gap(20).Children(func() {
				for _, milestone := range []struct{ time, label string }{
					{draft.Observed.Format("15:04:05"), "Data observed"},
					{settingsRefreshClock(draft.Observed, minimumSeconds), "Next refresh allowed"},
					{settingsRefreshClock(draft.Observed, staleSeconds), "Data becomes stale"},
				} {
					ui.Column(c).Grow(1).Gap(3).Children(func() {
						clock := milestone.time
						if err != nil && milestone.label != "Data observed" {
							clock = "—"
						}
						ui.Text(c, clock).FontSize(21).FontWeight(600)
						ui.Text(c, milestone.label).FontSize(12).TextColor(nightMuted)
					})
				}
			})
		})
		if err != nil {
			ui.Text(c, err.Error()).FontSize(12).TextColor(nightRed)
		}
		if d.prefs.problem != nil {
			ui.Text(c, d.prefs.problem.Error()).FontSize(12).TextColor(nightRed).MaxLines(3)
		}
	}, func() {
		minimum, stale, err := draft.values()
		if settingsDialogButton(c.Key("cancel"), "Cancel", true, false, d.prefs.saving) {
			d.miscSettingsBack()
		}
		if settingsDialogButton(c.Key("save"), "Save changes", false, false, d.prefs.saving || d.prefs.conflict || err != nil || !draft.dirty()) {
			d.applySettings(map[string]any{"op": "set_refresh", "provider": draft.Provider, "min_interval_secs": minimum, "ttl_secs": stale}, func() {
				d.prefs.misc.limitsOpen = false
				d.startSettingsMisc()
				d.touchSettings()
			})
		}
	})
	if dialog.Dismissed() {
		if d.prefs.saving {
			state.limitsOpen = true
		} else {
			state.refresh = settingsRefreshDraft{}
		}
	}
}

func (d *desktop) drawSettingsCommon(c *ui.Context) {
	settingsMiscSection(c.Key("macos"), "macOS", func() {
		ui.Row(c).FillWidth().Height(34).Gap(14).AlignItems(ui.Center).Children(func() {
			ui.Text(c, "Hide Dock icon").Grow(1).FontSize(13).FontWeight(500)
			ui.Switch(c.Key("hide-dock-icon"), &d.prefs.misc.hideDockIcon).Label("Hide Dock icon").Disabled(d.prefs.saving)
		})
		ui.Text(c, "Double-click the menu bar icon to open Quorgi.").FontSize(12).TextColor(nightMuted)
	})
}

func (d *desktop) drawSettingsProtection(c *ui.Context) {
	draft := &d.prefs.misc.protection
	settingsMiscSection(c.Key("restriction"), "Refresh restriction", func() {
		ui.Row(c).FillWidth().Height(34).Gap(14).AlignItems(ui.Center).Children(func() {
			ui.Text(c, "Restrict refreshes by public IP").Grow(1).FontSize(13).FontWeight(500)
			ui.Switch(c.Key("enabled"), &draft.Enabled).Label("Restrict refreshes by public IP").Disabled(d.prefs.saving)
		})
		ui.Text(c, "Hold refreshes when the public IP is unknown or outside the allowed list.").FontSize(12).TextColor(nightMuted)
	})
	ui.Box(c).FillWidth().Height(1).Background(nightLine)
	settingsMiscSection(c.Key("addresses"), "Allowed IP addresses", func() {
		remove := -1
		for index := range draft.Addresses {
			ui.Row(c.Key(index)).FillWidth().Height(34).Gap(14).AlignItems(ui.Center).Children(func() {
				ui.Box(c).Grow(1).MinWidth(0).Children(func() {
					settingsMiscField(c.Key("address"), fmt.Sprintf("Allowed IP address %d", index+1), &draft.Addresses[index], !draft.Enabled || d.prefs.saving)
				})
				if settingsMiscRemoveButton(c.Key("remove"), fmt.Sprintf("Remove allowed IP address %d", index+1), !draft.Enabled || d.prefs.saving) {
					remove = index
				}
			})
		}
		if remove >= 0 {
			draft.Addresses = slices.Delete(draft.Addresses, remove, remove+1)
		}
		if settingsMiscButton(c.Key("add-address"), "Add address", true, !draft.Enabled || d.prefs.saving) {
			draft.Addresses = append(draft.Addresses, "")
		}
	})
	ui.Box(c).FillWidth().Height(1).Background(nightLine)
	settingsMiscSection(c.Key("lookup"), "IP lookup service", func() {
		ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
			ui.Text(c, "Lookup service").Width(128).FontSize(13).TextColor(nightMuted)
			settingsMiscSelect(c.Key("service"), "IP lookup service", &draft.Service, []string{"Default lookup service", "Custom endpoint"}, !draft.Enabled || d.prefs.saving)
		})
		if draft.Service == "Custom endpoint" {
			ui.Row(c).FillWidth().Height(39).Gap(10).AlignItems(ui.Center).Children(func() {
				ui.Text(c, "Endpoint URL").Width(128).FontSize(13).TextColor(nightMuted)
				settingsMiscField(c.Key("endpoint"), "Custom IP lookup URL", &draft.Endpoint, !draft.Enabled || d.prefs.saving)
			})
		}
		ui.Text(c, "The endpoint must return the public IP as plain text.").FontSize(12).TextColor(nightMuted)
	})
}

func (d *desktop) drawSettingsMiscActions(c *ui.Context) {
	state := &d.prefs.misc
	dirty := d.miscSettingsDirty()
	var validation error
	var value any
	switch state.section {
	case "protection":
		value, validation = state.protection.value()
	case "display":
		value, validation = state.display.value()
	}
	status := "Changes saved on this device."
	if dirty {
		status = "Unsaved changes"
	}
	statusColor := nightMuted
	if dirty && validation != nil {
		status, statusColor = validation.Error(), nightRed
	}
	if d.prefs.problem != nil {
		status, statusColor = d.prefs.problem.Error(), nightRed
	}
	ui.Row(c.Key("misc-actions")).FillWidth().Gap(12).AlignItems(ui.Center).Children(func() {
		ui.Text(c, status).Grow(1).MinWidth(0).FontSize(12).TextColor(statusColor).MaxLines(3)
		if settingsMiscButton(c.Key("discard"), "Discard changes", true, !dirty || d.prefs.saving) {
			d.startSettingsMisc()
			if !d.prefs.conflict {
				d.prefs.problem = nil
			}
			d.touchSettings()
		}
		if settingsMiscButton(c.Key("save"), "Save changes", false, !dirty || validation != nil || d.prefs.saving) {
			if state.section == "common" {
				d.saveDock()
				return
			}
			d.applySettings(map[string]any{"op": "set_" + state.section, state.section: value}, func() {
				d.startSettingsMisc()
				d.touchSettings()
			})
		}
	})
}
