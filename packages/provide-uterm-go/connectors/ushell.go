//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"encoding/json"
	"net/http"
	"sync"

	uptty "github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/shell"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
)

// UshellWebKey is the entry of a ushell's connector_config that is no setting but what
// the server hands in: the http.RoundTripper that makes the requests of its commands.
// Without one they go wherever they are told.
const UshellWebKey = "send"

// UshellConnector is the "ushell" connector: a small command shell that needs no
// process. Port of shell.terminal.UshellConnector as the runtime drives it.
type UshellConnector struct {
	sessionID string
	shell     *shell.UshellConnector
	// ready says that the shell has something to be polled.
	ready chan struct{}

	mu   sync.Mutex
	stop context.CancelFunc
	keys *uptty.Keyboard

	// saying is held while frames are taken from the shell and said, which keeps them in
	// their order.
	saying sync.Mutex
	say    func(frames []map[string]any)
	// linked says that the hub has been told the input mode, before which it is told
	// nothing else.
	linked bool
}

var _ Speaker = (*UshellConnector)(nil)

// newUshell is the Factory of the command shell. Like the reference, it takes any config
// and reads nothing in it that somebody could have set.
func newUshell(sessionID, displayName string, config map[string]any) (Connector, error) {
	c := &UshellConnector{sessionID: sessionID, ready: make(chan struct{}, 1)}
	web, _ := config[UshellWebKey].(http.RoundTripper)
	c.shell = shell.NewUshellConnector(sessionID, shell.ConnectorConfig{DisplayName: displayName, Web: web, Ready: c.wake})
	return c, nil
}

// wake has the shell polled.
func (c *UshellConnector) wake() {
	select {
	case c.ready <- struct{}{}:
	default: // it is about to be
	}
}

// Start implements [Connector].
func (c *UshellConnector) Start(context.Context) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.stop != nil {
		return nil
	}
	ctx, stop := context.WithCancel(context.Background())
	c.stop = stop
	c.keys = uptty.NewKeyboard(&commandLine{ctx: ctx, shell: c.shell}, c.sessionID, nil)
	c.shell.Start()
	go c.poll(ctx)
	return nil
}

// Stop implements [Connector]. It ends the command that runs, too.
func (c *UshellConnector) Stop(context.Context) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.stop != nil {
		c.stop()
		c.stop = nil
	}
	c.shell.Stop()
	return nil
}

// poll says what the shell has to show.
func (c *UshellConnector) poll(ctx context.Context) {
	for {
		select {
		case <-ctx.Done():
			return
		case <-c.ready:
		}
		c.saying.Lock()
		if c.linked {
			c.tell(c.shell.PollMessages())
		}
		c.saying.Unlock()
	}
}

// tell has the hub sent frames, if anybody listens. The caller holds c.saying.
func (c *UshellConnector) tell(frames []shell.Frame) {
	if c.say == nil || len(frames) == 0 {
		return
	}
	said := make([]map[string]any, len(frames))
	for i, frame := range frames {
		said[i] = frame
	}
	c.say(said)
}

// IsConnected implements [Connector].
func (c *UshellConnector) IsConnected() bool { return c.shell.IsConnected() }

// Session implements [Connector]: there is no terminal behind it.
func (*UshellConnector) Session() *termsession.TransportSession { return nil }

// Listen implements [Speaker].
func (c *UshellConnector) Listen(say func(frames []map[string]any)) {
	c.saying.Lock()
	defer c.saying.Unlock()
	c.say = say
}

// HandleInput implements [Connector]. A command may take as long as the web server that
// it asks, which nobody is to wait for: it runs behind.
func (c *UshellConnector) HandleInput(_ context.Context, data string) error {
	c.mu.Lock()
	keys, running := c.keys, c.stop != nil
	c.mu.Unlock()
	if !running {
		return nil
	}
	_, err := keys.Write([]byte(data))
	return err
}

// commandLine is what a Keyboard types into.
type commandLine struct {
	ctx     context.Context
	shell   *shell.UshellConnector
	decoder screen.UTF8Decoder
}

func (l *commandLine) Write(typed []byte) (int, error) {
	l.shell.Type(l.ctx, l.decoder.Decode(typed))
	return len(typed), l.ctx.Err()
}

// HandleControl implements [Connector]. The shell is always interactive: of a lease's
// actions it takes no note.
func (c *UshellConnector) HandleControl(action string) error {
	c.saying.Lock()
	defer c.saying.Unlock()
	c.tell(c.shell.HandleControl(action))
	return nil
}

// SetMode implements [Connector]. The shell is open whatever it is told, and says the
// mode that it is told.
func (c *UshellConnector) SetMode(mode string) error {
	c.saying.Lock()
	defer c.saying.Unlock()
	c.tell(append(c.shell.SetMode(mode), c.shell.GetSnapshot()))
	if c.say != nil {
		c.linked = true
		c.wake()
	}
	return nil
}

// Clear implements [Connector]. What was typed before it is answered before it, and what
// was typed after it after it.
func (c *UshellConnector) Clear() error {
	c.saying.Lock()
	defer c.saying.Unlock()
	var before []shell.Frame
	if c.linked {
		before = c.shell.PollMessages()
	}
	cleared := c.shell.Clear()
	if c.linked {
		c.tell(append(before, cleared...))
	}
	return nil
}

// Frame implements [Speaker].
func (c *UshellConnector) Frame() map[string]any { return c.shell.GetSnapshot() }

// InStep implements [Speaker].
func (c *UshellConnector) InStep(do func()) {
	c.saying.Lock()
	defer c.saying.Unlock()
	do()
}

// Snapshot implements [Connector].
func (c *UshellConnector) Snapshot() session.Snapshot {
	frame := c.shell.GetSnapshot()
	var shown session.Snapshot
	raw, _ := json.Marshal(frame) // of strings, numbers and bools, which always fit
	_ = json.Unmarshal(raw, &shown)
	shown.CapturedAt, _ = frame["ts"].(float64)
	return shown
}

// Analysis implements [Connector].
func (c *UshellConnector) Analysis() string { return c.shell.GetAnalysis() }
