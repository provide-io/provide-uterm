//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

func inPam(settings document) document       { return document{"pam": settings} }
func inRecording(settings document) document { return document{"recording": settings} }

// slowly is how with a delay that a setting of 0.05 s does not wait for.
func slowly(how says) says {
	how.slow = 300 * time.Millisecond
	return how
}

var (
	yes = says{reply: document{"action": "allow", "allow": true}}
	no  = says{reply: document{"action": "deny", "allow": false, "reason": "no"}}
)

// policy asks what the server's gate says to something that is typed.
func policy(s *provenServer) any {
	said, err := s.hub.PolicyGate().InterceptInput(context.Background(), "ls", hub.PolicyContext{WorkerID: "w1"})
	if err != nil {
		s.Fatal(err)
	}
	return said.Action
}

// judged asks whether somebody who joins a session is closed soon.
func judged(limit time.Duration) func(*provenServer) any {
	return func(s *provenServer) any {
		conn := &judgedConn{closed: make(chan string, 1)}
		if _, err := s.hub.RegisterBrowser(context.Background(), "w1", conn, "operator", false); err != nil {
			s.Fatal(err)
		}
		return holds(limit, func() bool { return len(conn.closed) > 0 })
	}
}

// joinTold asks whether the servers call e, as wanted, once somebody has joined a
// session.
func joinTold(e *endpoint, wanted func(received) bool) func(*provenServer) any {
	return func(s *provenServer) any {
		conn := &judgedConn{closed: make(chan string, 1)}
		if _, err := s.hub.RegisterBrowser(context.Background(), "w1", conn, "operator", false); err != nil {
			s.Fatal(err)
		}
		return e.called(2*time.Second, wanted)
	}
}

// signedWith tells whether what was received is signed with key.
func signedWith(key string) func(received) bool {
	return func(r received) bool {
		return r.header.Get("X-Uterm-Signature") == sign(key, r.body, r.header.Get("X-Uterm-Timestamp"))
	}
}

// login tells the server's PAM listener of one that opens, and returns the
// sessions that there are soon after.
func login(s *provenServer, socket string, event document) []document {
	s.Helper()
	var conn net.Conn
	if !s.soon(func() bool {
		var err error
		conn, err = net.Dial("unix", socket)
		return err == nil
	}) {
		return nil
	}
	defer func() { _ = conn.Close() }()
	line, _ := json.Marshal(over(document{"event": "open", "username": "bob", "tty": "/dev/pts/9", "pid": os.Getpid()}, event))
	// Who may not tell the server of logins can find the connection closed by now.
	_, _ = conn.Write(append(line, '\n'))
	var made []document
	s.soon(func() bool {
		made = nil
		for _, it := range s.registry.ListWithDefinitions(context.Background()) {
			text, _ := json.Marshal(it.Definition)
			var one document
			_ = json.Unmarshal(text, &one)
			made = append(made, one)
		}
		return len(made) > 0
	})
	return made
}

// pamProof is a proof of a server that is told of logins; ask gets the socket.
func pamProof(t *testing.T, given document, set document, answers [2]any, ask func(s *provenServer, dir string) any) proof {
	t.Helper()
	dir := shortCaptureDir(t)
	return proof{
		given: over(inPam(document{"notify_socket": filepath.Join(dir, "n.sock")}), given), set: set,
		ask: func(s *provenServer) any { return ask(s, dir) }, answers: answers,
	}
}

// madeBy asks what the login's session is by field, nil without one.
func madeBy(event document, field string) func(*provenServer, string) any {
	return func(s *provenServer, dir string) any {
		for _, one := range login(s, filepath.Join(dir, "n.sock"), withSocketIn(dir, event)) {
			return one[field]
		}
		return nil
	}
}

func withSocketIn(dir string, event document) document {
	if name, named := event["capture_socket"].(string); named {
		event = over(event, document{"capture_socket": strings.ReplaceAll(name, "DIR", dir)})
	}
	return event
}

var (
	capturing = document{"mode": "capture", "capture_socket": "DIR/c.sock"}
	notifying = document{"mode": "notify"}
	byCapture = inPam(document{"mode": "capture"})
)

func governanceProof(t *testing.T, name string, setting string, value any, how says, answers [2]any) proof {
	t.Helper()
	return proof{
		given: inGovernance(document{name + "_webhook_url": newEndpoint(t, how).URL}),
		set:   inGovernance(document{name + "_webhook_" + setting: value}),
		ask:   policy, answers: answers,
	}
}

