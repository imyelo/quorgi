package main

import (
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"

	"github.com/egoist/mygo/ui"
)

func drawAccounts(c *ui.Context, accounts []accountSnapshot, labels map[string]string) {
	t := c.Theme()
	ui.Column(c).FillWidth().Gap(24).FontFeatures("tnum").Children(func() {
		for _, account := range accounts {
			ui.Column(c).Key(account.Account).FillWidth().Gap(12).Children(func() {
				label := labels[account.Account]
				if label == "" {
					label = account.Account
				}
				ui.Row(c).Gap(16).AlignItems(ui.Start).Children(func() {
					ui.Column(c).Grow(1).MinWidth(0).Gap(4).Children(func() {
						ui.Text(c, label).FontSize(18).Bold().Selectable()
						metadata := account.Provider
						if account.Plan != "" {
							metadata += " · " + account.Plan
						}
						ui.Text(c, metadata).TextColor(t.TextMuted)
					})
					ui.Column(c).Width(164).Shrink(0).Gap(4).AlignItems(ui.End).Children(func() {
						color := t.TextMuted
						if account.Status != "ok" && account.Status != "held" {
							color = t.Danger
						}
						ui.Text(c, accountState(account)).TextColor(color)
						ui.Text(c, observedAge(account.ObservedAt, c.Now())).FontSize(12).TextColor(t.TextMuted)
					})
				})
				if account.Error != nil && account.Error.Message != "" {
					color := t.Danger
					if account.Status == "held" {
						color = t.TextMuted
					}
					ui.Text(c, account.Error.Message).TextColor(color).Selectable()
				}
				if len(account.Windows) > 0 {
					ui.Column(c).Gap(10).Children(func() {
						ui.Row(c).Gap(20).TextColor(t.TextMuted).Children(func() {
							ui.Text(c, "Window").Grow(1).MinWidth(0)
							ui.Text(c, "Remaining").Width(244).Shrink(0).TextAlign(ui.End)
							ui.Text(c, "Resets / expires").Width(112).Shrink(0).TextAlign(ui.End)
						})
						ui.Divider(c)
						for _, window := range account.Windows {
							drawWindow(c, window)
						}
					})
				}
				for _, balance := range visibleBalances(account.Balances) {
					ui.Row(c).Gap(16).Children(func() {
						ui.Text(c, "Balance").Grow(1).TextColor(t.TextMuted)
						ui.Text(c, formatAmount(balance)).Bold().Selectable()
					})
				}
				if account.Unlimited {
					ui.Text(c, "Unlimited usage").TextColor(t.TextMuted)
				}
				if account.ResetCards != nil {
					ui.Textf(c, "Reset cards · %d", account.ResetCards.Count).TextColor(t.TextMuted)
					for _, card := range account.ResetCards.Cards {
						detail := card.Status
						if card.ExpiresAt != nil {
							detail += " · expires " + card.ExpiresAt.Local().Format("Jan 2, 2006 15:04")
						}
						ui.Text(c, detail).FontSize(12).TextColor(t.TextMuted)
					}
				}
				if len(account.Windows) == 0 && len(account.Balances) == 0 && !account.Unlimited {
					ui.Text(c, "No usage reported yet").TextColor(t.TextMuted)
				}
				ui.Divider(c)
			})
		}
	})
}

func drawWindow(c *ui.Context, window usageWindow) {
	name := window.Name
	if name == "" {
		name = window.ID
	}
	ui.Row(c).Gap(20).AlignItems(ui.Start).Children(func() {
		ui.Text(c, name).Grow(1).MinWidth(0)
		ui.Column(c).Width(244).Shrink(0).Gap(6).Children(func() {
			value, known := remainingPercent(window)
			if known {
				ui.Row(c).Gap(12).Children(func() {
					ui.Progress(c, value/100).Grow(1).Height(4).Label(name + " remaining quota")
					ui.Text(c, windowPercent(window)).Width(62).Shrink(0).TextAlign(ui.End)
				})
			}
			measurement := windowRemaining(window)
			if measurement != "—" || !known {
				ui.Text(c, measurement).TextAlign(ui.End).Selectable()
			}
		})
		ui.Text(c, windowCountdown(window, c.Now())).Width(112).Shrink(0).TextAlign(ui.End)
	})
}

