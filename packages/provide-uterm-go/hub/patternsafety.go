//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "github.com/provide-io/provide-uterm/packages/provide-uterm-go/patterns"

// Bounds of the patterns that choose events. Port of the module constants in
// provide.uterm.server.bridge.hub.event_bus.
const (
	defaultMaxPatternLength   = 256
	defaultMaxMatchInputChars = patterns.MaxSearchedChars
)

// ValidateWatchPattern says what is wrong with a pattern that events cannot be chosen
// by, for whoever takes one before there is a subscription.
func ValidateWatchPattern(pattern string) error {
	_, err := patterns.Compile(pattern, defaultMaxPatternLength)
	return err
}
