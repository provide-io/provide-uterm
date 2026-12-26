//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"errors"
	"fmt"
	"io"
	"strings"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// What a time can be in the reference: from the year 1 up to the year 10000.
const (
	firstTime = -62135596800
	lastTime  = 253402300800
)

// sayHowLong says until when the links of a new tunnel let somebody in, if the server
// has said it. Port of _tunnel_socket.say_how_long.
func sayHowLong(out io.Writer, info tunnelInfo) {
	ends, isTime := info.ExpiresAt.(float64)
	if !isTime || ends < firstTime || ends >= lastTime {
		return
	}
	until := time.Unix(int64(ends), 0).Format("2006-01-02 15:04 MST")
	_, _ = fmt.Fprintf(out, "  Whoever opens a link may stay until %s.\n", until)
}

// whyEnded is what the server said when it closed the connection whose reading failed
// with err; often nothing at all. Port of _tunnel_socket.why_ended.
func whyEnded(err error) string {
	var closed websocket.CloseError
	if !errors.As(err, &closed) {
		return ""
	}
	// It is shown in a terminal, and it is not this program that has written it.
	return strings.TrimSpace(sshkeytext.WithoutControls(closed.Reason))
}

// notOpened is the error of a command whose tunnel cannot be opened.
func notOpened(err error) error {
	if refused := (*tunnelclient.RefusedError)(nil); errors.As(err, &refused) {
		return fmt.Errorf("the server does not open the tunnel: %w", err)
	}
	return fmt.Errorf("cannot connect to tunnel: %w", err)
}

// endedByServer is the error of a command whose tunnel the server has ended, as the
// reading of it says with err.
func endedByServer(err error) error {
	if why := whyEnded(err); why != "" {
		return errors.New("the server has ended the tunnel: " + why)
	}
	return errors.New("the server has ended the tunnel")
}
