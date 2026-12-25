//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// A session created with auto_start starts at once and in the background, as
// the reference's create_session has it: the answer does not wait for the dial,
// and the dial does not end with the request that asked for it.
func TestCreateSessionStartsAnAutoStartSession(t *testing.T) {
	r := newTestRegistry(t)
	connect := r.connect
	dial := make(chan struct{})
	r.connect = func(ctx context.Context, def serverconfig.SessionDefinition) (connectors.Connector, error) {
		<-dial
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		return connect(ctx, def)
	}
	ctx, endRequest := context.WithCancel(context.Background())
	st, err := r.CreateSession(ctx, map[string]any{"session_id": "quick", "auto_start": true})
	if err != nil {
		t.Fatalf("create: %v", err)
	}
	if !st.AutoStart || st.LifecycleState != server.LifecycleStarting {
		t.Fatalf("auto_start = %v, state = %q; want true, starting", st.AutoStart, st.LifecycleState)
	}
	endRequest()
	close(dial)

	deadline := time.Now().Add(5 * time.Second)
	for st.LifecycleState == server.LifecycleStarting && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
		if st, err = r.GetSession(context.Background(), "quick"); err != nil {
			t.Fatalf("get: %v", err)
		}
	}
	if st.LifecycleState != server.LifecycleRunning || st.LastError != nil {
		t.Fatalf("state = %q, last_error = %v; want running", st.LifecycleState, st.LastError)
	}
}

// Nothing starts a session that did not ask for it.
func TestCreateSessionLeavesTheRestStopped(t *testing.T) {
	r := newTestRegistry(t)
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) {
		t.Error("a session without auto_start was started")
		return nil, nil
	}
	for id, payload := range map[string]map[string]any{
		"unsaid":  {"session_id": "unsaid"},
		"refused": {"session_id": "refused", "auto_start": false},
	} {
		st, err := r.CreateSession(context.Background(), payload)
		if err != nil {
			t.Fatalf("%s: %v", id, err)
		}
		if st.AutoStart || st.LifecycleState != server.LifecycleStopped {
			t.Errorf("%s: auto_start = %v, state = %q; want false, stopped", id, st.AutoStart, st.LifecycleState)
		}
	}
}
