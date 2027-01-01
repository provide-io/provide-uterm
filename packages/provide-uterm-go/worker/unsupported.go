//go:build !unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"context"
	"errors"
	"net"
)

var errUnsupported = errors.New("worker: PTY and local attachment require Unix")

func checkPath(string) error                           { return errUnsupported }
func Run(context.Context, Config) error                { return errUnsupported }
func Attach(context.Context, string) (net.Conn, error) { return nil, errUnsupported }
