// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

package server

import (
	"log/slog"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

// PAM also accepts lightweight host loggers without a slog.Handler.
// Only the fixed event name is meaningful across that boundary.
type pamEvents struct{ sink loggerLike }

func (p pamEvents) Warn(msg string, _ ...any)  { p.sink.Warn(msg) }
func (p pamEvents) Info(msg string, _ ...any)  { p.sink.Info(msg) }
func (p pamEvents) Debug(msg string, _ ...any) { p.sink.Debug(msg) }

func privatePamLogger(l loggerLike) loggerLike {
	if s, ok := l.(*slog.Logger); ok || l == nil {
		return diagnostics.Protect(s)
	}
	return pamEvents{l}
}
