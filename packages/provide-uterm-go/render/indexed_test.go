//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"slices"
	"testing"
)

func TestIndexedColor(t *testing.T) {
	if !slices.Equal(colorSGR("index:131", false), []int{48, 5, 131}) || colorSGR("index:256", true) != nil {
		t.Fatal("invalid indexed color")
	}
}
