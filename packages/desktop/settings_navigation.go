package main

import (
	"time"

	"github.com/egoist/mygo/ui"
)

const settingsNavigationDuration = 200 * time.Millisecond

var settingsPageAnimation = ui.Animation{
	Duration: settingsNavigationDuration,
	Ease:     ui.CubicBezier(.2, .75, .25, 1),
}

// A newly mounted navigation level arrives with its parent. On subsequent
// visits, only the content below the shared navigation moves.
func settingsNavigationPage(c *ui.Context, parent ui.Element, key string, order int) ui.Element {
	type location struct {
		key     string
		order   int
		entered time.Time
		offset  float32
	}
	last := ui.Local(parent, "settings-navigation-page", func() location { return location{key: key, order: order} })
	page := ui.Column(c.Key(key)).FillWidth().Grow(1).MinHeight(0)
	if !c.Instant() && !c.Preferences().ReduceMotion {
		if last.key != key {
			last.entered, last.offset = c.Now(), 18
			if order < last.order {
				last.offset = -last.offset
			}
		}
		pose := ui.Pose{}
		// A click can rebuild the tree several times before the frame is painted.
		if c.Now().Equal(last.entered) {
			pose = ui.Pose{X: last.offset, Fade: .35}
			c.AnimationFrame()
		}
		// A paint-only pose keeps running while the window fits the new page.
		page.AnimatePose(pose, settingsPageAnimation)
	}
	last.key, last.order = key, order
	return page
}
