//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package termsession

import (
	"context"
	"strings"
	"testing"
)

// Paint changes the screen and nothing else: it is not output.
func TestPaintIsNotOutput(t *testing.T) {
	s := New(&fakeTransport{}, func(context.Context) error { return nil }, Options{Cols: 20, Rows: 2})
	s.AddWatch(func(_ map[string]any, raw []byte) { t.Errorf("watch heard %q", raw) })
	before := s.ScreenChangeSeq()
	s.Paint([]byte("painted"))
	if got := s.Snapshot().Screen; !strings.HasPrefix(got, "painted") {
		t.Errorf("screen = %q", got)
	}
	if s.ScreenChangeSeq() != before {
		t.Error("painting counted as output")
	}
}
