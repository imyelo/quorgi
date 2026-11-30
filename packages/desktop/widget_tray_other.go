//go:build !darwin

package main

import "time"

func nativeTrayDoubleClicked(interval time.Duration) bool {
	return interval >= 0 && interval <= 500*time.Millisecond
}