func accountState(account accountSnapshot) string {
	state := "Awaiting refresh"
	switch account.Status {
	case "ok":
		if account.Stale {
			return "Stale"
		}
		return "Up to date"
	case "unauthenticated":
		state = "Sign-in required"
	case "rate_limited":
		state = "Rate limited"
	case "unavailable":
		state = "Unavailable"
	case "misconfigured":
		state = "Check configuration"
	case "held":
		state = "Refresh held"
	}
	if account.Stale {
		state += " · stale"
	}
	return state
}

func observedAge(observed *time.Time, now time.Time) string {
	if observed == nil {
		return "Never observed"
	}
	age := now.Sub(*observed)
	if age < time.Minute {
		return "Observed just now"
	}
	return "Observed " + compactDuration(age) + " ago"
}

func windowRemaining(window usageWindow) string {
	if window.Remaining != nil {
		return formatAmount(*window.Remaining)
	}
	if window.Limit != nil && window.Used != nil && window.Limit.Unit == window.Used.Unit {
		return formatAmount(amount{Value: math.Max(0, window.Limit.Value-window.Used.Value), Unit: window.Limit.Unit})
	}
	var measured []string
	if window.Used != nil {
		measured = append(measured, "Used "+formatAmount(*window.Used))
	}
	if window.Limit != nil {
		measured = append(measured, "Limit "+formatAmount(*window.Limit))
	}
	if len(measured) > 0 {
		return strings.Join(measured, "\n")
	}
	return "—"
}

func windowPercent(window usageWindow) string {
	value, known := remainingPercent(window)
	if !known {
		return "—"
	}
	return strings.TrimSuffix(strings.TrimSuffix(fmt.Sprintf("%.1f", value), "0"), ".") + "%"
}

func remainingPercent(window usageWindow) (float64, bool) {
	var value float64
	switch {
	case window.RemainingPercent != nil:
		value = *window.RemainingPercent
	case window.UsedPercent != nil:
		value = 100 - *window.UsedPercent
	default:
		return 0, false
	}
	if math.IsNaN(value) || math.IsInf(value, 0) {
		return 0, false
	}
	return math.Max(0, math.Min(100, value)), true
}

func windowCountdown(window usageWindow, now time.Time) string {
	deadline := window.ResetsAt
	if window.Kind == "allowance" {
		deadline = window.ExpiresAt
	}
	if deadline == nil {
		return "—"
	}
	if !deadline.After(now) {
		if window.Kind == "allowance" {
			return "Expired"
		}
		return "Now"
	}
	return compactDuration(deadline.Sub(now))
}

func compactDuration(duration time.Duration) string {
	seconds := int64(duration.Seconds())
	switch {
	case seconds >= 86400:
		return fmt.Sprintf("%dd %dh", seconds/86400, seconds%86400/3600)
	case seconds >= 3600:
		return fmt.Sprintf("%dh %dm", seconds/3600, seconds%3600/60)
	case seconds >= 60:
		return fmt.Sprintf("%dm", seconds/60)
	default:
		return "<1m"
	}
}

func formatAmount(value amount) string {
	if math.IsNaN(value.Value) || math.IsInf(value.Value, 0) {
		return "—"
	}
	switch value.Unit {
	case "USD":
		return fmt.Sprintf("$%.2f", value.Value)
	case "CNY", "JPY":
		return fmt.Sprintf("¥%.2f %s", value.Value, value.Unit)
	case "EUR":
		return fmt.Sprintf("€%.2f", value.Value)
	case "GBP":
		return fmt.Sprintf("£%.2f", value.Value)
	case "unknown", "":
		return strconv.FormatFloat(value.Value, 'f', -1, 64)
	case "tokens", "credits", "requests", "searches":
		return strconv.FormatFloat(value.Value, 'f', -1, 64) + " " + value.Unit
	default:
		return fmt.Sprintf("%.2f %s", value.Value, value.Unit)
	}
}

func visibleBalances(balances []amount) []amount {
	hasValue := false
	for _, balance := range balances {
		if !math.IsNaN(balance.Value) && !math.IsInf(balance.Value, 0) && balance.Value != 0 {
			hasValue = true
		}
	}
	var visible []amount
	for _, balance := range balances {
		if !math.IsNaN(balance.Value) && !math.IsInf(balance.Value, 0) && (!hasValue || balance.Value != 0) {
			visible = append(visible, balance)
		}
	}
	return visible
}
