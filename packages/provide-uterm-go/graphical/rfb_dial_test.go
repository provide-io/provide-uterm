//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package graphical

import (
	"math"
	"testing"
	"time"
)

func TestHowAnRfbConsoleIsDialled(t *testing.T) {
	endpoint := "console:5900"
	of := func(config map[string]any) RfbDial {
		t.Helper()
		dial, err := RfbDialOf(&Definition{Protocol: ProtocolRfb, Endpoint: &endpoint, Config: config})
		if err != nil || dial.Host != "console" || dial.Port != 5900 {
			t.Fatalf("%v: %+v, %v", config, dial, err)
		}
		return dial
	}
	if plain := of(nil); plain.TLS || plain.TLSInsecure || plain.ConnectTimeout != 5*time.Second {
		t.Errorf("%+v", plain)
	}
	for value, want := range map[any]bool{
		true: true, false: false, int64(2): true, int64(0): false, 0.5: true, 0.0: false,
		" YES ": true, "1": true, "on": true, "True": true, "off": false, "maybe": false, "": false, nil: false,
	} {
		if dial := of(map[string]any{"tls": value}); dial.TLS != want || dial.TLSInsecure {
			t.Errorf("tls = %#v: %+v", value, dial)
		}
		if dial := of(map[string]any{"ssl": value, "ssl_insecure": value}); dial.TLS != want || dial.TLSInsecure != want {
			t.Errorf("ssl = %#v: %+v", value, dial)
		}
		if dial := of(map[string]any{"tls_insecure": value}); dial.TLS || dial.TLSInsecure != want {
			t.Errorf("tls_insecure = %#v: %+v", value, dial)
		}
	}
	for value, want := range map[any]time.Duration{
		true: time.Second, false: 5 * time.Second, int64(3): 3 * time.Second, int64(-3): 5 * time.Second, 0.5: time.Second / 2,
		" 2.5 ": 2500 * time.Millisecond, "soon": 5 * time.Second, math.NaN(): 5 * time.Second, nil: 5 * time.Second,
		math.Inf(1): math.MaxInt32 * time.Second,
	} {
		if dial := of(map[string]any{"connect_timeout_s": value}); dial.ConnectTimeout != want {
			t.Errorf("connect_timeout_s = %#v: %v, want %v", value, dial.ConnectTimeout, want)
		}
	}
	for endpoint, want := range map[string]string{" RFBS://console:1": "console:1", "rfb://console:1": "rfb://console:1"} {
		if plain, secured := CutTLSScheme(endpoint); plain != want || secured != (want == "console:1") {
			t.Errorf("%q: %q, %v", endpoint, plain, secured)
		}
	}
	if _, err := RfbDialOf(&Definition{Protocol: ProtocolRfb}); err == nil {
		t.Error("a console that is nowhere")
	}
}
