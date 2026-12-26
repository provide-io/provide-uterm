//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/shell"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
)

const (
	shellCols = 80
	shellRows = 25
	// shellTranscript is how many of its last lines a session shows.
	shellTranscript = 10
	// longestNickname is in characters.
	longestNickname = 24
	shellPromptID   = "shell_prompt"
)

// shellConfigKeys is the accepted connector_config key set for shell sessions. Nothing
// is run for one, so there is no command to name.
var shellConfigKeys = keySet("input_mode")

// ShellConnector is the "shell" connector: a demonstration of a session, held in memory
// and without any process. It answers a few commands of its own and repeats all else.
// Port of connectors/shell.ShellSessionConnector.
type ShellConnector struct {
	sessionID   string
	displayName string

	step        sync.Mutex // held while the screen is changed and said; before mu
	mu          sync.Mutex
	say         func(frames []map[string]any)
	connected   bool
	inputMode   string
	paused      bool
	turns       int
	nickname    string
	lastCommand string
	banner      string
	transcript  []string
}

var _ Speaker = (*ShellConnector)(nil)

// newShell is the Factory of the demonstration.
func newShell(sessionID, displayName string, config map[string]any) (Connector, error) {
	if err := validateKeys(config, "shell", shellConfigKeys); err != nil {
		return nil, err
	}
	c := &ShellConnector{sessionID: sessionID, displayName: displayName, inputMode: "open"}
	if mode, given := config["input_mode"]; given {
		c.inputMode = fmt.Sprint(mode)
	}
	c.reset()
	return c, nil
}

func (c *ShellConnector) reset() {
	c.paused, c.turns, c.nickname, c.lastCommand = false, 0, "user", ""
	c.banner, c.transcript = "Ready. Type /help for commands.", nil
	c.write("system", "Session online.")
	c.write("session", "Use /help, /mode open, /mode hijack, /clear, /status, /reset.")
}

// write adds a line to the transcript.
func (c *ShellConnector) write(speaker, text string) {
	c.transcript = append(c.transcript, fmt.Sprintf("%7s: %s", speaker, text))
	c.transcript = c.transcript[max(0, len(c.transcript)-shellTranscript):]
}

func (c *ShellConnector) modeLabel() string {
	if c.inputMode == "open" {
		return "Shared input"
	}
	return "Exclusive hijack"
}

func (c *ShellConnector) screen() string {
	control := "Live"
	if c.paused {
		control = "Paused for hijack"
	}
	lines := []string{
		fmt.Sprintf("\x1b[1;36m[%s (%s)]\x1b[0m", c.displayName, c.sessionID),
		strings.Repeat("-", 60),
		"\x1b[32mMode:\x1b[0m " + c.modeLabel(),
		"\x1b[32mControl:\x1b[0m " + control,
		"\x1b[32mHelp:\x1b[0m /help /mode open|hijack /clear /nick /say /status /shell /reset",
		"\x1b[33m" + c.banner + "\x1b[0m",
		"",
		"\x1b[1mTranscript\x1b[0m",
	}
	lines = append(append(lines, c.transcript...), "", c.nickname+"> ")
	return strings.Join(lines, "\n")
}

// Snapshot implements [Connector].
func (c *ShellConnector) Snapshot() session.Snapshot {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.snapshot()
}

func (c *ShellConnector) snapshot() session.Snapshot {
	text := c.screen()
	lines := screen.PySplitLines(text)
	sum := sha256.Sum256([]byte(text))
	return session.Snapshot{
		Screen: text, ScreenHash: hex.EncodeToString(sum[:])[:16],
		Cursor: session.Cursor{
			X: min(utf8.RuneCountInString(lines[len(lines)-1]), shellCols-1),
			Y: min(len(lines)-1, shellRows-1),
		},
		Cols: shellCols, Rows: shellRows, CursorAtEnd: true,
		CapturedAt:     float64(time.Now().UnixNano()) / 1e9,
		PromptDetected: &session.PromptDetection{PromptID: shellPromptID},
	}
}

// frame is the snapshot as the hub is sent it.
func (c *ShellConnector) frame() map[string]any {
	shown := c.snapshot()
	return map[string]any{
		"type": "snapshot", "screen": shown.Screen, "screen_hash": shown.ScreenHash,
		"cursor": map[string]any{"x": shown.Cursor.X, "y": shown.Cursor.Y},
		"cols":   shown.Cols, "rows": shown.Rows,
		"cursor_at_end": shown.CursorAtEnd, "has_trailing_space": shown.HasTrailingSpace,
		"prompt_detected": map[string]any{"prompt_id": shown.PromptDetected.PromptID},
		"ts":              shown.CapturedAt,
	}
}

// Frame implements [Speaker].
func (c *ShellConnector) Frame() map[string]any {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.frame()
}

// InStep implements [Speaker].
func (c *ShellConnector) InStep(do func()) {
	c.step.Lock()
	defer c.step.Unlock()
	do()
}

// Listen implements [Speaker].
func (c *ShellConnector) Listen(say func(frames []map[string]any)) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.say = say
}

// show has the screen sent, after the input mode if that was set.
func (c *ShellConnector) show(modeWasSet bool) {
	if c.say == nil {
		return
	}
	var frames []map[string]any
	if modeWasSet {
		frames = append(frames, shell.WorkerHello(c.inputMode))
	}
	c.say(append(frames, c.frame()))
}

