//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"fmt"
	"maps"
	"math"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	toml "github.com/pelletier/go-toml/v2"
)

// settingError says what is wrong with the setting at a place in a document, in
// the reference's words and without the value: half of the settings are
// credentials.
func settingError(at string, why InputError) error { return fmt.Errorf("%s: %w", at, why) }

// setFields sets the fields of the struct dst from the table values, each by the
// name it has in a document and in dst's order. A name that dst does not have is
// refused, and so is a value of the wrong type; at is what the names are told
// with.
func setFields(dst reflect.Value, values map[string]any, at string) error {
	unknown := maps.Clone(values)
	for i := range dst.NumField() {
		field := dst.Type().Field(i)
		if !field.IsExported() {
			continue
		}
		name := field.Tag.Get("json")
		value, given := values[name]
		if !given {
			if field.Tag.Get("required") != "" {
				return settingError(at+name, "Field required")
			}
			continue
		}
		delete(unknown, name)
		if err := setValue(dst.Field(i), value, at+name); err != nil {
			return err
		}
	}
	for _, name := range slices.Sorted(maps.Keys(unknown)) {
		return settingError(at+name, "Extra inputs are not permitted")
	}
	return nil
}

// setValue sets dst to a value out of a document, read as the reference's
// settings read theirs: a number may be written as a text, for one.
func setValue(dst reflect.Value, value any, at string) error {
	if dst.Type() == reflect.TypeFor[time.Time]() {
		return setTime(dst, value, at)
	}
	switch dst.Kind() {
	case reflect.Struct:
		table, ok := value.(map[string]any)
		if !ok {
			return settingError(at, InputError("Input should be a valid dictionary or instance of "+dst.Type().Name()))
		}
		return setFields(dst, table, at+".")
	case reflect.Map:
		table, ok := value.(map[string]any)
		if !ok {
			return settingError(at, "Input should be a valid dictionary")
		}
		dst.Set(reflect.ValueOf(table))
	case reflect.Pointer:
		if value == nil {
			dst.SetZero()
			return nil
		}
		to := reflect.New(dst.Type().Elem())
		dst.Set(to)
		return setValue(to.Elem(), value, at)
	case reflect.Slice:
		return setList(dst, value, at)
	case reflect.String:
		text, ok := value.(string)
		if !ok {
			return settingError(at, "Input should be a valid string")
		}
		dst.SetString(text)
	case reflect.Bool:
		truth, err := LaxBool(value)
		if err != nil {
			return fmt.Errorf("%s: %w", at, err)
		}
		dst.SetBool(truth)
	case reflect.Float64:
		number, why := laxFloat(value)
		if why != "" {
			return settingError(at, why)
		}
		dst.SetFloat(number)
	default: // The integers. There is no setting of another kind.
		number, why := LaxInt(value)
		if why != "" {
			return settingError(at, why)
		}
		dst.SetInt(number)
	}
	return nil
}

func setList(dst reflect.Value, value any, at string) error {
	list, ok := value.([]any)
	if !ok {
		return settingError(at, "Input should be a valid list")
	}
	dst.Set(reflect.MakeSlice(dst.Type(), len(list), len(list)))
	for i, item := range list {
		if err := setValue(dst.Index(i), item, fmt.Sprintf("%s[%d]", at, i)); err != nil {
			return err
		}
	}
	return nil
}

var intText = regexp.MustCompile(`^([+-]?[0-9]+(?:_[0-9]+)*)(\.0+)?$`)

// ReadInt reads an integer from a text as pydantic does, and says whether zeros
// followed a point.
func ReadInt(text string) (number int, pointed, ok bool) {
	parts := intText.FindStringSubmatch(strings.TrimSpace(text))
	if parts == nil {
		return 0, false, false
	}
	number, err := strconv.Atoi(strings.ReplaceAll(parts[1], "_", ""))
	return number, parts[2] != "", err == nil
}

// LaxInt reads a whole number: also from a text, and 1 and 0 from a boolean.
func LaxInt(value any) (int64, InputError) {
	switch v := value.(type) {
	case int:
		return int64(v), ""
	case int64:
		return v, ""
	case bool:
		if v {
			return 1, ""
		}
		return 0, ""
	case float64:
		switch {
		case v != math.Trunc(v):
			return 0, "Input should be a valid integer, got a number with a fractional part"
		case math.Abs(v) < 1<<53:
			return int64(v), ""
		}
	case string:
		number, _, ok := ReadInt(v)
		if !ok {
			return 0, "Input should be a valid integer, unable to parse string as an integer"
		}
		return int64(number), ""
	}
	return 0, "Input should be a valid integer"
}

// laxFloat reads a number as LaxInt does. One that is not finite is refused:
// what these are is seconds and rates.
func laxFloat(value any) (float64, InputError) {
	number := 0.0
	switch v := value.(type) {
	case float64:
		number = v
	case string:
		parsed, err := strconv.ParseFloat(strings.TrimSpace(v), 64)
		if err != nil {
			return 0, "Input should be a valid number, unable to parse string as a number"
		}
		number = parsed
	default:
		whole, why := LaxInt(value)
		if why != "" {
			return 0, "Input should be a valid number"
		}
		number = float64(whole)
	}
	if math.IsNaN(number) || math.IsInf(number, 0) {
		return 0, "Input should be a finite number"
	}
	return number, ""
}

// setTime reads an instant: a date and time of the document, or a text of one. One
// without an offset is in the local time, as the reference takes it.
func setTime(dst reflect.Value, value any, at string) error {
	var instant time.Time
	switch v := value.(type) {
	case time.Time:
		instant = v
	case toml.LocalDateTime:
		instant = v.AsTime(time.Local)
	case string:
		var err error
		if instant, err = time.Parse(time.RFC3339, v); err != nil {
			instant, err = time.ParseInLocation("2006-01-02T15:04:05", v, time.Local)
		}
		if err != nil {
			return settingError(at, "Input should be a valid datetime")
		}
	default:
		return settingError(at, "Input should be a valid datetime")
	}
	dst.Set(reflect.ValueOf(instant))
	return nil
}
