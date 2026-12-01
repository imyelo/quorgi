package main

import (
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"

	"github.com/egoist/mygo/ui"
)

// drawExpandedAccount is the readings column inside the selected account row.
// The ledger owns its fixed account identity and neighboring previews.
func drawExpandedAccount(c *ui.Context, account accountSnapshot, measured ...func(float32)) {
	width, _ := c.Size()
	density := windowWidthFraction(width)
	windowWidth, resetWidth := float32(80)+45*density, float32(140)+114*density
	ui.Scroll(c.Key("expanded-readings-" + account.Account)).Grow(1).MinWidth(0).FillHeight().MinHeight(0).KeepScrollbars(true).
		Transition(accountContentTransition(c)).Children(func() {
		ui.Column(c).FillWidth().Shrink(0).FontFeatures("tnum").Draw(func(_ *ui.Painter, bounds ui.Rect) {
			if len(measured) > 0 {
				measured[0](bounds.H)
			}
		}).Children(func() {
			if message := accountDiagnostic(account); message != "" {
				color := nightMuted
				if account.Status != "held" {
					color = ui.Hex("#FF9E64")
				}
				ui.Text(c, message).FontSize(12).TextColor(color).Padding(0, 0, 12, 0).Selectable()
			}
			ui.Row(c).FillWidth().Height(36).Gap(accountTableInset).FontSize(12).FontWeight(600).TextColor(nightMuted).Children(func() {
				ui.Text(c, "Window").Width(windowWidth).Shrink(0)
				ui.Text(c, "Remaining").Grow(1).MinWidth(0)
				ui.Text(c, "Resets in").Width(resetWidth).Shrink(0)
			})
			ui.Box(c).FillWidth().Height(1).Background(ui.Hex("#343950"))
			hasReadings := false
			row := func(part, name, deadline string, reading func()) {
				if hasReadings {
					ui.Box(c).FillWidth().Height(1).Background(ui.Hex("#343950"))
				}
				ui.Row(c).FillWidth().MinHeight(103).Padding(18, 0).Gap(accountTableInset).AlignItems(ui.Center).Children(func() {
					ui.Text(c, name).Width(windowWidth).Shrink(0).FontSize(17).FontWeight(600).TextColor(nightText).
						Transition(accountPartTransition(account.Account, part+"-name"))
					ui.Column(c).Grow(1).MinWidth(0).Gap(6).Children(reading)
					ui.Text(c, deadline).Width(resetWidth).Shrink(0).FontSize(20).FontWeight(500).TextColor(nightText).
						Transition(accountPartTransition(account.Account, part+"-reset"))
				})
				hasReadings = true
			}
			for index, window := range account.Windows {
				deadline := windowCountdown(window, c.Now())
				if window.Kind == "allowance" && window.ExpiresAt != nil && window.ExpiresAt.After(c.Now()) {
					deadline = "Expires in " + deadline
				}
				part := fmt.Sprintf("window-%d", index)
				row(part, windowName(window), deadline, func() {
					if percent, known := remainingPercent(window); known {
						color := quotaColor(percent)
						ui.Row(c).FillWidth().Gap(18).Children(func() {
							ui.Box(c).Grow(1).MinWidth(0).MaxWidth(244).Transition(accountPartTransition(account.Account, part+"-meter")).
								Children(func() { drawQuotaScale(c, percent, color) })
							ui.Text(c, windowPercent(window)).Shrink(0).FontSize(32).FontWeight(600).LetterSpacing(-1.3).TextColor(color).
								Transition(accountPartTransition(account.Account, part+"-value"))
						})
						if window.Remaining != nil || window.Used != nil || window.Limit != nil {
							ui.Text(c, windowRemaining(window)).FontSize(12).TextColor(nightMuted).Selectable()
						}
					} else if remaining, known := remainingAmount(window); known {
						ui.Text(c, formatAmount(remaining)).FontSize(28).FontWeight(600).TextColor(nightText).Selectable().
							Transition(accountPartTransition(account.Account, part+"-value"))
					} else {
						ui.Text(c, windowRemaining(window)).FontSize(24).FontWeight(500).TextColor(nightMuted).Selectable().
							Transition(accountPartTransition(account.Account, part+"-value"))
					}
				})
			}
			balances := account.displayedBalances()
			for index, balance := range balances {
				part := fmt.Sprintf("balance-%d", index)
				row(part, "Balance", "—", func() {
					ui.Text(c, formatAmount(balance)).FontSize(28).FontWeight(600).TextColor(nightText).Selectable().
						Transition(accountPartTransition(account.Account, part+"-value"))
				})
			}
			if account.Unlimited {
				row("unlimited", "Allowance", "—", func() {
					ui.Text(c, "Unlimited").FontSize(28).FontWeight(600).TextColor(nightText).Transition(accountPartTransition(account.Account, "unlimited-value"))
				})
			}
			if len(account.Windows) == 0 && len(balances) == 0 && !account.Unlimited {
				row("unknown", "—", "—", func() { ui.Text(c, "No usage reported yet").FontSize(14).TextColor(nightMuted) })
			}
			if account.ResetCards != nil {
				ui.Box(c).FillWidth().Height(1).Background(ui.Hex("#343950"))
				ui.Column(c).FillWidth().Padding(22, 0, 0, 0).Gap(12).Children(func() {
					ui.Text(c, "Reset cards").FontSize(14).FontWeight(600).TextColor(nightText)
					unknown := int(account.ResetCards.Count) - len(account.ResetCards.Cards)
					if unknown > 0 {
						ui.Textf(c, "%d cards · %d expiry unknown", account.ResetCards.Count, unknown).FontSize(12).TextColor(nightMuted)
					} else if len(account.ResetCards.Cards) == 0 {
						ui.Textf(c, "%d cards", account.ResetCards.Count).FontSize(12).TextColor(nightMuted)
					}
					for index, card := range account.ResetCards.Cards {
						status := card.Status
						if status == "" {
							status = "Status unreported"
						} else {
							status = strings.ToUpper(status[:1]) + status[1:]
						}
						expiry := "No expiry"
						tint := nightMuted
						if card.ExpiresAt != nil {
							expiry = formatResetCardExpiry(*card.ExpiresAt)
							if card.expiresSoon(c.Now()) {
								tint = nightAmber
							}
						}
						ui.Row(c).FillWidth().Gap(12).Children(func() {
							ui.Text(c, status).FontSize(12).TextColor(nightMuted)
							ui.Text(c, expiry).FontSize(13).TextColor(tint).
								Transition(accountPartTransition(account.Account, fmt.Sprintf("reset-card-%d-expiry", index)))
						})
					}
				})
			}
		})
	})
}

