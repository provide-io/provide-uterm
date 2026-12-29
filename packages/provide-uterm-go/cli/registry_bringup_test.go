//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	uptty "github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

func TestTheWaitsGrowAndTheLastStays(t *testing.T) {
	waits := retryWaits{after: NewSessionRegistry(&serverconfig.UtermServerConfig{}).retryAfter}
	var ms []int64
	for range 7 {
		ms = append(ms, waits.next().Milliseconds())
	}
	if !slices.Equal(ms, []int64{250, 500, 1000, 2000, 5000, 5000, 5000}) {
		t.Error(ms)
	}
}

// failing is slowDial with a session whose first attempt has failed, and that waits for
// so long before the next.
func failing(t *testing.T, wait time.Duration) (*SessionRegistryImpl, chan serverconfig.SessionDefinition, chan dialled) {
	t.Helper()
	r, begun, ends := slowDial(t)
	r.retryAfter = []time.Duration{wait}
	startNow(t.Context(), t, r)
	<-begun
	ends <- dialled{err: errors.New("down, password=hunter2hunter2")}
	waitFor(t, "the first attempt's end", func() bool {
		status, _ := r.GetSession(t.Context(), "s")
		return status.LifecycleState == server.LifecycleError
	})
	status, _ := r.GetSession(t.Context(), "s")
	if status.Connected || status.StoppedAt != nil || !strings.HasPrefix(*status.LastError, "down, ") || strings.Contains(*status.LastError, "hunter2") {
		t.Fatalf("between two attempts: %+v", status)
	}
	return r, begun, ends
}

func TestASessionThatCannotBeReachedIsTriedAgain(t *testing.T) {
	r, begun, ends := failing(t, 50*time.Millisecond)
	for range 3 {
		<-begun
		if status, _ := r.GetSession(t.Context(), "s"); status.LifecycleState != server.LifecycleStarting || status.LastError == nil {
			t.Errorf("during a further attempt: %+v", status)
		}
		ends <- dialled{err: errors.New("still down")}
	}
	<-begun
	ends <- dialled{conn: newFakeConnector()}
	waitFor(t, "the session", func() bool {
		status, _ := r.GetSession(t.Context(), "s")
		return status.LifecycleState == server.LifecycleRunning && status.Connected && status.LastError == nil
	})
	dialsNoMore(t, begun)
}

// Whatever ends the wait ends it at once, and what follows is not dialled twice.
func TestWhatHappensWhileASessionWaits(t *testing.T) {
	ctx := t.Context()
	t.Run("a stop", func(t *testing.T) {
		r, begun, _ := failing(t, time.Hour)
		status, err := r.StopSession(ctx, "s")
		if err != nil || status.LifecycleState != server.LifecycleStopped || status.LastError == nil || status.StoppedAt == nil {
			t.Errorf("%+v, %v", status, err)
		}
		r.Shutdown(ctx)
		dialsNoMore(t, begun)
	})
	t.Run("a start", func(t *testing.T) {
		r, begun, _ := failing(t, time.Hour)
		if status, err := r.StartSession(ctx, "s"); err != nil || status.LifecycleState != server.LifecycleError {
			t.Errorf("%+v, %v", status, err)
		}
		dialsNoMore(t, begun)
		r.Shutdown(ctx)
	})
	t.Run("a restart", func(t *testing.T) {
		r, begun, ends := failing(t, time.Hour)
		if status, err := r.RestartSession(ctx, "s"); err != nil || status.LifecycleState != server.LifecycleStarting || status.LastError != nil {
			t.Errorf("%+v, %v", status, err)
		}
		<-begun
		ends <- dialled{conn: newFakeConnector()}
		if status, _ := attempted(ctx, r, "s"); status.LifecycleState != server.LifecycleRunning {
			t.Errorf("%+v", status)
		}
		dialsNoMore(t, begun)
	})
	t.Run("a deletion, and another of the name", func(t *testing.T) {
		r, begun, ends := failing(t, time.Hour)
		if err := r.DeleteSession(ctx, "s"); err != nil {
			t.Fatal(err)
		}
		plainSession(t, r, map[string]any{"session_id": "s"})
		dialsNoMore(t, begun)
		startNow(ctx, t, r)
		<-begun
		ends <- dialled{conn: newFakeConnector()}
		if status, _ := attempted(ctx, r, "s"); status.LifecycleState != server.LifecycleRunning {
			t.Errorf("%+v", status)
		}
	})
	t.Run("a change", func(t *testing.T) {
		r, begun, ends := failing(t, 200*time.Millisecond)
		if st := updated(t, r, "s", map[string]any{"connector_config": map[string]any{"host": "new.example"}, "input_mode": "hijack"}); st.ConfigPendingRestart {
			t.Errorf("a restart is owed: %+v", st)
		}
		if def := <-begun; def.ConnectorConfig["host"] != "new.example" || def.InputMode != "hijack" {
			t.Errorf("dialled as it was: %+v", def)
		}
		ends <- dialled{conn: newFakeConnector()}
	})
	t.Run("another worker", func(t *testing.T) {
		r, begun, ends := failing(t, 200*time.Millisecond)
		r.SetHubLink(ctx, hub.NewTermHub(hub.TermHubConfig{}), replacing(t), "")
		<-begun
		conn := newFakeConnector()
		ends <- dialled{conn: conn}
		waitFor(t, "the end", func() bool {
			status, _ := r.GetSession(ctx, "s")
			return status.LifecycleState == server.LifecycleStopped && *status.LastError == "another worker took over this session"
		})
		waitFor(t, "the connector's end", func() bool { return conn.Session() == nil })
		dialsNoMore(t, begun)
	})
}

