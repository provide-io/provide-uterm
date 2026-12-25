//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"log/slog"
	"net/http"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// The audit log says what was asked for, in the reference's words.
func TestRequestsAreAudited(t *testing.T) {
	var log strings.Builder
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Logger = slog.New(slog.NewTextHandler(&log, nil))
	})
	audited := func(method, path, body string) string {
		t.Helper()
		log.Reset()
		if rec := ts.do(method, path, body, adminHeaders()); rec.Code >= http.StatusBadRequest {
			t.Fatalf("%s %s: %d %s", method, path, rec.Code, rec.Body)
		}
		for line := range strings.Lines(log.String()) {
			if strings.Contains(line, "msg=audit_event") {
				return line
			}
		}
		return ""
	}
	ts.reg.add("s1", "admin1", "public")
	ts.reg.add("s2", "admin1", "public")
	ts.reg.add("s3", "admin1", "public")
	const caller = " principal=admin1 session_id="
	if line := audited("DELETE", "/api/sessions/s3", ""); !strings.Contains(line, `action=session.delete`+caller+`s3 `) {
		t.Errorf("a delete: %s", line)
	}
	line := audited("DELETE", "/api/sessions", `{"filter":{"colour":"red"}}`)
	if !strings.Contains(line, "action=session.bulk_delete"+caller) || !strings.Contains(line, `detail="map[count:2 filter:map[colour:red]]"`) ||
		!strings.Contains(line, "=s1,s2 ") && !strings.Contains(line, "=s2,s1 ") {
		t.Errorf("a bulk delete: %s", line)
	}
	if line := audited("DELETE", "/api/sessions", `{}`); line != "" {
		t.Errorf("a delete of nothing: %s", line)
	}
}

func TestFirstCharacters(t *testing.T) {
	for _, c := range [][2]string{{"", ""}, {"äöü", "äöü"}, {"äöüß", "äöü"}} {
		if got := firstCharacters(c[0], 3); got != c[1] {
			t.Errorf("%q: %q", c[0], got)
		}
	}
}
