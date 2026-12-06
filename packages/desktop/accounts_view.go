package main

import (
	"fmt"
	"math"
	"sort"
	"strings"
	"time"

	"github.com/egoist/mygo/ui"
)

func accountLabel(account accountSnapshot, labels map[string]string) string {
	if label := labels[account.Account]; label != "" {
		return label
	}
	return account.Account
}

func providerName(id string) string {
	switch id {
	case "codex":
		return "Codex"
	case "zai":
		return "Z.ai"
	case "deepseek":
		return "DeepSeek"
	case "pen":
		return "Pen"
	case "newapi":
		return "New API"
	case "opencode-go":
		return "OpenCode Go"
	case "minimax":
		return "MiniMax"
	case "antigravity":
		return "Antigravity"
	case "qianwen":
		return "Qianwen"
	case "magpie":
		return "Magpie"
	default:
		return id
	}
}

func accountMetadata(account accountSnapshot) string {
	metadata := providerName(account.Provider)
	if account.Plan != "" {
		metadata += " · " + account.Plan
	}
	return metadata
}

type accountColumns struct {
	identity, window, reset, banked, age float32
}

const (
	ledgerViewportInset         = 18
	ledgerContentInset          = 24
	accountTableInset   float32 = 12
)

var overviewColumns = accountColumns{identity: 205, window: 125, reset: 124, banked: 125, age: 130}
var previewColumns = accountColumns{identity: 205, window: 125, reset: 124, age: 130}

func drawAccountsOverview(c *ui.Context, accounts []accountSnapshot, labels map[string]string, busy bool, readingStatus string, refresh, openSettings func(), selectAccount func(string), fitHeight func(float32)) {
	n := navigationState(c)
	rememberAccountOrder(n, accounts)
	if n.activeID != "" {
		n.returnFocus = n.activeID
		n.activeID = ""
	}
	ui.Column(c.Key("accounts-overview-stage")).FillWidth().Grow(1).MinHeight(0).Padding(12, ledgerContentInset).FontFeatures("tnum").Transition(ui.ElementTransition{Duration: accountNavigationDuration, Enter: &ui.Motion{Opacity: 0}, Exit: &ui.Motion{Opacity: 0}}).Children(func() {
		ui.Row(c).FillWidth().Height(80).Shrink(0).Gap(10).AlignItems(ui.Center).Children(func() {
			ui.Text(c, "All accounts").FontSize(25).FontWeight(600).TextColor(nightText)
			ui.Textf(c, "%d", len(accounts)).FontSize(14).TextColor(nightMuted)
			ui.Box(c).Grow(1)
			ui.Text(c, readingStatus).FontSize(9).TextColor(nightMuted)
			if iconButton(c.Key("overview-refresh"), "Refresh", refreshIcon, busy) {
				refresh()
			}
			if iconButton(c.Key("open-settings"), "Open settings", settingsIcon, false) {
				openSettings()
			}
		})
		table := ui.ScrollHorizontal(c.Key("overview-table-scroll")).FillWidth().Grow(1).MinHeight(0)
		overviewHorizontalScrollbar(c, table)
		tableWidth := accountTableWidth(c, table, 800)
		columns := overviewColumns
		scale := min(float32(1), tableWidth/978)
		columns.identity *= scale
		columns.window *= scale
		columns.reset *= scale
		columns.banked *= scale
		columns.age *= scale
		table.Children(func() {
			ui.Column(c).FillHeight().Width(tableWidth).Shrink(0).MinHeight(0).Children(func() {
				drawAccountHeadings(c, columns)
				overviewDivider(c)
				_, windowH := c.Size()
				var chrome float32
				ui.Scroll(c.Key("overview-rows")).FillWidth().Grow(1).MinHeight(0).KeepScrollbars(true).TrackScroll(&n.overview).
					Draw(func(_ *ui.Painter, r ui.Rect) { chrome = windowH - r.H }).Children(func() {
					ui.Column(c).FillWidth().Shrink(0).Draw(func(_ *ui.Painter, r ui.Rect) {
						if fitHeight != nil {
							fitHeight(chrome + r.H)
						}
					}).Children(func() {
						for index, account := range accounts {
							readings := overviewReadings(account, c.Now())
							rowHeight, padding := float32(53), float32(10)
							if len(readings) > 1 {
								rowHeight, padding = 60, 8
							}
							row := ui.Row(c.Key("overview-"+account.Account)).FillWidth().MinHeight(rowHeight).Padding(padding, accountTableInset).AlignItems(ui.Center).
								Role(ui.RoleButton).Focusable().Label("Open " + accountLabel(account, labels)).OnClick(func() { navigateAccount(c, account.Account, selectAccount) })
							if row.Hovered() {
								row.Background(ui.Hex("#24283B"))
							}
							if n.returnFocus == account.Account {
								row.Focus(ui.FocusOptions{PreventScroll: true})
								n.returnFocus = ""
							}
							row.Children(func() { drawCompactAccount(c, account, labels, columns, readings) })
							if index+1 < len(accounts) {
								overviewDivider(c)
							}
						}
					})
				})
			})
		})
	})
}

