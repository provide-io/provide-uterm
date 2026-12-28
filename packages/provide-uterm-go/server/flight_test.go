//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime/pprof"
	"runtime/trace"
	"testing"
	"testing/synctest"
	"time"
)

func flightEnv(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	t.Setenv("UTERM_GO_FLIGHT_DIR", dir)
	t.Setenv("UTERM_GO_FLIGHT_SLOW", "")
	t.Setenv("UTERM_GO_FLIGHT_GOROUTINES", "")
	return dir
}

func TestFlightSettings(t *testing.T) {
	dir := flightEnv(t)
	t.Setenv("UTERM_GO_FLIGHT_DIR", "")
	if f, err := startFlight(slog.Default()); f != nil || err != nil {
		t.Fatalf("default: %v %v", f, err)
	}
	for _, pair := range [][2]string{
		{"UTERM_GO_FLIGHT_DIR", filepath.Join(dir, "missing")},
		{"UTERM_GO_FLIGHT_DIR", "flight_test.go"},
		{"UTERM_GO_FLIGHT_SLOW", "0s"},
		{"UTERM_GO_FLIGHT_GOROUTINES", "bad"},
	} {
		t.Run(pair[0], func(t *testing.T) {
			t.Setenv("UTERM_GO_FLIGHT_DIR", dir)
			t.Setenv(pair[0], pair[1])
			if f, err := startFlight(slog.Default()); err == nil {
				f.stop()
				t.Fatal("invalid setting accepted")
			}
		})
	}
}

func TestFlightTimingAndLabels(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		f := &flightWatch{slow: time.Second, trigger: make(chan string, 1), done: make(chan struct{})}
		ctx := context.WithValue(t.Context(), flightKey{}, f)
		req := httptest.NewRequestWithContext(ctx, "POST", "/private-id?value=private", nil)
		serve := func(w http.ResponseWriter, r *http.Request) {
			if op, ok := pprof.Label(r.Context(), "uterm.operation"); !ok || op != "session.create" {
				t.Fatalf("operation %q", op)
			}
			w.WriteHeader(http.StatusCreated)
		}
		rec := httptest.NewRecorder()
		timedOperation("session.create", serve)(rec, req)
		if rec.Code != http.StatusCreated {
			t.Fatal(rec.Code)
		}
		observe("ws.browser", func(http.ResponseWriter, *http.Request) { synctest.Sleep(3 * time.Second) })(rec, req)
		if len(f.trigger) > 0 {
			t.Fatal("fast operation or streaming request triggered")
		}
		timedOperation("session.create", func(http.ResponseWriter, *http.Request) {
			synctest.Sleep(time.Second)
			select {
			case got := <-f.trigger:
				if got != "session.create" {
					t.Fatal(got)
				}
			default:
				t.Fatal("trigger did not fire while operation was blocked")
			}
		})(rec, req)
		close(f.done)
		timedOperation("session.create", serve)(rec, req)
		synctest.Sleep(time.Second)
		if len(f.trigger) > 0 {
			t.Fatal("trigger after capture")
		}
	})
}

func TestFlightCapture(t *testing.T) {
	dir := flightEnv(t)
	t.Setenv("UTERM_GO_FLIGHT_SLOW", "1ms")
	f, err := startFlight(slog.Default())
	if err != nil {
		t.Fatal(err)
	}
	defer f.stop()
	if other, err := startFlight(slog.Default()); err == nil {
		other.stop()
		t.Fatal("second process recorder started")
	}
	req := httptest.NewRequestWithContext(context.WithValue(t.Context(), flightKey{}, f), "GET", "/", nil)
	timedOperation("recording.entries", func(http.ResponseWriter, *http.Request) {
		select {
		case <-f.done:
		case <-time.After(10 * time.Second):
			t.Fatal("no snapshot during stall")
		}
	})(httptest.NewRecorder(), req)
	f.signal("second")
	f.signal("third")
	entries, err := os.ReadDir(dir)
	if err != nil || len(entries) != 1 {
		t.Fatalf("snapshots: %v %v", entries, err)
	}
	file, err := entries[0].Info()
	if err != nil {
		t.Fatal(err)
	}
	if file.Size() == 0 || filepath.Ext(file.Name()) != ".trace" {
		t.Fatal("empty or misnamed snapshot")
	}
	if file.Mode().Perm()&0077 != 0 && os.PathSeparator == '/' {
		t.Fatal("trace permissions too broad")
	}
}

func TestFlightPressure(t *testing.T) {
	dir := flightEnv(t)
	t.Setenv("UTERM_GO_FLIGHT_GOROUTINES", "1")
	f, err := startFlight(slog.Default())
	if err != nil {
		t.Fatal(err)
	}
	defer f.stop()
	select {
	case <-f.done:
	case <-time.After(10 * time.Second):
		t.Fatal("missing pressure snapshot")
	}
	if entries, err := os.ReadDir(dir); err != nil || len(entries) != 1 {
		t.Fatalf("pressure snapshot: %v %v", entries, err)
	}
}

func TestFlightStopWithoutIncident(t *testing.T) {
	dir := flightEnv(t)
	ts := newTestServer(t, nil)
	failure := errors.New("listener finished")
	err := serveWith(t, ts, func() (net.Conn, error) { return nil, failure })
	if !errors.Is(err, failure) {
		t.Fatalf("Serve: %v", err)
	}
	if entries, err := os.ReadDir(dir); err != nil || len(entries) != 0 {
		t.Fatalf("unexpected capture: %v %v", entries, err)
	}
}

func TestFlightStorageFailures(t *testing.T) {
	dir := flightEnv(t)
	recorder := trace.NewFlightRecorder(trace.FlightRecorderConfig{})
	saveFlight(recorder, filepath.Join(dir, "missing"), "create", slog.Default())
	// WriteTo fails when the recorder has not started. Remove partial files.
	saveFlight(recorder, dir, "write", slog.Default())
	if entries, err := os.ReadDir(dir); err != nil || len(entries) != 0 {
		t.Fatalf("partial files: %v %v", entries, err)
	}
	t.Setenv("UTERM_GO_FLIGHT_SLOW", "invalid")
	if err := serveWith(t, newTestServer(t, nil), func() (net.Conn, error) { return nil, net.ErrClosed }); err == nil {
		t.Fatal("invalid flight configuration ignored")
	}
}

func TestFlightServeContext(t *testing.T) {
	flightEnv(t)
	ts := newTestServer(t, nil)
	// Serve starts the recorder and installs its request context before Accept.
	err := serveWith(t, ts, func() (net.Conn, error) {
		rec := httptest.NewRecorder()
		ts.srv.httpSrv.Server.Handler.ServeHTTP(rec, httptest.NewRequest("GET", "/healthz", nil))
		if rec.Code != http.StatusOK {
			return nil, errors.New("health request failed")
		}
		return nil, net.ErrClosed
	})
	if !errors.Is(err, net.ErrClosed) {
		t.Fatalf("unexpected serve result %v", err)
	}
}