// Start implements [Connector].
func (c *ShellConnector) Start(context.Context) error { return c.connect(true) }

// Stop implements [Connector].
func (c *ShellConnector) Stop(context.Context) error { return c.connect(false) }

func (c *ShellConnector) connect(connected bool) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.connected = connected
	return nil
}

// IsConnected implements [Connector].
func (c *ShellConnector) IsConnected() bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.connected
}

// Session implements [Connector]: there is no terminal behind it.
func (*ShellConnector) Session() *termsession.TransportSession { return nil }

// HandleInput implements [Connector].
func (c *ShellConnector) HandleInput(_ context.Context, data string) error {
	c.step.Lock()
	defer c.step.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	text := screen.PyStrip(strings.NewReplacer("\r", "\n", "\t", " ").Replace(data))
	if text == "" {
		c.banner = "Empty input ignored."
		c.show(false)
		return nil
	}
	c.turns++
	if !strings.HasPrefix(text, "/") {
		c.banner = "Input accepted."
		c.write("user", c.nickname+": "+text)
		c.write("session", `session: received "`+text+`"`)
		c.show(false)
		return nil
	}
	command, rest, _ := strings.Cut(text, " ")
	c.lastCommand = command
	c.show(c.do(command, screen.PyStrip(rest)))
	return nil
}

// do carries out a command, and says whether it set the input mode.
func (c *ShellConnector) do(command, arg string) bool {
	switch command {
	case "/help":
		c.banner = "Command help printed below."
		c.write("system", "Commands: /help /clear /mode open|hijack /status /nick <name> /say <text> /shell /reset")
	case "/clear":
		c.clear()
	case "/status":
		c.banner = "Session status printed below."
		c.write("system", fmt.Sprintf("mode=%s paused=%s turns=%d", c.inputMode, truth(c.paused), c.turns))
	case "/shell":
		c.banner = "Shell response appended."
		c.write("session", "This hosted server is the reference implementation.")
	case "/reset":
		c.reset()
		c.banner = "Session reset."
		return true
	case "/mode":
		if c.setMode(strings.ToLower(arg)) {
			return true
		}
		c.usage("/mode open|hijack")
	case "/nick":
		if arg == "" {
			c.usage("/nick <name>")
			break
		}
		c.nickname = screen.FirstChars(arg, longestNickname)
		c.banner = "Nickname set to " + c.nickname + "."
		c.write("system", "nickname: "+c.nickname)
	case "/say":
		if arg == "" {
			c.usage("/say <text>")
			break
		}
		c.banner = "Message appended."
		c.write("user", c.nickname+": "+arg)
	default:
		c.banner = "Unknown command: " + command
		c.write("system", "unknown command: "+command)
	}
	return false
}

// truth is a bool as the reference writes it.
func truth(is bool) string {
	if is {
		return "True"
	}
	return "False"
}

func (c *ShellConnector) usage(how string) {
	c.banner = "Usage: " + how
	c.write("system", "usage: "+how)
}

func (c *ShellConnector) clear() { c.transcript, c.banner = nil, "Transcript cleared." }

// Clear implements [Connector].
func (c *ShellConnector) Clear() error {
	c.step.Lock()
	defer c.step.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	c.clear()
	c.show(false)
	return nil
}

// HandleControl implements [Connector].
func (c *ShellConnector) HandleControl(action string) error {
	c.step.Lock()
	defer c.step.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	switch action {
	case "pause":
		c.paused = true
		c.banner = "Exclusive control active. Input is still accepted."
		c.write("system", "control: hijack acquired")
	case "resume":
		c.paused = false
		c.banner = "Exclusive control released."
		c.write("system", "control: released")
	case "step":
		c.turns++
		c.banner = "Single-step acknowledged."
		c.write("system", fmt.Sprintf("control: single step #%d", c.turns))
	default:
		c.banner = "Ignored unknown control action: " + action
		c.write("system", "control: ignored "+action)
	}
	c.show(false)
	return nil
}

// SetMode implements [Connector].
func (c *ShellConnector) SetMode(mode string) error {
	c.step.Lock()
	defer c.step.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	if !c.setMode(mode) {
		return fmt.Errorf("invalid mode: %s", mode)
	}
	c.show(true)
	return nil
}

// setMode reports whether there is such a mode.
func (c *ShellConnector) setMode(mode string) bool {
	if mode != "open" && mode != "hijack" {
		return false
	}
	c.inputMode = mode
	c.paused = c.paused && mode != "open"
	c.banner = "Input mode set to " + c.modeLabel() + "."
	c.write("system", "mode: "+c.modeLabel())
	return true
}

// Analysis implements [Connector].
func (c *ShellConnector) Analysis() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	last := c.lastCommand
	if last == "" {
		last = "(none)"
	}
	return strings.Join([]string{
		"[interactive shell analysis — worker: " + c.sessionID + "]",
		"input_mode: " + c.inputMode,
		"paused: " + truth(c.paused),
		fmt.Sprintf("turn_counter: %d", c.turns),
		fmt.Sprintf("transcript_entries: %d", len(c.transcript)),
		"last_command: " + last,
		"prompt_visible: True",
	}, "\n")
}
