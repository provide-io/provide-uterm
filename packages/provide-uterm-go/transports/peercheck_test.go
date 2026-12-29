//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"errors"
	"testing"
)

// The check sees the bare address, whatever the network calls it.
func TestThePeerCheckIsAskedAboutTheAddress(t *testing.T) {
	refused := errors.New("refused")
	for address, want := range map[string]string{
		"192.0.2.7:22":            "192.0.2.7",
		"[2001:db8::7]:22":        "2001:db8::7",
		"[fe80::7%en0]:22":        "fe80::7",
		"a name, which it is not": "",
	} {
		asked := ""
		ctx := WithPeerCheck(context.Background(), func(ip string) error { asked = ip; return refused })
		err := dialer(ctx, 0).Control("tcp", address, nil)
		if asked != want || err == nil || (want != "") != errors.Is(err, refused) {
			t.Errorf("%s: asked about %q: %v", address, asked, err)
		}
	}
	if dialer(context.Background(), 0).Control != nil {
		t.Error("a context without a check has one")
	}
}
