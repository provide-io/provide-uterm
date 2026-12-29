//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"fmt"
	"os"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
)

// theOne is a session "one" with these settings, which is not started unless they
// say so.
func theOne(settings document) document {
	return document{"sessions": []any{over(document{"session_id": "one", "auto_start": false}, settings)}}
}

// reported asks what the server says of a session.
func reported(field string) func(*provenServer) any {
	return func(s *provenServer) any { return s.do(ask{path: sessionsPath + "/one"}).object[field] }
}

// plain is a proof of a field that is reported as it is set.
func plain(field string, usual, changed any) func(*testing.T) proof {
	return just(proof{
		given: theOne(document{field: usual}), set: theOne(document{field: changed}),
		ask: reported(field), answers: [2]any{usual, changed},
	})
}

// typed starts a session that records, types into it, and asks what its recording
// holds so long after.
func typed(text string, of func([]recording.Event) bool) func(*provenServer) any {
	return func(s *provenServer) any {
		if !s.eventually(func() bool { return s.hub.Registry.Get("one") != nil }) {
			s.Fatal("the session has no worker")
		}
		if sent, err := s.hub.SendWorker(context.Background(), "one", document{"type": "input", "data": text}); err != nil || !sent {
			s.Fatalf("sent %t: %v", sent, err)
		}
		return s.soon(func() bool {
			held, _ := s.recordings.GetEntries("one", recording.Query{Limit: 500})
			return of(held)
		})
	}
}

func hasEvent(name string) func([]recording.Event) bool {
	return func(events []recording.Event) bool {
		for _, event := range events {
			if fmt.Sprint(event["event"]) == name {
				return true
			}
		}
		return false
	}
}

func hasText(text string) func([]recording.Event) bool {
	return func(events []recording.Event) bool { return strings.Contains(fmt.Sprint(events), text) }
}

// recorded is a server whose session "one" records into memory, at once.
func recorded(settings document) document {
	return over(theOne(document{"auto_start": true}),
		inRecording(over(document{"enabled_by_default": true, "store_type": "memory", "flush_batch_size": 1}, settings)))
}

func inPersistence(settings document) document { return document{"session_persistence": settings} }

// feature asks whether the server says that it has one.
func feature(name string) func(*provenServer) any {
	return func(s *provenServer) any {
		listed, _ := s.do(ask{path: "/api/health"}).object["features"].([]any)
		return slices.Contains(listed, any(name))
	}
}

func onConsole(settings document) document {
	return document{"graphical_targets": []any{over(document{"target_id": "one", "tenant_id": "acme",
		"protocol": "rfb", "target_address": "rfb://vnc.example.test:5900", "name": "First"}, settings)}}
}

// consoles is what acme's admin is shown.
func consoles(field string) func(*provenServer) any {
	return func(s *provenServer) any {
		shown, _ := s.do(ask{path: consolesPath, claims: document{"roles": "admin", "tenant_id": "acme"}}).object["items"].([]any)
		if len(shown) == 0 {
			return "none"
		}
		return fmt.Sprint(shown[0].(document)[field])
	}
}

func consoleProof(field string, value any, answers [2]any, shown string) func(*testing.T) proof {
	return just(proof{given: onConsole(nil), set: onConsole(document{field: value}), ask: consoles(shown), answers: answers})
}

