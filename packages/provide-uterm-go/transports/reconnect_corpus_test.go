//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// scriptedTransport connects and sends as a corpus says, and keeps a log as the corpus does.
type scriptedTransport struct {
	stubTransport
	connect, send, name string
	closeFails          bool
	log                 *[][]any
}

func (s *scriptedTransport) Connect(context.Context, string, int, ConnectOptions) error {
	*s.log = append(*s.log, []any{"connect", s.connect})
	if s.connect != "ok" {
		return ErrConnectionClosed
	}
	return nil
}

func (s *scriptedTransport) Send(context.Context, []byte) error {
	*s.log = append(*s.log, []any{"send", s.name, s.send})
	switch s.send {
	case "ok":
		return nil
	case "value":
		return errors.New("the caller's own bug")
	}
	return ErrConnectionClosed
}

func (s *scriptedTransport) Disconnect(context.Context) error {
	if s.closeFails {
		*s.log = append(*s.log, []any{"close", s.name, "raised"})
		return errors.New("no close")
	}
	*s.log = append(*s.log, []any{"close", s.name})
	return nil
}

// TestReconnectCorpus replays reconnect_golden: when a session is made again, after how
// long, and what is said when it cannot be. Which of the reference's exceptions count as a
// lost connection has no counterpart; [TestDefaultIsRetryable] has the errors of Go.
func TestReconnectCorpus(t *testing.T) {
	type schedule struct {
		Name       string
		MaxRetries int     `json:"max_retries"`
		Base       float64 `json:"base_backoff_s"`
		Max        float64 `json:"max_backoff_s"`
		Delays     []float64
	}
	policy := func(s schedule) ReconnectPolicy {
		return ReconnectPolicy{MaxRetries: s.MaxRetries, BaseBackoff: secondsToDuration(s.Base), MaxBackoff: secondsToDuration(s.Max)}
	}
	var corpus struct {
		Defaults  schedule
		Schedules []schedule
		Sequences []struct {
			Name    string
			Log     [][]any
			Message *string
		}
	}
	sharedcorpus.Read(t, "reconnect", &corpus)
	if len(corpus.Schedules) == 0 || len(corpus.Sequences) == 0 {
		t.Fatal("no rows")
	}
	if DefaultReconnectPolicy() != policy(corpus.Defaults) {
		t.Errorf("the usual policy is %+v", DefaultReconnectPolicy())
	}
	for _, row := range corpus.Schedules {
		for attempt, want := range row.Delays {
			if got := policy(row).policyDelay(attempt); got != secondsToDuration(want) {
				t.Errorf("%s, attempt %d: %s, want %g s", row.Name, attempt, got, want)
			}
		}
	}

	// The policies of the sequences stand in the generator only.
	policies := map[string]schedule{
		"a session that never stays up":                 {MaxRetries: 2, Base: 0.5, Max: 30},
		"a server that is hard down":                    {MaxRetries: 2, Base: 0.5, Max: 30},
		"a server down for the first attempt only":      {MaxRetries: 2, Base: 0.5, Max: 30},
		"a drop, then a server that will not come back": {MaxRetries: 1, Base: 0.5, Max: 30},
		"no retries allowed at all":                     {MaxRetries: 0, Base: 0.5, Max: 30},
		"no backoff configured":                         {MaxRetries: 5, Base: 0, Max: 30},
		"a ceiling below the base":                      {MaxRetries: 3, Base: 4, Max: 1},
	}
	for _, row := range corpus.Sequences {
		chosen, special := policies[row.Name]
		if !special {
			chosen = corpus.Defaults
		}
		var connects []string
		sends := map[string]string{}
		closeFails, hooked := false, !strings.Contains(row.Name, "nobody watching")
		for _, step := range row.Log {
			switch step[0] {
			case "connect":
				connects = append(connects, step[1].(string))
			case "send":
				sends[step[1].(string)] = step[2].(string)
			case "close":
				closeFails = closeFails || len(step) == 3
			}
		}
		log := [][]any{}
		made, names := 0, map[ConnectionTransport]string{}
		factory := func() ConnectionTransport {
			name := fmt.Sprintf("session-%d", made)
			next := &scriptedTransport{connect: "refused", name: name, send: sends[name], closeFails: closeFails, log: &log}
			if made < len(connects) {
				next.connect = connects[made]
			}
			made++
			names[next] = name
			return next
		}
		wanted := policy(chosen)
		options := ReconnectingOptions{Policy: &wanted, Sleep: func(_ context.Context, d time.Duration) error {
			log = append(log, []any{"sleep", d.Seconds()})
			return nil
		}}
		if hooked {
			options.OnReconnect = func(session ConnectionTransport) { log = append(log, []any{"hook", names[session]}) }
		}
		session := NewReconnectingTransport(factory, options)
		err := session.Connect(context.Background(), "bbs.example.org", 1, ConnectOptions{})
		if err == nil {
			err = session.Send(context.Background(), []byte("hello"))
		}
		sharedcorpus.Same(t, row.Name, log, row.Log)
		if (err == nil) != (row.Message == nil) || err != nil && !strings.HasPrefix(err.Error(), *row.Message) {
			t.Errorf("%s: %v", row.Name, err)
		}
	}
}
