//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"errors"
	"fmt"
	"log/slog"
	"reflect"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// eachSetting calls visit with each setting of the table that config is: its
// name under prefix, what it is, and what it is by default. of is the entry of a
// list that has it, "" outside one.
func eachSetting(config, byDefault reflect.Value, prefix, of string, visit func(name, of string, value, usual reflect.Value)) {
	for i := range config.NumField() {
		value, usual := config.Field(i), byDefault.Field(i)
		name := prefix + config.Type().Field(i).Tag.Get("json")
		var entry reflect.Value
		switch name {
		case "sessions":
			entry = reflect.ValueOf(serverconfig.PlainSession())
		case "graphical_targets":
			entry = reflect.ValueOf(serverconfig.PlainGraphicalTarget())
		default:
			if value.Kind() == reflect.Struct && prefix == "" {
				eachSetting(value, usual, name+".", "", visit)
			} else {
				visit(name, of, value, usual)
			}
			continue
		}
		for j := range value.Len() {
			eachSetting(value.Index(j), entry, name+".", value.Index(j).Field(0).String(), visit)
		}
	}
}

// refuseUnservedSettings holds cfg to what this server does with each setting: one
// that must not be ignored is an error, and logger is told of one that has no
// effect. A setting at its default asks for nothing. Neither says the value:
// half of these settings are credentials.
func refuseUnservedSettings(cfg *serverconfig.UtermServerConfig, logger *slog.Logger) error {
	var refusals []string
	eachSetting(reflect.ValueOf(*cfg), reflect.ValueOf(*serverconfig.DefaultServerConfig()), "", "",
		func(name, of string, value, usual reflect.Value) {
			support := settingSupports[name]
			if support.handling == settingApplied || reflect.DeepEqual(value.Interface(), usual.Interface()) {
				return
			}
			if support.handling == settingRefused {
				refusals = append(refusals, fmt.Sprintf("%s: the Go server does not implement this setting: %s", name, support.reason))
				return
			}
			logger.Warn("setting_without_effect", "name", name, "reason", support.reason, "entry", of)
		})
	if len(refusals) > 0 {
		return errors.New(strings.Join(refusals, "\n"))
	}
	return nil
}
