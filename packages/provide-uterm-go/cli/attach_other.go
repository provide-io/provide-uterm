//go:build !unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"io"
	"net"
	"os"
)

func attachTerminal(context.Context, net.Conn, io.Reader, io.Writer, io.Writer) error {
	return errors.New("attach requires Unix")
}

func openWorkerToken(string) (*os.File, error) { return nil, errors.New("worker requires Unix") }