func outputText(s *provenServer) any {
	text, err := s.hub.RedactTextForPrincipal(context.Background(), "w1", "pwd=sample", &hub.Principal{})
	if err != nil {
		s.Fatal(err)
	}
	return text
}

var outputAnswer = says{reply: document{"rules": []document{{"pattern": "sample", "replacement": "X"}}}}

func outputEndpoint(t *testing.T, how says) document {
	t.Helper()
	return inGovernance(document{"output_policy": "webhook", "output_policy_webhook_url": newEndpoint(t, how).URL})
}

var webhookProofs = map[string]func(*testing.T) proof{
	"governance.output_policy": func(*testing.T) proof {
		return proof{set: inGovernance(document{"output_policy": "default"}), ask: outputText, answers: [2]any{"pwd=sample", "[PASSWORD_REDACTED]"}}
	},
	"governance.output_policy_webhook_url": func(t *testing.T) proof {
		return proof{given: outputEndpoint(t, yes), set: inGovernance(document{"output_policy_webhook_url": newEndpoint(t, outputAnswer).URL}), ask: outputText, answers: [2]any{"[PASSWORD_REDACTED]", "pwd=X"}}
	},
	"governance.output_policy_webhook_secret": func(t *testing.T) proof {
		return proof{given: outputEndpoint(t, outputAnswer), set: inGovernance(document{"output_policy_webhook_secret": otherKey}), ask: outputText, answers: [2]any{"pwd=X", "[PASSWORD_REDACTED]"}}
	},
	"governance.output_policy_webhook_timeout_s": func(t *testing.T) proof {
		return proof{given: outputEndpoint(t, slowly(outputAnswer)), set: inGovernance(document{"output_policy_webhook_timeout_s": 0.05}), ask: outputText, answers: [2]any{"pwd=X", "[PASSWORD_REDACTED]"}}
	},
	"governance.policy_webhook_url": func(t *testing.T) proof {
		return proof{
			set: inGovernance(document{"policy_webhook_url": newEndpoint(t, no).URL}),
			ask: policy, answers: [2]any{"allow", "deny"},
		}
	},
	"governance.policy_webhook_secret": func(t *testing.T) proof {
		return governanceProof(t, "policy", "secret", otherKey, yes, [2]any{"allow", "deny"})
	},
	"governance.policy_webhook_timeout_s": func(t *testing.T) proof {
		return governanceProof(t, "policy", "timeout_s", 0.05, slowly(yes), [2]any{"allow", "deny"})
	},

	"governance.authz_webhook_url": func(t *testing.T) proof {
		return proof{
			set: inGovernance(document{"authz_webhook_url": newEndpoint(t, no).URL}),
			ask: status(ask{path: approvalsPath}), answers: [2]any{200, 403},
		}
	},
	"governance.authz_webhook_secret": func(t *testing.T) proof {
		return proof{
			given: inGovernance(document{"authz_webhook_url": newEndpoint(t, yes).URL}),
			set:   inGovernance(document{"authz_webhook_secret": otherKey}),
			ask:   status(ask{path: approvalsPath}), answers: [2]any{200, 403},
		}
	},
	"governance.authz_webhook_timeout_s": func(t *testing.T) proof {
		return proof{
			given: inGovernance(document{"authz_webhook_url": newEndpoint(t, slowly(yes)).URL}),
			set:   inGovernance(document{"authz_webhook_timeout_s": 0.05}),
			ask:   status(ask{path: approvalsPath}), answers: [2]any{200, 403},
		}
	},

	"governance.behavioral_audit_url": func(t *testing.T) proof {
		return proof{
			given: inGovernance(document{"behavioral_audit_interval_s": 1}),
			set:   inGovernance(document{"behavioral_audit_url": newEndpoint(t, no).URL}),
			ask:   judged(3 * time.Second), answers: [2]any{false, true},
		}
	},
	"governance.behavioral_audit_secret": func(t *testing.T) proof {
		return proof{
			given: inGovernance(document{"behavioral_audit_interval_s": 1, "behavioral_audit_url": newEndpoint(t, yes).URL}),
			set:   inGovernance(document{"behavioral_audit_secret": otherKey}),
			ask:   judged(3 * time.Second), answers: [2]any{false, true},
		}
	},
	"governance.behavioral_audit_interval_s": func(t *testing.T) proof {
		return proof{
			given: inGovernance(document{"behavioral_audit_url": newEndpoint(t, no).URL}),
			set:   inGovernance(document{"behavioral_audit_interval_s": 1}),
			ask:   judged(3 * time.Second), answers: [2]any{false, true},
		}
	},
	"governance.behavioral_fail_open": func(t *testing.T) proof {
		return proof{
			given: inGovernance(document{"behavioral_audit_interval_s": 1,
				"behavioral_audit_url": newEndpoint(t, says{status: http.StatusTeapot}).URL}),
			set: inGovernance(document{"behavioral_fail_open": true}),
			ask: judged(3 * time.Second), answers: [2]any{true, false},
		}
	},
	"governance.behavioral_max_cps":    func(t *testing.T) proof { return thresholdProof(t, "max_cps") },
	"governance.behavioral_min_jitter": func(t *testing.T) proof { return thresholdProof(t, "min_jitter") },

	"governance.telemetry_webhook_url": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return proof{
			set: inGovernance(document{"telemetry_webhook_url": e.URL}),
			ask: joinTold(e, anyCall), answers: [2]any{false, true},
		}
	},
	"governance.telemetry_webhook_secret": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return proof{
			given: inGovernance(document{"telemetry_webhook_url": e.URL}),
			set:   inGovernance(document{"telemetry_webhook_secret": otherKey}),
			ask:   joinTold(e, signedWith(otherKey)), answers: [2]any{false, true},
		}
	},
	"governance.telemetry_webhook_timeout_s": func(t *testing.T) proof {
		e := newEndpoint(t, slowly(yes))
		return proof{
			given: inGovernance(document{"telemetry_webhook_url": e.URL}),
			set:   inGovernance(document{"telemetry_webhook_timeout_s": 0.05}),
			ask: func(s *provenServer) any { // the second event waits until the first is given up
				calls := func() int {
					e.mu.Lock()
					defer e.mu.Unlock()
					return len(e.seen)
				}
				before := calls()
				judged(0)(s)
				judged(0)(s)
				return holds(200*time.Millisecond, func() bool { return calls() == before+2 })
			},
			answers: [2]any{false, true},
		}
	},

	"governance.registry_webhook_url": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return proof{
			given: inGovernance(document{"registry_webhook_interval_s": 0.05}),
			set:   inGovernance(document{"registry_webhook_url": e.URL}),
			ask:   announced(e, anyCall), answers: [2]any{false, true},
		}
	},
	"governance.registry_webhook_secret": func(t *testing.T) proof {
		return announcement(t, inGovernance(document{"registry_webhook_secret": otherKey}),
			func(r received) bool { return r.header.Get("Authorization") == "Bearer "+otherKey })
	},
	"governance.registry_webhook_interval_s": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return proof{
			given: inGovernance(document{"registry_webhook_url": e.URL}),
			set:   inGovernance(document{"registry_webhook_interval_s": 0.05}),
			ask:   announced(e, anyCall), answers: [2]any{false, true},
		}
	},
	"governance.discovery_provider": func(t *testing.T) proof {
		p := announcement(t, inGovernance(document{"discovery_provider": "none"}), anyCall)
		p.answers = [2]any{true, false}
		return p
	},
	"server.node_id": func(t *testing.T) proof {
		return announcement(t, inServer(document{"node_id": "n7"}),
			func(r received) bool { return r.object["node_id"] == "n7" })
	},

	"security.egress_proxy_url": func(t *testing.T) proof {
		e := newEndpoint(t, says{status: http.StatusBadGateway})
		return proof{
			given: inGovernance(document{"policy_webhook_url": "https://policy.invalid/"}),
			set:   inSecurity(document{"egress_proxy_url": e.URL}),
			ask: func(s *provenServer) any {
				policy(s)
				return e.called(s.window, func(r received) bool { return r.path == "policy.invalid:443" })
			},
			answers: [2]any{false, true},
		}
	},
	"webhooks.allow_loopback_destinations": func(t *testing.T) proof {
		return proof{
			given:   over(exposed, oneSession("auto_start", false)),
			set:     document{"webhooks": document{"allow_loopback_destinations": true}},
			ask:     status(ask{path: sessionsPath + "/one/webhooks", body: document{"url": newEndpoint(t, yes).URL}}),
			answers: [2]any{422, 200},
		}
	},

	"recording.webhook_url": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return proof{
			given: inRecording(document{"store_type": "webhook", "webhook_url": newEndpoint(t, yes).URL}),
			set:   inRecording(document{"webhook_url": e.URL}),
			ask:   recordedAt(e, anyCall), answers: [2]any{false, true},
		}
	},
	"recording.webhook_secret": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return proof{
			given: inRecording(document{"store_type": "webhook", "webhook_url": e.URL}),
			set:   inRecording(document{"webhook_secret": otherKey}),
			ask: recordedAt(e, func(r received) bool {
				return strings.Contains(fmt.Sprint(r.header), otherKey) || signedWith(otherKey)(r)
			}), answers: [2]any{false, true},
		}
	},
	"recording.webhook_timeout_s": func(t *testing.T) proof {
		e := newEndpoint(t, slowly(yes))
		return proof{
			given: inRecording(document{"store_type": "webhook", "webhook_url": e.URL}),
			set:   inRecording(document{"webhook_timeout_s": 0.05}),
			ask: func(s *provenServer) any {
				begun := time.Now()
				_ = s.recordings.StartSession("one", nil)
				return time.Since(begun) < 250*time.Millisecond
			},
			answers: [2]any{false, true},
		}
	},

	"pam.notify_socket": func(t *testing.T) proof {
		dir := shortCaptureDir(t)
		return proof{
			given: byCapture, set: inPam(document{"notify_socket": filepath.Join(dir, "n.sock")}),
			ask:     func(s *provenServer) any { return madeBy(capturing, "connector_type")(s, dir) },
			answers: [2]any{nil, "pty_capture"},
		}
	},
	"pam.mode": func(t *testing.T) proof {
		return pamProof(t, nil, byCapture, [2]any{nil, "pty_capture"}, madeBy(capturing, "connector_type"))
	},
	"pam.auto_session": func(t *testing.T) proof {
		return pamProof(t, nil, inPam(document{"auto_session": true}), [2]any{nil, "pty"}, madeBy(notifying, "connector_type"))
	},
	"pam.auto_session_command": func(t *testing.T) proof {
		return pamProof(t, inPam(document{"auto_session": true}), inPam(document{"auto_session_command": "/bin/cat"}),
			[2]any{"/bin/bash", "/bin/cat"}, func(s *provenServer, dir string) any {
				config, _ := madeBy(notifying, "connector_config")(s, dir).(document)
				return config["command"]
			})
	},
	"pam.capture_socket_dir": func(t *testing.T) proof {
		return pamProof(t, byCapture, inPam(document{"capture_socket_dir": "/run/uterm-capture"}),
			[2]any{"pty_capture", nil}, madeBy(capturing, "connector_type"))
	},
	"pam.capture_socket_mode": func(t *testing.T) proof {
		return pamProof(t, byCapture, inPam(document{"capture_socket_mode": 0o660}),
			[2]any{"-rw-------", "-rw-rw----"}, func(s *provenServer, dir string) any {
				login(s, filepath.Join(dir, "n.sock"), withSocketIn(dir, capturing))
				socket := filepath.Join(dir, "c.sock")
				s.eventually(func() bool { // it has its mode once it listens
					conn, err := net.Dial("unix", socket)
					if err == nil {
						_ = conn.Close()
					}
					return err == nil
				})
				info, err := os.Stat(socket)
				if err != nil {
					s.Fatal(err)
				}
				return info.Mode().Perm().String()
			})
	},
	"pam.require_peer_uids": func(t *testing.T) proof {
		if runtime.GOOS != "linux" {
			t.Skip("only Linux says who has connected")
		}
		return pamProof(t, byCapture, inPam(document{"require_peer_uids": []any{os.Geteuid() + 1}}),
			[2]any{"pty_capture", nil}, madeBy(capturing, "connector_type"))
	},
	"pam.capture_owner": func(t *testing.T) proof {
		return pamProof(t, byCapture, inPam(document{"capture_owner": "none"}),
			[2]any{"bob", nil}, madeBy(capturing, "owner"))
	},
	"pam.tenant_id": func(t *testing.T) proof {
		return pamProof(t, byCapture, inPam(document{"tenant_id": "acme"}), [2]any{nil, "acme"}, madeBy(capturing, "tenant_id"))
	},
	"pam.capture_owner_hook_url": func(t *testing.T) proof {
		return hookProof(t, hooked(t, says{status: http.StatusTeapot}),
			document{"capture_owner_hook_url": newEndpoint(t, owner).URL}, [2]any{nil, "carol"})
	},
	"pam.capture_owner_hook_secret": func(t *testing.T) proof {
		return hookProof(t, hooked(t, owner), document{"capture_owner_hook_secret": otherKey}, [2]any{"carol", nil})
	},
	"pam.capture_owner_hook_timeout_s": func(t *testing.T) proof {
		return hookProof(t, hooked(t, slowly(owner)), document{"capture_owner_hook_timeout_s": 0.1}, [2]any{"carol", nil})
	},
	"pam.relay_url": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return relayProof(t, e, document{"relay_token": proofKey}, document{"relay_url": e.URL}, anyCall)
	},
	"pam.relay_token": func(t *testing.T) proof {
		e := newEndpoint(t, yes)
		return relayProof(t, e, document{"relay_url": e.URL}, document{"relay_token": otherKey},
			func(r received) bool { return r.header.Get("Authorization") == "Bearer "+otherKey })
	},
}

