//go:build !darwin

package main

import "github.com/egoist/mygo"

func (m *menuBar) configureNativeWidgetResize() {}

func onNativeWidgetResize(*mygo.Window, func()) {}