// Keep the bar reachable by mouse at the table edge. Trackpad scrolling shows
// it briefly even when the pointer stays parked over the middle of the table.
func overviewHorizontalScrollbar(c *ui.Context, table ui.Element) {
	type indicator struct {
		scroll ui.ScrollState
		lastX  float32
		until  time.Time
	}
	state := ui.Local(table, "horizontal-indicator", func() indicator { return indicator{} })
	table.TrackScroll(&state.scroll)
	if state.lastX != state.scroll.X {
		state.lastX = state.scroll.X
		state.until = c.Now().Add(800 * time.Millisecond)
	}
	remaining := state.until.Sub(c.Now())
	if remaining > 0 {
		c.After(remaining)
	}
	_, y, hovered := table.PointerPosition()
	nearEdge := hovered && y >= table.Bounds().H-12
	table.Scrollbars(nearEdge || remaining > 0)
}

func drawAccountHeadings(c *ui.Context, columns accountColumns) {
	ui.Row(c).FillWidth().Height(31).Shrink(0).Padding(0, accountTableInset).AlignItems(ui.Center).FontSize(12).FontWeight(600).TextColor(nightMuted).Children(func() {
		ui.Text(c, "Account").Width(columns.identity).Shrink(0)
		ui.Text(c, "Window").Width(columns.window).Shrink(0)
		ui.Text(c, "Remaining / balance").Grow(1).MinWidth(0)
		ui.Text(c, "Resets in").Width(columns.reset).Shrink(0)
		if columns.banked > 0 {
			ui.Text(c, "Banked resets").Width(columns.banked).Shrink(0)
		}
		ui.Text(c, "Last observed").Width(columns.age).Shrink(0)
	})
}

