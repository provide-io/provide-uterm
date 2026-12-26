//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionid"
)

func TestASessionIDIsInTheLettersOfAnyLanguage(t *testing.T) {
	if id, err := validateSessionID(" \u00e9t\u00e9 "); id != "\u00e9t\u00e9" || err != nil {
		t.Errorf("%q %v", id, err)
	}
	long := strings.Repeat("\u00e9", sessionid.MaxBytes/2)
	if _, err := validateSessionID(long); err != nil {
		t.Error(err)
	}
	if _, err := validateSessionID(long + "a"); err == nil {
		t.Error("the limit is in bytes")
	}
}
