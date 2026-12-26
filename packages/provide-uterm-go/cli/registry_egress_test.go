//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// blockKey is the setting that keeps a session's connector off internal hosts.
const blockKey = "block_private_connector_targets"

// outboundConfigs are the connectors that dial a host, each to host:port.
func outboundConfigs(host string, port int) map[string]map[string]any {
	return map[string]map[string]any{
		"telnet":    {"host": host, "port": port},
		"ssh":       {"host": host, "port": port, "insecure_no_host_check": true, "password": "pw"}, // pragma: allowlist secret
		"websocket": {"url": fmt.Sprintf("ws://%s:%d/ws", host, port)},
	}
}

func egressRegistry(serverBlocks bool, sessions ...serverconfig.SessionDefinition) *SessionRegistryImpl {
	cfg := serverconfig.DefaultServerConfig()
	cfg.Security.BlockPrivateConnectorTargets = serverBlocks
	cfg.Sessions = sessions
	return NewSessionRegistry(cfg)
}

// privateBlock is a row of security_connectors_golden.json: whether a connector
// is kept off internal hosts, by the server's setting and the session's own.
type privateBlock struct {
	Kind      string `json:"connector_type"`
	Server    bool
	Session   *bool
	Effective bool
}

func (row privateBlock) String() string {
	session := "unset"
	if row.Session != nil {
		session = fmt.Sprint(*row.Session)
	}
	return fmt.Sprintf("%s, server %t, session %s", row.Kind, row.Server, session)
}

// config is the row's connector_config, dialling host:port.
func (row privateBlock) config(host string, port int) map[string]any {
	config := outboundConfigs(host, port)[row.Kind]
	if row.Session != nil {
		config[blockKey] = *row.Session
	}
	return config
}

func privateBlocks(t *testing.T) []privateBlock {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_connectors_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []privateBlock `json:"session_private_block"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatal(len(corpus.Rows), err)
	}
	return corpus.Rows
}

// Internal hosts are off limits when the server says so or the session does: a
// session can only make it stricter.
func TestASessionCanOnlyBlockMoreTargets(t *testing.T) {
	create := func(serverBlocks bool, kind string, config map[string]any) (blocked bool) {
		_, err := egressRegistry(serverBlocks).CreateSession(context.Background(), map[string]any{
			"session_id": "s", "connector_type": kind, "connector_config": config,
		})
		var refused *server.EgressBlockedError
		if blocked = errors.As(err, &refused); err != nil && !blocked {
			t.Errorf("%s: %v", kind, err)
		}
		return blocked
	}
	for _, row := range privateBlocks(t) {
		if got := create(row.Server, row.Kind, row.config("10.0.0.5", 23)); got != row.Effective {
			t.Errorf("%s: blocked %t", row, got)
		}
	}
	for kind, config := range outboundConfigs("10.0.0.5", 23) {
		config[blockKey] = 1.0 // true to the reference too
		if !create(false, kind, config) {
			t.Errorf("%s: 1 blocks nothing", kind)
		}
	}
}

// firstGuest accepts what comes to listener and tells who came first.
func firstGuest(listener net.Listener) <-chan string {
	first := make(chan string, 1)
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			select {
			case first <- conn.RemoteAddr().String():
			default:
			}
			_ = conn.Close()
		}
	}()
	return first
}

// The address that is dialled is judged too: a session of the configuration
// file is never created through the API, and a name may answer otherwise later.
//
// Connections are accepted in the order they were made, so one made after the
// session's tells whether the session's came: a listener that is closed at once
// loses a connection that was made and not yet accepted.
func TestTheAddressThatIsDialledIsJudged(t *testing.T) {
	for _, row := range privateBlocks(t) {
		listener, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		first := firstGuest(listener)
		r := egressRegistry(row.Server, serverconfig.SessionDefinition{
			SessionID: "s", ConnectorType: row.Kind, InputMode: "open",
			ConnectorConfig: row.config("localhost", listener.Addr().(*net.TCPAddr).Port),
		})
		status, _ := startSession(context.Background(), r, "s")
		r.Shutdown(context.Background())
		after, err := net.Dial("tcp", listener.Addr().String())
		if err != nil {
			t.Fatal(err)
		}
		reached := <-first != after.LocalAddr().String()
		_ = after.Close()
		_ = listener.Close()
		if reached == row.Effective {
			t.Errorf("%s: reached the target: %t", row, reached)
		}
		if row.Effective && (status == nil || status.LastError == nil || !strings.Contains(*status.LastError, "blocked internal address")) {
			t.Errorf("%s: status %+v", row, status)
		}
	}
}

// Cloud metadata is never a target, whoever wrote the session.
func TestMetadataIsNeverDialled(t *testing.T) {
	for kind, config := range outboundConfigs("169.254.169.254", 80) {
		r := egressRegistry(false, serverconfig.SessionDefinition{
			SessionID: "s", ConnectorType: kind, ConnectorConfig: config, InputMode: "open",
		})
		status, _ := startSession(context.Background(), r, "s")
		if status == nil || status.LastError == nil || !strings.Contains(*status.LastError, "blocked metadata address") {
			t.Errorf("%s: status %+v", kind, status)
		}
	}
}