func drawCompactAccount(c *ui.Context, account accountSnapshot, labels map[string]string, columns accountColumns, readings []overviewReading) {
	ui.Column(c).Width(columns.identity).Shrink(0).Gap(3).Children(func() {
		ui.Text(c, accountLabel(account, labels)).Transition(accountPartTransition(account.Account, "name")).FontSize(14).FontWeight(600).TextColor(nightText).MaxLines(1)
		ui.Text(c, accountMetadata(account)).Transition(accountPartTransition(account.Account, "provider")).FontSize(11).TextColor(nightMuted).MaxLines(1)
	})
	ui.Column(c).Width(columns.window).Shrink(0).Gap(3).Children(func() {
		for _, reading := range readings {
			ui.Text(c, reading.name).Transition(accountPartTransition(account.Account, reading.part+"-name")).Height(20).FontSize(13).TextColor(nightMuted).MaxLines(1)
		}
	})
	ui.Column(c).Grow(1).MinWidth(0).Padding(0, accountTableInset, 0, 0).Gap(3).Children(func() {
		for _, reading := range readings {
			ui.Row(c).Height(20).Gap(10).AlignItems(ui.Center).Children(func() {
				color := nightText
				if reading.percent != nil {
					color = quotaColor(*reading.percent)
					ui.Progress(c, *reading.percent/100).Transition(accountPartTransition(account.Account, reading.part+"-meter")).Width(compactMeterWidth(c)).Shrink(0).Height(4).Radius(2).Background(ui.Hex("#41465E")).TextColor(color).Label(reading.name + " remaining quota")
				}
				ui.Text(c, reading.value).Transition(accountPartTransition(account.Account, reading.part+"-value")).FontSize(14).FontWeight(600).TextColor(color).MaxLines(1).Grow(1).MinWidth(0)
			})
		}
	})
	ui.Column(c).Width(columns.reset).Shrink(0).Gap(3).TextColor(nightMuted).Children(func() {
		for _, reading := range readings {
			text := ui.Text(c, reading.countdown).Transition(accountPartTransition(account.Account, reading.part+"-reset")).Height(20).FontSize(12)
			if reading.countdownTint.A != 0 {
				text.TextColor(reading.countdownTint)
			}
		}
	})
	if columns.banked > 0 {
		drawBankedResets(c, account, columns.banked)
	}
	ui.Column(c).Width(columns.age).Shrink(0).Gap(3).Children(func() {
		age := ui.Text(c, overviewObservedAge(account.ObservedAt, c.Now())).FontSize(12).TextColor(nightMuted)
		if account.Status == "ok" {
			age.Transition(accountPartTransition(account.Account, "observation"))
		}
		if account.Status != "ok" || account.Stale {
			ui.Text(c, accountState(account)).Transition(accountPartTransition(account.Account, "observation")).FontSize(11).TextColor(overviewStatusColor(account)).MaxLines(2)
		}
	})
}

const (
	expandedPreviewHeight  = 70
	expandedContentPadding = 25
	expandedDividerHeight  = 1
)

type expandedMeasurement struct {
	account            string
	identity, readings float32
}