// The hub's attempts go on counting where the connector's ended.
func TestTheWaitsForTheHubAreTheSessions(t *testing.T) {
	r, begun, ends := slowDial(t)
	r.retryAfter = []time.Duration{time.Millisecond, time.Hour}
	r.SetHubLink(t.Context(), hub.NewTermHub(hub.TermHubConfig{}), "http://127.0.0.1:1", "")
	startNow(t.Context(), t, r)
	<-begun
	ends <- dialled{err: errors.New("down")}
	<-begun
	ends <- dialled{conn: newFakeConnector()}
	waitFor(t, "the hub's absence", func() bool {
		status, _ := r.GetSession(t.Context(), "s")
		return status.LifecycleState == server.LifecycleError
	})
	time.Sleep(20 * time.Millisecond)
	r.Shutdown(context.Background())
	if waits := r.entries["s"].waits; waits.tried != 2 {
		t.Errorf("%d attempts failed", waits.tried)
	}
}

func TestWhatCannotSucceedIsNotTriedAgain(t *testing.T) {
	refusal := func(status int) error {
		return fmt.Errorf("failed: %w", &transports.HandshakeError{Status: status, Err: errors.New("no")})
	}
	run := func(errno syscall.Errno) error {
		return fmt.Errorf("pty start: %w", &fs.PathError{Op: "fork/exec", Path: "/x", Err: errno})
	}
	for name, row := range map[string]struct {
		err   error
		final bool
	}{
		"settings":              {&transports.SettingsError{Err: errors.New("no such type")}, true},
		"an address":            {fmt.Errorf("dial: %w", &egress.BlockedError{Msg: "blocked"}), true},
		"a user":                {fmt.Errorf("pty start: %w", &uptty.UidMapError{}), true},
		"unauthorized":          {refusal(http.StatusUnauthorized), true},
		"forbidden":             {refusal(http.StatusForbidden), true},
		"not found":             {refusal(http.StatusNotFound), true},
		"a server that is down": {refusal(http.StatusBadGateway), false},
		"no such program":       {run(syscall.ENOENT), true},
		"no more processes":     {run(syscall.EAGAIN), false},
		"no more memory":        {run(syscall.ENOMEM), false},
		"a socket in use":       {&fs.PathError{Op: "bind", Path: "/x", Err: syscall.EADDRINUSE}, false},
		"nobody there":          {&net.OpError{Op: "dial", Err: os.NewSyscallError("connect", syscall.ECONNREFUSED)}, false},
	} {
		if isFinal(row.err) != row.final {
			t.Errorf("%s: want %t", name, row.final)
		}
	}
}

// A real target of each kind that is late, or will not have the session.
func TestARealTargetThatIsLate(t *testing.T) {
	nobody, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	address := nobody.Addr().String()
	_ = nobody.Close()
	refusing := httptest.NewServer(http.NotFoundHandler())
	defer refusing.Close()

	// Populate the registry before any background connector can read it.
	port := nobody.Addr().(*net.TCPAddr).Port
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{Sessions: []serverconfig.SessionDefinition{
		{SessionID: "late", InputMode: "open", ConnectorType: "telnet", ConnectorConfig: map[string]any{"host": "127.0.0.1", "port": port}},
		{SessionID: "refused", InputMode: "open", ConnectorType: "websocket", ConnectorConfig: map[string]any{"url": "ws" + strings.TrimPrefix(refusing.URL, "http")}},
		{SessionID: "absent", InputMode: "open", ConnectorType: "pty", ConnectorConfig: map[string]any{"command": "/no/such/program"}},
	}})
	r.retryAfter = []time.Duration{20 * time.Millisecond}
	defer r.Shutdown(context.Background())
	for _, id := range []string{"late", "refused", "absent"} {
		if _, err := r.StartSession(t.Context(), id); err != nil {
			t.Fatal(err)
		}
	}
	state := func(id string, want server.SessionLifecycleState) func() bool {
		return func() bool {
			status, _ := r.GetSession(t.Context(), id)
			return status.LifecycleState == want && (want == server.LifecycleRunning) == (status.LastError == nil)
		}
	}
	waitFor(t, "a refusal", state("refused", server.LifecycleStopped))
	waitFor(t, "a missing program", state("absent", server.LifecycleStopped))
	waitFor(t, "a first failure", state("late", server.LifecycleError))
	there, err := net.Listen("tcp", address)
	if err != nil {
		t.Skip("somebody else has the port by now")
	}
	defer func() { _ = there.Close() }()
	waitFor(t, "the session", state("late", server.LifecycleRunning))
}

// A shutdown waits for a connector that is still starting, and not for ever.
func TestAShutdownLetsGoOfWhatIsStillStarting(t *testing.T) {
	r, begun, ends := slowDial(t)
	startNow(t.Context(), t, r)
	<-begun
	late := newFakeConnector()
	go func() {
		time.Sleep(20 * time.Millisecond)
		ends <- dialled{conn: late}
	}()
	r.Shutdown(context.Background())
	if late.IsConnected() {
		t.Error("the program of a connector that came up during the shutdown was left")
	}

	startNow(t.Context(), t, r)
	<-begun
	_, _ = r.StopSession(t.Context(), "s")
	r.letGo([]string{"s", "deleted"}, time.Millisecond)
	ends <- dialled{err: context.Canceled}
}
