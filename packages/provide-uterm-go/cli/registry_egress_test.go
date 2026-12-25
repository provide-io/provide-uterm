//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"fmt"
	"net"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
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

// Internal hosts are off limits when the server says so or the session does: a
// session can only make it stricter.
func TestASessionCanOnlyBlockMoreTargets(t *testing.T) {
	for _, row := range []struct {
		server  bool
		session any
		blocked bool
	}{
		{false, nil, false}, {false, false, false}, {false, true, true}, {false, 1.0, true},
		{true, nil, true}, {true, false, true}, {true, true, true},
	} {
		for kind, config := range outboundConfigs("10.0.0.5", 23) {
			if row.session != nil {
				config[blockKey] = row.session
			}
			_, err := egressRegistry(row.server).CreateSession(context.Background(), map[string]any{
				"session_id": "s", "connector_type": kind, "connector_config": config,
			})
			var refused *server.EgressBlockedError
			if errors.As(err, &refused) != row.blocked || (err == nil) == row.blocked {
				t.Errorf("%s, server %t, session %v: %v", kind, row.server, row.session, err)
			}
		}
	}
}

// The address that is dialled is judged too: a session of the configuration
// file is never created through the API, and a name may answer otherwise later.
func TestTheAddressThatIsDialledIsJudged(t *testing.T) {
	for _, row := range []struct {
		server, session, blocked bool
	}{{false, false, false}, {false, true, true}, {true, false, true}} {
		for _, kind := range []string{"telnet", "ssh", "websocket"} {
			listener, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			reached := make(chan bool, 1)
			go func() {
				conn, err := listener.Accept()
				if err == nil {
					_ = conn.Close()
				}
				reached <- err == nil
			}()
			config := outboundConfigs("localhost", listener.Addr().(*net.TCPAddr).Port)[kind]
			config[blockKey] = row.session
			r := egressRegistry(row.server, serverconfig.SessionDefinition{
				SessionID: "s", ConnectorType: kind, ConnectorConfig: config, InputMode: "open",
			})
			status, _ := r.StartSession(context.Background(), "s")
			r.Shutdown(context.Background())
			_ = listener.Close()
			if got := <-reached; got == row.blocked {
				t.Errorf("%s, server %t, session %t: reached the target: %t", kind, row.server, row.session, got)
			}
			if row.blocked && (status == nil || status.LastError == nil || !strings.Contains(*status.LastError, "blocked internal address")) {
				t.Errorf("%s, server %t, session %t: status %+v", kind, row.server, row.session, status)
			}
		}
	}
}

// Cloud metadata is never a target, whoever wrote the session.
func TestMetadataIsNeverDialled(t *testing.T) {
	for kind, config := range outboundConfigs("169.254.169.254", 80) {
		r := egressRegistry(false, serverconfig.SessionDefinition{
			SessionID: "s", ConnectorType: kind, ConnectorConfig: config, InputMode: "open",
		})
		status, _ := r.StartSession(context.Background(), "s")
		if status == nil || status.LastError == nil || !strings.Contains(*status.LastError, "blocked metadata address") {
			t.Errorf("%s: status %+v", kind, status)
		}
	}
}