func drawExpandedAccountList(c *ui.Context, accounts []accountSnapshot, labels map[string]string, selectedID string, selectAccount func(string), measured ...func(float32)) {
	if len(accounts) == 0 {
		return
	}
	n := navigationState(c)
	rememberAccountOrder(n, accounts)
	index := n.index(selectedID)
	if index < 0 {
		return
	}
	if n.activeID != selectedID {
		n.focusBack = true
		n.activeID = selectedID
	}
	heights := ui.Local(c.Root(), "expanded-height", func() expandedMeasurement { return expandedMeasurement{} })
	if heights.account != selectedID {
		*heights = expandedMeasurement{account: selectedID}
	}
	padding := float32(2 * expandedContentPadding)
	if index > 0 {
		padding += expandedPreviewHeight + expandedDividerHeight
	}
	if index+1 < len(accounts) {
		padding += expandedPreviewHeight + expandedDividerHeight
	}
	reportHeight := func(column int, height float32) {
		if column == 0 {
			heights.identity = height
		} else {
			heights.readings = height
		}
		if len(measured) > 0 {
			measured[0](max(heights.identity, heights.readings) + padding)
		}
	}
	ui.Column(c.Key("expanded-account-list")).Fill().MinHeight(0).FontFeatures("tnum").Children(func() {
		if index > 0 {
			drawAccountPreview(c.Key("previous-preview"), accounts[index-1], labels, true, selectAccount)
			overviewDivider(c)
		}
		account := accounts[index]
		content := ui.Column(c.Key("expanded-content")).FillWidth().Grow(1).MinHeight(0)
		windowWidth, _ := c.Size()
		fraction := windowWidthFraction(windowWidth)
		// Fallback sans-serif fonts on Linux can be wider than the 146px compact baseline.
		// Widen the identity column to fit and absorb the difference from side padding.
		referenceWidth, _ := c.MeasureText(0, ui.Span{Text: "Antigravity", Size: 30, Weight: 600, LetterSpacing: -1.3})
		minIdentityWidth := min(float32(205), max(float32(146), float32(math.Ceil(float64(referenceWidth)))))
		identityWidth := minIdentityWidth + (205-minIdentityWidth)*fraction
		sidePadding := max(float32(0), 24-(minIdentityWidth-146)*(1-fraction)/2)
		content.Children(func() {
			ui.Row(c).Fill().MinHeight(0).Padding(expandedContentPadding, sidePadding).Gap(24).AlignItems(ui.Start).Children(func() {
				ui.Column(c.Key("identity-"+account.Account)).Width(identityWidth).Shrink(0).Padding(32, 0, 0, 0).Gap(8).Draw(func(_ *ui.Painter, bounds ui.Rect) { reportHeight(0, bounds.H) }).Children(func() {
					back := actionButton(c.Key("detail-back"), "Back to all accounts", 32, false, false, false).Width(32).Tooltip("Back to all accounts")
					back.Children(func() { ui.Icon(c, backIcon).Size(17, 17).TextColor(nightMuted) })
					focusAccountBack(c, back)
					if back.Clicked() {
						navigateAccount(c, "", selectAccount)
					}
					ui.Text(c, accountLabel(account, labels)).Transition(accountPartTransition(account.Account, "name")).FontSize(30).FontWeight(600).LetterSpacing(-1.3).TextColor(nightText).FillWidth().MinWidth(0).MaxLines(3).Tooltip(accountLabel(account, labels))
					ui.Text(c, accountMetadata(account)).Transition(accountPartTransition(account.Account, "provider")).FontSize(14).TextColor(nightMuted).FillWidth().MinWidth(0).MaxLines(3)
					ui.Column(c).Padding(20, 0, 0, 0).Gap(6).Children(func() {
						if account.Status != "ok" || account.Stale {
							ui.Text(c, accountState(account)).Transition(accountPartTransition(account.Account, "observation")).FontSize(13).TextColor(overviewStatusColor(account))
						}
						observation := overviewObservedAge(account.ObservedAt, c.Now())
						if account.Status != "ok" && account.ObservedAt != nil {
							observation = "Last success at " + account.ObservedAt.Local().Format("15:04")
						}
						observed := ui.Text(c, observation).FontSize(12).TextColor(nightMuted)
						if account.Status == "ok" {
							observed.Transition(accountPartTransition(account.Account, "observation"))
						}
					})
				})
				drawExpandedAccount(c, account, func(height float32) { reportHeight(1, height) })
			})
		})
		if index+1 < len(accounts) {
			overviewDivider(c)
			drawAccountPreview(c.Key("next-preview"), accounts[index+1], labels, false, selectAccount)
		}
	})
}

