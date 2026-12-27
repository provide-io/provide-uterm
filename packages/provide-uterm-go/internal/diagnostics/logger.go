// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

// Package diagnostics limits what may reach application log handlers.
// SDK admission and host configuration remain with the supplied handler.
package diagnostics

import (
	"context"
	"log/slog"
	"regexp"
	"strings"

	ptel "github.com/provide-io/provide-telemetry/go"
)

// GetLogger uses the SDK without changing its settings or process defaults.
func GetLogger(ctx context.Context, name string) *slog.Logger {
	return Protect(ptel.GetLogger(ctx, name))
}

// Protect wraps the application's diagnostics once. A nil logger uses
// the SDK default. An explicit host logger is never modified.
func Protect(l *slog.Logger) *slog.Logger {
	if l == nil {
		l = ptel.GetLogger(context.Background(), "provide.uterm")
	}
	if _, ok := l.Handler().(filter); ok {
		return l
	}
	return slog.New(filter{l.Handler()})
}

type filter struct{ slog.Handler }

func (f filter) Handle(ctx context.Context, r slog.Record) error {
	msg := r.Message
	if !events[msg] {
		msg = "diagnostic"
	}
	out := slog.NewRecord(r.Time, r.Level, msg, r.PC)
	r.Attrs(func(a slog.Attr) bool {
		if attr, ok := allowed(msg, a); ok {
			out.AddAttrs(attr)
		}
		return true
	})
	return f.Handler.Handle(ctx, out)
}

func (f filter) WithAttrs(attrs []slog.Attr) slog.Handler {
	safe := make([]slog.Attr, 0, len(attrs))
	for _, a := range attrs {
		if v, ok := allowed("", a); ok {
			safe = append(safe, v)
		}
	}
	return filter{f.Handler.WithAttrs(safe)}
}

// Group labels can contain caller text. Keep the namespace, never the label.
func (f filter) WithGroup(string) slog.Handler { return filter{f.Handler.WithGroup("context")} }

// RegisteredRoute is assigned only after matching the registered route table.
type RegisteredRoute string

// Setting marks a name or explanation from the compiled settings table.
// Values and entry identifiers are never settings.
type Setting string

// Variable portions of these local integrity diagnostics are numeric.
var integrityReason = regexp.MustCompile(`^((unparseable line|duplicate field on line|newer format:) [0-9]{1,20}|cannot (stat|list|read|open): (EIO|EACCES|ENOENT|EPERM|ELOOP)|mode 0[0-7]{3}, not 0700)$`)

// Do not resolve arbitrary values, errors, or LogValuers. Even keys and group
// names may contain private input. Only the enumerated kinds and fields pass.
func allowed(event string, a slog.Attr) (slog.Attr, bool) {
	if event == "setting_without_effect" && (a.Key == "name" || a.Key == "reason") {
		if value, ok := a.Value.Any().(Setting); ok && len(value) <= 512 {
			return slog.String(a.Key, string(value)), true
		}
	}
	switch a.Key {
	case "error", "err", "panic":
		return slog.Bool("failed", true), true
	case "url":
		return slog.String("url", "[redacted]"), true
	case "location":
		if event == "dev_idp_token_issued" && a.Value.Kind() == slog.KindString {
			switch a.Value.String() {
			case "~/.cache/uterm/dev_token", "DevIDPOptions.TokenPath", "UTERM_DEV_TOKEN_PATH":
				return a, true
			}
		}
	case "route":
		if route, ok := a.Value.Any().(RegisteredRoute); ok && event == "http_request" && len(route) <= 160 {
			return slog.String("route", string(route)), true
		}
	case "trace_flags":
		if event == "http_request" && a.Value.Kind() == slog.KindString {
			flags := a.Value.String()
			if len(flags) == 2 && strings.Trim(flags, "0123456789abcdef") == "" {
				return a, true
			}
		}
	case "secure", "auto_session", "enabled":
		return a, a.Value.Kind() == slog.KindBool
	case "status", "status_code", "attempt", "duration_ms", "age_s", "queued_s", "lease_s", "deleted_rows", "unwritten_entries", "bytes", "line", "ttl_s", "count", "skipped", "adopted", "head_seq", "checkpoint_seq", "first_bad_seq", "exit_code", "again_in_s", "code":
		switch a.Value.Kind() {
		case slog.KindInt64, slog.KindUint64, slog.KindFloat64:
			return a, true
		}
	case "reason":
		if a.Value.Kind() == slog.KindString {
			if integrityReason.MatchString(a.Value.String()) {
				return a, true
			}
			switch a.Value.String() {
			case "launch_failed", "max_agents", "config_missing",
				"non-contiguous sequence", "broken hash link", "malformed record", "record hash mismatch — content altered", "head mismatch — log truncated or rolled back", "audit log not found",
				"not an object", "unknown format", "session id is not the file's name", "too large", "not a directory this user owns", "owned by another user", "not a regular file":
				return a, true
			case "unsafe_destination", "ssrf_guard_threshold", "webhook_is_behind", "loopback_destination_with_live_tunnel_share", "the last run did not shut down cleanly":
				return a, true
			}
		}
	}
	return slog.Attr{}, false
}
