//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"runtime"
	"runtime/pprof"
	"runtime/trace"
	"strconv"
	"time"
)

// The recorder belongs to one Serve call. Let the runtime reject a second
// recorder in the same process rather than silently stealing its trace.
type flightKey struct{}

type flightWatch struct {
	slow    time.Duration
	trigger chan string
	done    chan struct{}
}

func startFlight(log *slog.Logger) (*flightWatch, error) {
	dir := os.Getenv("UTERM_GO_FLIGHT_DIR")
	if dir == "" {
		return nil, nil
	}
	info, err := os.Stat(dir)
	if err != nil {
		return nil, fmt.Errorf("UTERM_GO_FLIGHT_DIR: %w", err)
	}
	if !info.IsDir() {
		return nil, errors.New("UTERM_GO_FLIGHT_DIR must be a directory")
	}
	slow := 5 * time.Second
	if raw := os.Getenv("UTERM_GO_FLIGHT_SLOW"); raw != "" {
		slow, err = time.ParseDuration(raw)
		if err != nil || slow <= 0 {
			return nil, errors.New("UTERM_GO_FLIGHT_SLOW must be a positive duration")
		}
	}
	limit := 0
	if raw := os.Getenv("UTERM_GO_FLIGHT_GOROUTINES"); raw != "" {
		limit, err = strconv.Atoi(raw)
		if err != nil || limit <= 0 {
			return nil, errors.New("UTERM_GO_FLIGHT_GOROUTINES must be a positive count")
		}
	}
	recorder := trace.NewFlightRecorder(trace.FlightRecorderConfig{MinAge: 15 * time.Second, MaxBytes: 16 << 20})
	if err := recorder.Start(); err != nil {
		return nil, fmt.Errorf("start Go flight recorder: %w", err)
	}
	watch := &flightWatch{slow: slow, trigger: make(chan string, 1), done: make(chan struct{})}
	go watch.run(recorder, dir, limit, log)
	return watch, nil
}

// One snapshot per start bounds disk usage even during prolonged overload.
// An empty reason shuts down without a dump. Never block an HTTP handler.
func (f *flightWatch) signal(reason string) {
	select {
	case f.trigger <- reason:
	default:
	}
}

func (f *flightWatch) stop() {
	f.signal("")
	<-f.done
}

func (f *flightWatch) run(recorder *trace.FlightRecorder, dir string, limit int, log *slog.Logger) {
	defer close(f.done)
	defer recorder.Stop()
	var ticks <-chan time.Time
	if limit > 0 {
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		ticks = ticker.C
	}
	for {
		select {
		case reason := <-f.trigger:
			if reason != "" {
				saveFlight(recorder, dir, reason, log)
			}
			return
		case <-ticks:
			if runtime.NumGoroutine() >= limit {
				saveFlight(recorder, dir, "goroutine-pressure", log)
				return
			}
		}
	}
}

func saveFlight(recorder *trace.FlightRecorder, dir, reason string, log *slog.Logger) {
	file, err := os.CreateTemp(dir, "uterm-*.trace")
	if err != nil {
		log.Error("uterm_flight_create_failed", "error", err)
		return
	}
	_, writeErr := recorder.WriteTo(file)
	if err := errors.Join(writeErr, file.Close()); err != nil {
		_ = os.Remove(file.Name())
		log.Error("uterm_flight_write_failed", "error", err)
		return
	}
	log.Info("uterm_flight_saved", "reason", reason, "file", file.Name())
}

// Only static operation names may reach labels and traces. Never include
// request paths, session IDs, terminal input or authentication material.
func observe(name string, next http.HandlerFunc) http.HandlerFunc {
	labels := pprof.Labels("uterm.operation", name)
	return func(w http.ResponseWriter, r *http.Request) {
		pprof.Do(r.Context(), labels, func(ctx context.Context) {
			trace.WithRegion(ctx, name, func() { next(w, r.WithContext(ctx)) })
		})
	}
}

// Wrap only finite operations. Streams, watches and long polls can legitimately
// remain open for the entire life of the server.
func timedOperation(name string, next http.HandlerFunc) http.HandlerFunc {
	return observe(name, func(w http.ResponseWriter, r *http.Request) {
		if f, ok := r.Context().Value(flightKey{}).(*flightWatch); ok {
			select {
			case <-f.done:
			default:
				timer := time.AfterFunc(f.slow, func() { f.signal(name) })
				defer timer.Stop()
			}
		}
		next(w, r)
	})
}