func drawAccountPreview(c *ui.Context, account accountSnapshot, labels map[string]string, previous bool, selectAccount func(string)) {
	direction, arrow := "Next", accountNextIcon
	if previous {
		direction, arrow = "Previous", accountPreviousIcon
	}
	preview := ui.Row(c).FillWidth().Height(expandedPreviewHeight).Shrink(0).Padding(0, 24).AlignItems(ui.Center).Clip().Cursor(ui.CursorPointer).
		Role(ui.RoleButton).Focusable().Label(direction + " account: " + accountLabel(account, labels)).OnClick(func() { navigateAccount(c, account.Account, selectAccount) })
	opacity := float32(.88)
	if preview.Hovered() || preview.FocusVisible() {
		preview.Background(ui.Hex("#24283B"))
		opacity = 1
	}
	preview.Children(func() {
		ui.Row(c).FillWidth().AlignItems(ui.Center).Opacity(opacity).Children(func() {
			readings := overviewReadings(account, c.Now())
			if len(readings) > 2 {
				readings = []overviewReading{readings[0], {name: fmt.Sprintf("+%d more readings", len(readings)-1)}}
			}
			drawCompactAccount(c, account, labels, compactPreviewColumns(c), readings)
		})
		angle := float32(180)
		if previous {
			angle = 0
		}
		ui.Box(c).Absolute().Top(0).Left(0).WidthPercent(100).Height(expandedPreviewHeight).HitTest(func(float32, float32, ui.Rect) bool { return false }).LinearGradient(ui.LinearGradient{Angle: angle, Stops: []ui.GradientStop{{Color: ui.Hex("#1A1B260C"), At: 0}, {Color: ui.Hex("#1A1B2655"), At: .55}, {Color: ui.Hex("#1A1B26F0"), At: 1}}})
		ui.Icon(c, arrow).Absolute().Top(27).Right(13).Size(16, 16).TextColor(nightMuted)
	})
}

var accountPreviousIcon = lineIcon(`<path d="m6 15 6-6 6 6"/>`)
var accountNextIcon = lineIcon(`<path d="m6 9 6 6 6-6"/>`)

// Each displayed date retains its source card for the transition into Expanded.
type bankedExpiry struct {
	label     string
	expiresAt *time.Time
	cardIndex int
	count     int
	soon      bool
}

func bankedResetSummary(cards *resetCards, now time.Time) []bankedExpiry {
	if cards == nil || cards.Count == 0 {
		return []bankedExpiry{{label: "—"}}
	}
	if cards.Cards == nil {
		return []bankedExpiry{{label: fmt.Sprintf("%d resets", cards.Count)}, {label: "Details unavailable"}}
	}
	var groups []bankedExpiry
	groupIndex := make(map[string]int)
	for i, card := range cards.Cards {
		label := "No expiry"
		if expiry := card.ExpiresAt; expiry != nil {
			left := expiry.Sub(now)
			label = expiry.Local().Format("01-02")
			if left > 0 && left < 24*time.Hour {
				label = expiry.Local().Format("01-02 15:04")
			}
		}
		index, ok := groupIndex[label]
		if !ok {
			index = len(groups)
			groupIndex[label] = index
			groups = append(groups, bankedExpiry{label: label, expiresAt: card.ExpiresAt, cardIndex: i})
		}
		group := &groups[index]
		group.count++
		group.soon = group.soon || card.expiresSoon(now)
		if card.ExpiresAt != nil && card.ExpiresAt.Before(*group.expiresAt) {
			group.expiresAt, group.cardIndex = card.ExpiresAt, i
		}
	}
	sort.Slice(groups, func(i, j int) bool {
		left, right := groups[i].expiresAt, groups[j].expiresAt
		return left != nil && (right == nil || left.Before(*right))
	})
	for i := range groups {
		if g := &groups[i]; g.count > 1 {
			g.label = fmt.Sprintf("%s (%d)", g.label, g.count)
		}
	}
	if missing := int(cards.Count) - len(cards.Cards); missing > 0 {
		groups = append(groups, bankedExpiry{label: fmt.Sprintf("%d expiry unknown", missing)})
	}
	return groups
}

func drawBankedResets(c *ui.Context, account accountSnapshot, width float32) {
	groups := bankedResetSummary(account.ResetCards, c.Now())
	spans := make([]ui.Span, len(groups))
	var summary strings.Builder
	for i, group := range groups {
		text := group.label
		if i < len(groups)-1 {
			text += ", "
		}
		summary.WriteString(text)
		color := nightText
		if group.soon {
			color = nightAmber
		}
		spans[i] = ui.Span{Text: text, Color: color}
	}
	ui.Column(c).Width(width).Shrink(0).Padding(0, 6, 0, 0).Gap(2).Tooltip(summary.String()).Children(func() {
		first := ui.Text(c, strings.TrimSpace(spans[0].Text)).FontSize(12).TextColor(spans[0].Color).MaxLines(1)
		if g := groups[0]; g.count > 0 {
			first.Transition(accountPartTransition(account.Account, fmt.Sprintf("reset-card-%d-expiry", g.cardIndex)))
		}
		if len(spans) > 1 {
			ui.RichText(c, spans[1:]...).FontSize(12).MaxLines(1)
		}
	})
}