var sessionProofs = map[string]func(*testing.T) proof{
	"recording.enabled_by_default": just(proof{
		given: theOne(nil), set: inRecording(document{"enabled_by_default": true}),
		ask: reported("recording_enabled"), answers: [2]any{false, true},
	}),
	"recording.directory": func(t *testing.T) proof {
		dir := inDir(t, "kept")
		return proof{
			given: recorded(document{"store_type": "local"}), set: inRecording(document{"directory": dir}),
			ask: func(s *provenServer) any {
				return s.soon(func() bool { kept, _ := os.ReadDir(dir); return len(kept) > 0 })
			}, answers: [2]any{false, true},
		}
	},
	"recording.store_type": just(proof{
		set: inRecording(document{"store_type": "memory"}), answers: [2]any{"*recording.LocalFileStore", "*recording.InMemoryStore"},
		ask: func(s *provenServer) any { return fmt.Sprintf("%T", s.recordings) },
	}),
	"recording.max_bytes": just(proof{
		given: recorded(nil), set: inRecording(document{"max_bytes": 1}),
		ask: typed("ls\r", hasEvent("send")), answers: [2]any{true, false},
	}),
	"recording.control_channel_mode": just(proof{
		given: recorded(nil), set: inRecording(document{"control_channel_mode": "wire"}),
		ask: typed("ls\r", hasEvent("wire_send")), answers: [2]any{false, true},
	}),
	"recording.redact_sensitive": just(proof{
		given: recorded(nil), set: inRecording(document{"redact_sensitive": false}),
		ask: typed("password=hunter2\r", hasText("password=hunter2")), answers: [2]any{false, true},
	}),
	"recording.flush_batch_size": just(proof{
		given: recorded(document{"flush_batch_size": 500}), set: inRecording(document{"flush_batch_size": 1}),
		ask: typed("ls\r", hasEvent("send")), answers: [2]any{false, true},
	}),
	"recording.flush_interval_s": just(proof{
		given: recorded(document{"flush_batch_size": 500}), set: inRecording(document{"flush_interval_s": 0.02}),
		ask: typed("ls\r", hasEvent("send")), answers: [2]any{false, true},
	}),

	"session_persistence.persist_capture": func(t *testing.T) proof {
		return proof{
			given: inPersistence(document{"state_dir": inDir(t, "kept")}), set: inPersistence(document{"persist_capture": true}),
			ask: feature("sessions.capture.persist"), answers: [2]any{false, true},
		}
	},
	"session_persistence.previous_keep_days": func(t *testing.T) proof {
		return proof{
			given: inPersistence(document{"state_dir": inDir(t, "kept")}), set: inPersistence(document{"previous_keep_days": 7}),
			ask: feature("sessions.previous"), answers: [2]any{false, true},
		}
	},
	"session_persistence.state_dir": func(t *testing.T) proof {
		dir := inDir(t, "kept")
		return proof{
			given: inPersistence(document{"persist_capture": true, "state_dir": inDir(t, "another")}),
			set:   inPersistence(document{"state_dir": dir}), ask: isThere(dir), answers: [2]any{false, true},
		}
	},

	"sessions.session_id": just(proof{
		given: theOne(nil), set: theOne(document{"session_id": "two"}), answers: [2]any{404, 200},
		ask: status(ask{path: sessionsPath + "/two"}),
	}),
	"sessions.display_name":      plain("display_name", "First", "Second"),
	"sessions.connector_type":    plain("connector_type", "shell", "telnet"),
	"sessions.input_mode":        plain("input_mode", "open", "hijack"),
	"sessions.recording_enabled": plain("recording_enabled", false, true),
	"sessions.tags":              plain("tags", []any{"a"}, []any{"b"}),
	"sessions.connector_config": just(proof{
		given: theOne(document{"auto_start": true, "connector_type": "pty", "connector_config": document{"command": "/bin/cat"}}),
		set: theOne(document{"auto_start": true, "connector_type": "pty", "connector_config": document{
			"command": "/bin/sh", "args": []any{"-c", "echo proven; exec cat"}}}),
		ask: func(s *provenServer) any {
			return holds(2*time.Second, func() bool {
				return strings.Contains(s.do(ask{path: sessionsPath + "/one/snapshot"}).body, "proven")
			})
		}, answers: [2]any{false, true},
	}),
	"sessions.auto_start": just(proof{
		given: theOne(nil), set: theOne(document{"auto_start": true}), answers: [2]any{false, true},
		ask: func(s *provenServer) any { return s.soon(func() bool { return s.hub.Registry.Get("one") != nil }) },
	}),
	"sessions.created_at": just(proof{
		given: theOne(nil), set: theOne(document{"created_at": "1970-01-01T00:00:00Z"}), answers: [2]any{false, true},
		ask: func(s *provenServer) any { return strings.HasPrefix(fmt.Sprint(reported("created_at")(s)), "1970-") },
	}),
	"sessions.owner": just(proof{
		given: theOne(document{"visibility": "private"}), set: theOne(document{"visibility": "private", "owner": "bob"}),
		ask: status(ask{path: sessionsPath + "/one", claims: document{"sub": "bob"}}), answers: [2]any{403, 200},
	}),
	"sessions.tenant_id": just(proof{
		given: theOne(document{"visibility": "private", "owner": "bob"}),
		set:   theOne(document{"visibility": "private", "owner": "bob", "tenant_id": "acme"}),
		ask:   status(ask{path: sessionsPath + "/one", claims: document{"sub": "bob", "tenant_id": "acme"}}), answers: [2]any{404, 200},
	}),
	"sessions.visibility": just(proof{
		given: theOne(nil), set: theOne(document{"visibility": "private"}),
		ask: status(ask{path: sessionsPath + "/one", claims: document{"sub": "bob"}}), answers: [2]any{200, 403},
	}),

	"graphical_targets.target_id":      consoleProof("target_id", "two", [2]any{"one", "two"}, "target_id"),
	"graphical_targets.tenant_id":      consoleProof("tenant_id", "other", [2]any{"one", "none"}, "target_id"),
	"graphical_targets.enabled":        consoleProof("enabled", false, [2]any{"one", "none"}, "target_id"),
	"graphical_targets.protocol":       consoleProof("protocol", "memory", [2]any{"rfb", "memory"}, "protocol"),
	"graphical_targets.target_address": consoleProof("target_address", "rfb://b.example.test:1", [2]any{"vnc.example.test:5900", "b.example.test:1"}, "endpoint"),
	"graphical_targets.name":           consoleProof("name", "Second", [2]any{"First", "Second"}, "display_name"),
	"graphical_targets.width":          consoleProof("width", 800, [2]any{"640", "800"}, "width"),
	"graphical_targets.height":         consoleProof("height", 600, [2]any{"480", "600"}, "height"),
}
