package main

import (
	"time"

	"github.com/egoist/mygo/ui"
)

const accountNavigationDuration = 320 * time.Millisecond

type accountNavigation struct {
	activeID    string
	order       []string
	direction   int
	until       time.Time
	focusBack   bool
	returnFocus string
	overview    ui.ScrollState
}

func navigationState(c *ui.Context) *accountNavigation {
	return ui.Local(c.Root(), "account-navigation", func() accountNavigation { return accountNavigation{} })
}

func (n *accountNavigation) index(id string) int {
	for index, value := range n.order {
		if value == id {
			return index
		}
	}
	return -1
}

func rememberAccountOrder(n *accountNavigation, accounts []accountSnapshot) {
	if cap(n.order) < len(accounts) {
		n.order = make([]string, len(accounts))
	} else {
		n.order = n.order[:len(accounts)]
	}
	for index, account := range accounts {
		n.order[index] = account.Account
	}
}

func accountNavigationBusy(c *ui.Context) bool {
	return !c.Instant() && !c.Preferences().ReduceMotion && c.Now().Before(navigationState(c).until)
}

func navigateAccount(c *ui.Context, id string, selectAccount func(string)) {
	n := navigationState(c)
	if accountNavigationBusy(c) || id == n.activeID {
		return
	}
	n.direction = 0
	if id != "" && n.activeID != "" {
		if n.index(id) > n.index(n.activeID) {
			n.direction = 1
		} else {
			n.direction = -1
		}
	}
	if !c.Instant() && !c.Preferences().ReduceMotion {
		n.until = c.Now().Add(accountNavigationDuration)
	}
	n.focusBack = id != ""
	if id == "" {
		n.returnFocus = n.activeID
	}
	selectAccount(id)
}

func focusAccountBack(c *ui.Context, element ui.Element) {
	n := navigationState(c)
	if n.focusBack {
		element.Focus(ui.FocusOptions{PreventScroll: true})
		n.focusBack = false
	}
}

type accountPartKey struct{ account, part string }

func accountPartTransition(account, part string) ui.ElementTransition {
	// Fly scales matching fields between account views. Apply measured column
	// widths immediately when Overview returns so the text settles with the page.
	return ui.ElementTransition{
		Duration: accountNavigationDuration, Ease: ui.CubicBezier(.2, .75, .25, 1),
		Match: accountPartKey{account, part}, Fly: true, ScaleContent: true,
		Position: true, Height: true, Colors: true, Shadows: true,
	}
}

func accountContentTransition(c *ui.Context) ui.ElementTransition {
	direction := float32(navigationState(c).direction)
	return ui.ElementTransition{Duration: accountNavigationDuration, Ease: ui.CubicBezier(.2, .75, .25, 1), Enter: &ui.Motion{Opacity: 0, Y: direction * 46}, Exit: &ui.Motion{Opacity: 0, Y: -direction * 50}}
}
