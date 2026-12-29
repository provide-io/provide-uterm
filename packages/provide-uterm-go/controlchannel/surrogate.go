//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package controlchannel

import "strconv"

// HasLoneSurrogate reports whether text, which is valid JSON, spells half of a
// character: a \u escape of a surrogate that is not half of a pair. UTF-8 has
// nothing for one, and encoding/json reads it as U+FFFD, a text other than the one
// that was sent; the other ports refuse it as not text.
func HasLoneSurrogate(text string) bool {
	high := false
	for i := 0; i < len(text); i++ {
		code := -1
		if text[i] == '\\' {
			i++
			if text[i] == 'u' {
				parsed, _ := strconv.ParseUint(text[i+1:i+5], 16, 16)
				code = int(parsed)
				i += 4
			}
		}
		low := code >= 0xDC00 && code <= 0xDFFF
		if high != low {
			return true
		}
		high = code >= 0xD800 && code <= 0xDBFF
	}
	return false
}