// owner is how a hook answers that gives a login to carol.
var owner = says{reply: document{"owner": "carol"}, withNonce: true}

func hooked(t *testing.T, how says) document {
	t.Helper()
	return over(byCapture, inPam(document{"capture_owner": "hook",
		"capture_owner_hook_url": newEndpoint(t, how).URL, "capture_owner_hook_secret": proofKey}))
}

func hookProof(t *testing.T, given, set document, answers [2]any) proof {
	t.Helper()
	return pamProof(t, given, inPam(set), answers, func(s *provenServer, dir string) any {
		var made []document // the hook is waited for
		s.eventually(func() bool {
			made = login(s, filepath.Join(dir, "n.sock"), withSocketIn(dir, capturing))
			return len(made) > 0
		})
		var named any
		holds(max(time.Second, s.window), func() bool {
			def, _ := s.registry.GetDefinition(context.Background(), made[0]["session_id"].(string))
			if def != nil && def.Owner != nil {
				named = *def.Owner
			}
			return named != nil
		})
		return named
	})
}

func relayProof(t *testing.T, e *endpoint, given, set document, wanted func(received) bool) proof {
	t.Helper()
	return pamProof(t, inPam(given), inPam(set), [2]any{false, true}, func(s *provenServer, dir string) any {
		login(s, filepath.Join(dir, "n.sock"), notifying)
		return e.called(s.window, func(r received) bool { return r.path == "/api/pam-events" && wanted(r) })
	})
}

