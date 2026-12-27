//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"log/slog"
	"reflect"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// eachSetting calls visit with each setting of the table that config is: its
// name under prefix, what it is, and what it is by default. of is the entry of a
// list that has it, "" outside one.
func eachSetting(config, byDefault reflect.Value, prefix, of string, visit func(name, of string, value, usual reflect.Value)) {
	for i := range config.NumField() {
		tag := config.Type().Field(i).Tag.Get("json")
		if tag == "" || tag == "-" { // the port's own, no setting
			continue
		}
		value, usual := config.Field(i), byDefault.Field(i)
		name := prefix + tag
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

// tellOfUnservedSettings tells logger of each setting that cfg has and this server does
// nothing with. A setting at its default asks for nothing. The value is not said: half
// of these settings are credentials.
func tellOfUnservedSettings(cfg *serverconfig.UtermServerConfig, logger *slog.Logger) {
	eachSetting(reflect.ValueOf(*cfg), reflect.ValueOf(*serverconfig.DefaultServerConfig()), "", "",
		func(name, _ string, value, usual reflect.Value) {
			support := settingSupports[name]
			if support.handling == settingWarned && !reflect.DeepEqual(value.Interface(), usual.Interface()) {
				diagnostics.Protect(logger).Warn("setting_without_effect", "name", diagnostics.Setting(name), "reason", diagnostics.Setting(support.reason))
			}
		})
}
