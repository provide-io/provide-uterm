//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package sessionid says what may name a session. It is a package of its own because
// both the settings and the pass of a gateway, which the settings check, need it.
package sessionid

import (
	"regexp"
	"strings"
	"unicode"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// MaxBytes is the longest session id, in UTF-8 bytes. A recording is <id>.jsonl and a
// retired one <id>.<19-digit ns>-<8 hex>.jsonl (35 bytes past the id); 200 keeps both
// inside the 255-byte filename limit, so every id can be retired. Port of
// MAX_SESSION_ID_BYTES; the same limit holds in every port.
const MaxBytes = 200

// pattern mirrors ^[\w\-]+$ from config_schema_session.py.
var pattern = regexp.MustCompile(`^[` + screen.PyWord + `\-]+$`)

// IsText reports whether a session may have that id, its length aside: letters, digits,
// "_" and "-" of any script. Python counts a number that is no digit (²) among its word
// characters. The matcher of its routes does not, so a session of that name could be
// created and then not be addressed. Port of is_session_id_text.
func IsText(id string) bool {
	return pattern.MatchString(id) &&
		!strings.ContainsFunc(id, func(one rune) bool { return unicode.Is(unicode.No, one) })
}

// IsValid reports whether a session may have that id.
func IsValid(id string) bool { return IsText(id) && len(id) <= MaxBytes }