// announced asks whether the server makes itself known at e, as wanted.
func announced(e *endpoint, wanted func(received) bool) func(*provenServer) any {
	return func(s *provenServer) any { return e.called(s.window, wanted) }
}

// announcement is a proof of a server that makes itself known.
func announcement(t *testing.T, set document, wanted func(received) bool) proof {
	t.Helper()
	e := newEndpoint(t, yes)
	return proof{
		given: inGovernance(document{"registry_webhook_url": e.URL, "registry_webhook_interval_s": 0.05}), set: set,
		ask: announced(e, wanted), answers: [2]any{false, true},
	}
}

// thresholdProof is of a number that the behavioral webhook is told.
func thresholdProof(t *testing.T, name string) proof {
	t.Helper()
	e := newEndpoint(t, yes)
	return proof{
		given: inGovernance(document{"behavioral_audit_url": e.URL, "behavioral_audit_interval_s": 1}),
		set:   inGovernance(document{"behavioral_" + name: 0.5}),
		ask: joinTold(e, func(r received) bool {
			thresholds, _ := r.object["thresholds"].(document)
			return thresholds[name] == 0.5
		}),
		answers: [2]any{false, true},
	}
}

// recordedAt asks whether a recording is sent to e, as wanted.
func recordedAt(e *endpoint, wanted func(received) bool) func(*provenServer) any {
	return func(s *provenServer) any {
		if err := s.recordings.StartSession("one", document{}); err != nil {
			s.Fatal(err)
		}
		return e.called(s.window, wanted)
	}
}
