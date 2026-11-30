//go:build darwin

package main

import (
	"github.com/ebitengine/purego/objc"
	"github.com/egoist/mygo"
)

func (m *menuBar) configureNativeWidgetResize() {
	// Keep the pinned widget on the desktop where the user placed it.
	m.pinnedWindow.SetVisibleOnAllWorkspaces(false)

	// AppKit's outer resize handles need a titled frame. MyGo's flyout is
	// created as a borderless panel, so give it the same full-content frame
	// as a regular frameless MyGo window while keeping its nonactivating style.
	const titled, fullSizeContent = uintptr(1), uintptr(1 << 15)
	panel := objc.ID(m.window.NativeHandle())
	styleMask := objc.RegisterName("styleMask")
	panel.Send(objc.RegisterName("setStyleMask:"), uintptr(panel.Send(styleMask))|titled|fullSizeContent)
	panel.Send(objc.RegisterName("setTitlebarAppearsTransparent:"), 1)
	panel.Send(objc.RegisterName("setTitleVisibility:"), 1)

	for _, window := range []*mygo.Window{m.window, m.pinnedWindow} {
		window.SetResizable(true)
		window.SetMinimumSize(widgetMinWidth, widgetMinHeight)
		window.SetMaximumSize(widgetMaxWidth, widgetMaxHeight)

		// SetResizable updates AppKit's style mask and can reveal the standard buttons.
		native := objc.ID(window.NativeHandle())
		for button := uintptr(0); button < 3; button++ {
			native.Send(objc.RegisterName("standardWindowButton:"), button).Send(objc.RegisterName("setHidden:"), 1)
		}
	}
}

func onNativeWidgetResize(window *mygo.Window, remember func()) {
	inLiveResize := objc.RegisterName("inLiveResize")
	window.OnResize(func() {
		if objc.ID(window.NativeHandle()).Send(inLiveResize) != 0 {
			remember()
		}
	})
}
