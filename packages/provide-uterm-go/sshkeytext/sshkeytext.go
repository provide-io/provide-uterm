//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package sshkeytext reads the line of a public SSH key, and the names people give to
// things. Port of provide.uterm.server.ssh_key_text.
package sshkeytext

import "regexp"

// unseen is what can hide or turn around the text beside it: the controls of ASCII and
// Latin-1, the breaks of lines and paragraphs, and the marks of direction.
var unseen = regexp.MustCompile(`[\x00-\x1f\x7f-\x{9f}\x{200e}\x{200f}\x{2028}-\x{202e}\x{2066}-\x{2069}]`)

// WithoutControls is text without what a terminal would act on or a reader would not see.
func WithoutControls(text string) string { return unseen.ReplaceAllString(text, "") }
