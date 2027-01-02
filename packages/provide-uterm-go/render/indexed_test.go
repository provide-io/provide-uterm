//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vt"
)

func TestIndexedColor(t *testing.T) {
	if !slices.Equal(colorSGR("index:131", false), []int{48, 5, 131}) || colorSGR("index:256", true) != nil {
		t.Fatal("invalid indexed color")
	}
}

func TestWorkerConcealAndDim(t *testing.T) {
	c := vt.Char{Dim: true, Hidden: true, Bold: true}
	if want := "\x1b[0;1;2;8m"; StyleToSGR(CellStyle(c)) != want || PenSGR(c) != want {
		t.Fatal("dim and conceal must accompany cell and current pen")
	}
}
