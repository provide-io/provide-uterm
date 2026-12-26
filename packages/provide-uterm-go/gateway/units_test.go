//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gateway

import (
	"encoding/json"
	"testing"
)

func TestAnyToStringAndAsInt64(t *testing.T) {
	if anyToString("x") != "x" {
		t.Error("string passthrough")
	}
	if anyToString(json.Number("7")) != "7" {
		t.Error("json.Number via Stringer")
	}
	if anyToString(struct{}{}) != "" {
		t.Error("unknown → empty")
	}
	if v, ok := asInt64(json.Number("42")); !ok || v != 42 {
		t.Errorf("asInt64 = %d,%v", v, ok)
	}
	if _, ok := asInt64("nope"); ok {
		t.Error("non-number → not ok")
	}
	if _, ok := asInt64(json.Number("1.5")); ok {
		t.Error("float json.Number → not an int")
	}
}
