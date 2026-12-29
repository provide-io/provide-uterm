//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"log/slog"
	"net/http"
	"reflect"
	"strings"
	"sync"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// annotatingRegistry is the fake registry, keeping each annotation it is asked
// to record.
type annotatingRegistry struct {
	*fakeRegistry
	mu   sync.Mutex
	anns []Annotation
}

func (r *annotatingRegistry) AnnotateSession(_ context.Context, _ string, ann Annotation) (float64, int, error) {
	r.mu.Lock()
	r.anns = append(r.anns, ann)
	r.mu.Unlock()
	return 1.5, 99, nil
}

// An operator annotation is recorded through the registry and published on the
// hub's event ring — what /events and /events/watch serve — as the reference's
// annotate_session does, and the answer's seq is that event's.
func TestAnnotationIsPublishedAsAHubEvent(t *testing.T) {
	var reg *annotatingRegistry
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		reg = &annotatingRegistry{fakeRegistry: deps.Registry.(*fakeRegistry)}
		deps.Registry = reg
	})
	ts.reg.add("s1", "admin1", "public")
	ts.hub.Registry.Put("s1", hub.NewWorkerTermState())

	for want := 1; want <= 2; want++ {
		rec := ts.do("POST", "/api/sessions/s1/annotate", `{"label":" note ","description":"why","severity":"high"}`, adminHeaders())
		if rec.Code != http.StatusOK {
			t.Fatalf("annotate: %d %s", rec.Code, rec.Body.String())
		}
		if body := decode(t, rec.Body.Bytes()); body["seq"] != float64(want) {
			t.Fatalf("seq = %v, want the hub event's %d", body["seq"], want)
		}
	}
	events := ts.hub.GetRecentEvents(context.Background(), "s1", 10)
	want := map[string]any{"label": "note", "description": "why", "severity": "high", "source": "agent", "principal": "admin1"}
	if len(events) != 2 || events[0]["type"] != "annotation" || !reflect.DeepEqual(events[0]["data"], want) {
		t.Fatalf("hub events = %v", events)
	}
	reg.mu.Lock()
	defer reg.mu.Unlock()
	if len(reg.anns) != 2 || reg.anns[0] != (Annotation{Label: "note", Description: "why", Severity: "high", Principal: "admin1"}) {
		t.Fatalf("registry asked to record %v", reg.anns)
	}
}

// The audit log is read by others than the session is: it gets the annotation
// with its secrets taken out, as live observers do.
func TestAnnotationIsAuditedRedacted(t *testing.T) {
	var log strings.Builder
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Logger = slog.New(slog.NewTextHandler(&log, nil))
	})
	ts.reg.add("s1", "admin1", "public")
	const secret = "AKIAABCDEFGHIJKLMNOP" // pragma: allowlist secret
	rec := ts.do("POST", "/api/sessions/s1/annotate", `{"label":"key","description":"found `+secret+`"}`, adminHeaders())
	if rec.Code != http.StatusOK {
		t.Fatalf("%d %s", rec.Code, rec.Body)
	}
	if text := log.String(); !strings.Contains(text, "session.annotate") || strings.Contains(text, secret) {
		t.Errorf("logged %s", text)
	}
}

// A recording that cannot be written is a server error, not "no runtime", and
// what went wrong is the server's to know.
func TestAnnotationRecordingFailureIs500(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("s1", "admin1", "public")
	ts.reg.annotateErr = errors.New("disk full")
	rec := ts.do("POST", "/api/sessions/s1/annotate", `{"label":"x"}`, adminHeaders())
	if rec.Code != http.StatusInternalServerError || decode(t, rec.Body.Bytes())["detail"] != annotationFailed {
		t.Fatalf("%d %s", rec.Code, rec.Body.String())
	}
}