// Match quorgi pane: urgency is the share of this recurring period still ahead.
func countdownTint(window usageWindow, now time.Time) ui.Color {
	if window.Kind == "recurring" && window.ResetsAt != nil && window.DurationSecs != nil && *window.DurationSecs > 0 {
		left := max(int64(0), window.ResetsAt.Unix()-now.Unix())
		share := float64(left) / float64(*window.DurationSecs) * 100
		if share < 40 {
			return quotaColor(share)
		}
	}
	return ui.Color{}
}

type overviewReading struct {
	part          string
	name          string
	value         string
	countdown     string
	countdownTint ui.Color
	percent       *float64
}

func overviewReadings(account accountSnapshot, now time.Time) []overviewReading {
	readings := make([]overviewReading, 0, len(account.Windows)+len(account.Balances)+1)
	for index, window := range account.Windows {
		reading := overviewReading{part: fmt.Sprintf("window-%d", index), name: windowName(window), countdown: windowCountdown(window, now), countdownTint: countdownTint(window, now)}
		if percent, known := remainingPercent(window); known {
			reading.value, reading.percent = windowPercent(window), &percent
		} else {
			reading.value = windowRemaining(window)
		}
		readings = append(readings, reading)
	}
	for index, balance := range account.displayedBalances() {
		readings = append(readings, overviewReading{part: fmt.Sprintf("balance-%d", index), name: "Balance", value: formatAmount(balance), countdown: "—"})
	}
	if account.Unlimited {
		readings = append(readings, overviewReading{part: "unlimited", name: "Allowance", value: "Unlimited", countdown: "—"})
	}
	if len(readings) == 0 {
		readings = append(readings, overviewReading{part: "unknown", name: "—", value: "—", countdown: "—"})
	}
	return readings
}

func overviewObservedAge(observed *time.Time, now time.Time) string {
	if observed == nil {
		return "Never observed"
	}
	if now.Sub(*observed) < time.Minute {
		return "Just now"
	}
	return compactDuration(now.Sub(*observed)) + " ago"
}

func overviewStatusColor(account accountSnapshot) ui.Color {
	if account.Status == "held" || account.Stale && account.Status == "ok" {
		return nightMuted
	}
	if account.Status == "rate_limited" {
		return ui.Hex("#FF9E64")
	}
	return ui.Hex("#F7768E")
}

func compactMeterWidth(c *ui.Context) float32 {
	width, _ := c.Size()
	if width < 900 {
		return 38
	}
	return 78
}

func compactPreviewColumns(c *ui.Context) accountColumns {
	width, _ := c.Size()
	if width < 950 {
		return accountColumns{identity: 150, window: 90, reset: 85, age: 100}
	}
	return previewColumns
}

func overviewDivider(c *ui.Context) {
	ui.Box(c).FillWidth().Height(1).Shrink(0).Background(ui.Hex("#34394E"))
}

// Horizontal scrollers measure intrinsic content at unlimited width. Give the
// table the measured viewport width so its flexible columns can share the room.
func accountTableWidth(c *ui.Context, viewport ui.Element, minimum float32) float32 {
	windowWidth, _ := c.Size()
	previousWidth := ui.Local(viewport, "window-width", func() float32 { return 0 })
	if *previousWidth != windowWidth {
		*previousWidth = windowWidth
		c.AnimationFrame()
	}
	return max(viewport.Bounds().W, minimum)
}