// The card detail uses year-day-month order and the system's local clock.
func formatResetCardExpiry(expiry time.Time) string {
	local := expiry.Local()
	return fmt.Sprintf("%04d-%02d-%02d %02d:%02d", local.Year(), local.Day(), local.Month(), local.Hour(), local.Minute())
}

func (card resetCard) expiresSoon(now time.Time) bool {
	if card.ExpiresAt == nil {
		return false
	}
	left := card.ExpiresAt.Sub(now)
	return left >= 0 && left <= 72*time.Hour
}

func quotaColor(percent float64) ui.Color {
	switch {
	case percent < 15:
		return nightRed
	case percent < 40:
		return nightAmber
	default:
		return nightBlue
	}
}

func compactQuotaColor(percent float64) ui.Color {
	if percent >= 40 {
		return ui.Hex("#A7BFFF")
	}
	return quotaColor(percent)
}

func accountDiagnostic(account accountSnapshot) string {
	if account.Error == nil {
		return ""
	}
	account.Stale = false
	message := strings.TrimSpace(account.Error.Message)
	if strings.EqualFold(message, accountState(account)) {
		return ""
	}
	return message
}

func drawQuotaScale(c *ui.Context, percent float64, color ui.Color) {
	ui.Box(c).FillWidth().Height(16).Label("Remaining quota").Draw(func(p *ui.Painter, r ui.Rect) {
		if r.W <= 0 {
			return
		}
		// Keep at least two points of ink per division. Wide meters retain the
		// original 50 divisions; narrow meters reduce density instead of vanishing.
		count := max(1, min(50, int((r.W+2)/4)))
		filled := int(math.Round(math.Max(0, math.Min(100, percent)) / 100 * float64(count)))
		barWidth := (r.W - float32(count-1)*2) / float32(count)
		for index := 0; index < count; index++ {
			height := float32(11)
			if index%max(1, count/10) == 0 {
				height = 16
			}
			fill := nightLine
			if index < filled {
				fill = color
			}
			p.Fill(ui.Rect{X: r.X + float32(index)*(barWidth+2), Y: r.Y + (16-height)/2, W: barWidth, H: height}, fill, 1)
		}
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

func remainingAmount(window usageWindow) (amount, bool) {
	if window.Remaining != nil {
		return *window.Remaining, true
	}
	if window.Limit != nil && window.Used != nil && window.Limit.Unit == window.Used.Unit {
		return amount{Value: math.Max(0, window.Limit.Value-window.Used.Value), Unit: window.Limit.Unit}, true
	}
	return amount{}, false
}

func windowName(window usageWindow) string {
	if window.Name != "" {
		return window.Name
	}
	return window.ID
}

func windowRemaining(window usageWindow) string {
	if remaining, ok := remainingAmount(window); ok {
		return formatAmount(remaining)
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

func (a accountSnapshot) displayedBalances() []amount {
	balances := visibleBalances(a.Balances)
	for i, value := range balances {
		if a.display.Currency == "" || a.display.Currency == value.Unit {
			continue
		}
		if rate, ok := a.display.Rate[value.Unit]; ok {
			balances[i] = amount{Value: value.Value * rate, Unit: a.display.Currency}
		}
	}
	return balances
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
