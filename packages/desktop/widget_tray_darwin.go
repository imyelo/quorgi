//go:build darwin

package main

import (
	"time"

	"github.com/ebitengine/purego/objc"
)

func nativeTrayDoubleClicked(_ time.Duration) bool {
	app := objc.ID(objc.GetClass("NSApplication")).Send(objc.RegisterName("sharedApplication"))
	event := app.Send(objc.RegisterName("currentEvent"))
	return event != 0 && event.Send(objc.RegisterName("clickCount")) == 2
}
