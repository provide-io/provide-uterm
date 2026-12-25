//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"fmt"
	"math"
	"strings"
)

func trimSpace(s string) string { return strings.TrimSpace(s) }

// asString coerces a decoded TOML/JSON scalar to its string form, mirroring
// Python's str() where the validators call it.
func asString(v any) string {
	switch t := v.(type) {
	case nil:
		return ""
	case string:
		return t
	case bool:
		if t {
			return "True"
		}
		return "False"
	default:
		return fmt.Sprintf("%v", t)
	}
}

func strOr(v any, fallback string) string {
	if v == nil {
		return fallback
	}
	if s, ok := v.(string); ok {
		return s
	}
	return asString(v)
}

// asInt coerces a numeric decoded value (int64/float64/int) to int.
func asInt(v any) (int, bool) {
	switch t := v.(type) {
	case int:
		return t, true
	case int64:
		return int(t), true
	case float64:
		return int(t), true
	default:
		return 0, false
	}
}

// asStringSlice coerces a decoded list to []string.
func asStringSlice(v any) []string {
	items, ok := v.([]any)
	if !ok {
		if s, ok := v.([]string); ok {
			return s
		}
		return nil
	}
	out := make([]string, 0, len(items))
	for _, it := range items {
		out = append(out, asString(it))
	}
	return out
}

// InputError is a value of the wrong type, in the reference's words for it.
type InputError string

func (e InputError) Error() string { return string(e) }

const (
	notABoolean     InputError = "Input should be a valid boolean"
	unreadAsBoolean InputError = "Input should be a valid boolean, unable to interpret input"
)

// LaxBool reads a decoded JSON or TOML value as the reference's settings do:
// true and false, 1 and 0, and the usual words for them in any case.
func LaxBool(v any) (bool, error) {
	switch t := v.(type) {
	case bool:
		return t, nil
	case int:
		return LaxBool(float64(t))
	case int64:
		return LaxBool(float64(t))
	case float64:
		switch {
		case t == 0 || t == 1:
			return t == 1, nil
		case t == math.Trunc(t):
			return false, unreadAsBoolean
		}
	case string:
		switch strings.ToLower(t) {
		case "1", "on", "t", "true", "y", "yes":
			return true, nil
		case "0", "off", "f", "false", "n", "no":
			return false, nil
		}
		return false, unreadAsBoolean
	}
	return false, notABoolean
}
