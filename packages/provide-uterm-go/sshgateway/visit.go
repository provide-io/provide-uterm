//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/colors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

const (
	maxReconnects = 12
	// maxTypedChars is how much is typed into a session in one message; the server
	// takes 10,000.
	maxTypedChars = 4096
	maxDigits     = 6

	ctrlC, ctrlD, backspace, escape, del = 0x03, 0x04, 0x08, 0x1b, 0x7f

	cannotAsk  = "The server cannot be asked at the moment. Please try again later."
	noSSHLogin = "This server has no SSH login."
	notLetIn   = "The server does not let you in with this key."
	noSessions = "There is no session that you may open."
	lost       = "The connection to the server is lost. Trying again; Ctrl-C leaves."
	notOpened  = "The session cannot be opened."
)

// errLeft says that the visitor has gone. Nothing went wrong.
var errLeft = errors.New("the visitor has gone")

// patience is how long a visit waits for what.
type patience struct {
	// choice is how long somebody may look at the list of sessions.
	choice time.Duration
	// reconnect is the time between two attempts, and a connection that lasted steady
	// was one: the attempts are counted anew.
	reconnect, steady time.Duration
}

var usualPatience = patience{choice: 5 * time.Minute, reconnect: 3 * time.Second, steady: time.Minute}

// terminal is the terminal of a visitor.
type terminal struct {
	// typed is what they type, closed when they have gone.
	typed <-chan []byte
	// write waits for a terminal that does not keep up, and fails when they have gone.
	write     func([]byte) error
	rows      func() int
	colorMode colors.ColorMode
}

func (t *terminal) say(text string) error { return t.write([]byte(text + "\r\n")) }

// visit is what somebody sees whom the gateway has let in.
type visit struct {
	terminal *terminal
	server   *Server
	visitor  Visitor
	patience patience
}

// run takes the visitor to the session wanted, or to one they choose; it is the exit
// status of their shell.
func (v *visit) run(ctx context.Context, wanted string) int {
	status, err := v.enter(ctx, wanted)
	why := ""
	switch {
	case err == nil:
		return status
	case errors.Is(err, errLeft):
		return 0
	case errors.Is(err, ErrNotLetIn):
		why = notLetIn
	case errors.Is(err, errNotOpened):
		why = notOpened
	case errors.Is(err, ErrNoSSHLogin):
		why = noSSHLogin
	default:
		why = cannotAsk
	}
	_ = v.terminal.say(why)
	return 1
}

func (v *visit) enter(ctx context.Context, wanted string) (int, error) {
	person, err := v.server.Person(ctx, v.visitor)
	if err != nil {
		return 0, err
	}
	greeting := fmt.Sprintf("Signed in as %s (%s)",
		sshkeytext.WithoutControls(person.Subject), sshkeytext.WithoutControls(person.Role))
	if err := v.terminal.say(greeting); err != nil {
		return 0, errLeft
	}
	if len(person.Sessions) == 0 {
		return 1, v.terminal.say(noSessions)
	}
	keys := &keyboard{typed: v.terminal.typed}
	session, err := v.choose(ctx, keys, person.Sessions, wanted)
	if err != nil {
		return 0, err
	}
	return v.stay(ctx, keys, session)
}

// --- choosing ---

// choose is the id of the session to open. A name that is no session gets the same as
// one of a session they may not open.
func (v *visit) choose(ctx context.Context, keys *keyboard, sessions []Session, wanted string) (string, error) {
	list := "The sessions you may open:\r\n"
	for number, session := range sessions {
		if session.ID == wanted {
			return wanted, nil
		}
		name, id := sshkeytext.WithoutControls(session.Name), sshkeytext.WithoutControls(session.ID)
		if id != name {
			name += "  (" + id + ")"
		}
		list += fmt.Sprintf("%4d  %s\r\n", number+1, name)
	}
	if err := v.terminal.write([]byte(list)); err != nil {
		return "", errLeft
	}
	timed, cancel := context.WithTimeout(ctx, v.patience.choice)
	defer cancel()
	for {
		_ = v.terminal.write([]byte("Number, or q to leave: "))
		answer, err := v.line(timed, keys)
		if err != nil {
			if timed.Err() != nil {
				_ = v.terminal.say("")
			}
			return "", err
		}
		if answer == "q" {
			return "", errLeft
		}
		if number, _ := strconv.Atoi(answer); 1 <= number && number <= len(sessions) {
			return sessions[number-1].ID, nil
		}
	}
}

// line is a number or q, as far as Enter. What was typed after it stays in keys.
func (v *visit) line(ctx context.Context, keys *keyboard) (line string, err error) {
	for {
		key, err := keys.key(ctx)
		if err != nil {
			return "", err
		}
		echo := ""
		switch {
		case key == '\r' || key == '\n':
			if key == '\r' {
				keys.rest = bytes.TrimPrefix(keys.rest, []byte("\n"))
			}
			_ = v.terminal.write([]byte("\r\n"))
			return line, nil
		case key == ctrlC || key == ctrlD:
			_ = v.terminal.write([]byte("\r\n"))
			return "", errLeft
		case key == backspace || key == del:
			if line != "" {
				line, echo = line[:len(line)-1], "\b \b"
			}
		case key == 'q' && line == "", '0' <= key && key <= '9' && line != "q" && len(line) < maxDigits:
			echo = string(rune(key))
			line += echo
		}
		_ = v.terminal.write([]byte(echo))
	}
}

// --- the session ---

// closing is how the server ended a connection; its code is -1 if it did not say.
type closing struct {
	code   websocket.StatusCode
	reason string
}

// stay keeps the visitor in the session, across lost connections, until it or they end.
func (v *visit) stay(ctx context.Context, keys *keyboard, session string) (int, error) {
	view, attempts := &view{terminal: v.terminal}, 0
	for {
		began := time.Now()
		end, err := v.connect(ctx, keys, view, session)
		switch {
		case err != nil && !errors.Is(err, ErrNoAnswer):
			return 0, err
		case end.code == websocket.StatusNormalClosure:
			return 0, nil
		case end.code == withdrawal.ChangedCloseCode:
			reason := sshkeytext.WithoutControls(end.reason)
			return 1, v.terminal.say("\r\nThe server has ended this connection: " + reason)
		case end.code == websocket.StatusPolicyViolation:
			return 0, errNotOpened
		}
		attempts++
		if time.Since(began) >= v.patience.steady {
			attempts = 1
		}
		if attempts > maxReconnects {
			return 0, ErrNoAnswer
		}
		diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Info("gateway_reconnect", "code", int(end.code), "attempt", attempts)
		if err := v.terminal.say("\r\n" + lost); err != nil {
			return 0, errLeft
		}
		if err := keys.idle(ctx, v.patience.reconnect); err != nil {
			return 0, err
		}
	}
}

// connect opens the session once and passes everything both ways until the server closes
// it or the visitor leaves.
func (v *visit) connect(ctx context.Context, keys *keyboard, view *view, session string) (closing, error) {
	socket, err := v.server.openTerminal(ctx, v.visitor, session)
	if err != nil {
		return closing{code: -1}, err
	}
	defer func() { _ = socket.CloseNow() }()
	shown := make(chan closing, 1)
	go func() { shown <- show(ctx, socket, view) }()
	for {
		text, left, end := keys.text(ctx, shown)
		switch {
		case end != nil:
			return *end, nil
		case left:
			_ = socket.Close(websocket.StatusNormalClosure, "")
			return closing{code: -1}, errLeft
		}
		for piece := range pieces(text) {
			err = socket.Write(ctx, websocket.MessageText, []byte(controlchannel.EncodeTerminalData(piece)))
			if err != nil {
				// What the server said before it closed is still to be shown.
				return <-shown, nil
			}
		}
	}
}

// pieces is text in parts of at most maxTypedChars characters.
func pieces(text string) func(func(string) bool) {
	return func(yield func(string) bool) {
		for text != "" {
			count, end := 0, len(text)
			for at := range text {
				if count == maxTypedChars {
					end = at
					break
				}
				count++
			}
			if !yield(text[:end]) {
				return
			}
			text = text[end:]
		}
	}
}

// show writes what the server sends to the terminal until the connection ends. A stream
// that cannot be read is an end as well: it is begun anew.
func show(ctx context.Context, socket *websocket.Conn, view *view) closing {
	decoder := controlchannel.NewDecoder(controlchannel.DecoderOptions{})
	for {
		_, message, err := wsalive.Read(ctx, socket)
		if err != nil {
			var closed websocket.CloseError
			if errors.As(err, &closed) {
				return closing{code: closed.Code, reason: closed.Reason}
			}
			return closing{code: -1}
		}
		events, err := decoder.Feed(string(message))
		if err != nil {
			return closing{code: -1}
		}
		for _, event := range events {
			if view.terminal.write(view.paint(event)) != nil {
				return closing{code: -1}
			}
		}
	}
}

// keyboard is what the visitor types.
type keyboard struct {
	typed   <-chan []byte
	rest    []byte // typed, but not taken yet
	decoder screen.UTF8Decoder
}

// key is the next key of a line. A key that is an escape sequence, as an arrow is, says
// nothing here and has digits in it.
func (k *keyboard) key(ctx context.Context) (byte, error) {
	for len(k.rest) == 0 {
		select {
		case <-ctx.Done():
			return 0, errLeft
		case typed, ok := <-k.typed:
			if !ok {
				return 0, errLeft
			}
			if !bytes.Contains(typed, []byte{escape}) {
				k.rest = typed
			}
		}
	}
	key := k.rest[0]
	k.rest = k.rest[1:]
	return key, nil
}

// text is the next of what is typed, or that the visitor left, or how the connection
// ended meanwhile. A character that arrives in pieces is waited for.
func (k *keyboard) text(ctx context.Context, shown <-chan closing) (text string, left bool, end *closing) {
	for {
		typed := k.rest
		k.rest = nil
		if len(typed) == 0 {
			var ok bool
			select {
			case <-ctx.Done():
				return "", true, nil
			case end := <-shown:
				return "", false, &end
			case typed, ok = <-k.typed:
				if !ok {
					return "", true, nil
				}
			}
		}
		if text = k.decoder.Decode(typed); text != "" {
			return text, false, nil
		}
	}
}

// idle waits with no session to type into: what is typed goes nowhere, but Ctrl-C leaves.
func (k *keyboard) idle(ctx context.Context, wait time.Duration) error {
	k.rest, k.decoder = nil, screen.UTF8Decoder{}
	over := time.NewTimer(wait)
	defer over.Stop()
	for {
		select {
		case <-ctx.Done():
			return errLeft
		case <-over.C:
			return nil
		case typed, ok := <-k.typed:
			if !ok || bytes.Contains(typed, []byte{ctrlC}) {
				return errLeft
			}
		}
	}
}

// view makes terminal output of what the server sends, as the web page does.
type view struct {
	terminal *terminal
	painted  bool
}

// preamble is reset, clear and home: the state a snapshot is painted from.
const preamble = "\x1b[!p\x1b[2J\x1b[H"

func (v *view) paint(event controlchannel.Chunk) []byte {
	text := ""
	switch event := event.(type) {
	case controlchannel.DataChunk:
		text = event.Data
	case controlchannel.ControlChunk:
		switch event.Control["type"] {
		case "term":
			text, _ = event.Control["data"].(string)
		case "snapshot":
			text = v.snapshot(event.Control)
		default:
			text = notice(event.Control)
		}
	}
	return []byte(colors.ApplyColorMode(text, v.terminal.colorMode))
}

func (v *view) snapshot(frame map[string]any) string {
	shown, _ := frame["screen"].(string)
	text := preamble + strings.ReplaceAll(shown, "\n", "\r\n") + cursorTo(shown, frame["cursor"])
	if !v.painted {
		// What was written so far moves up out of sight instead of being erased.
		v.painted = true
		text = strings.Repeat("\r\n", v.terminal.rows()) + text
	}
	return text
}

// cursorTo puts the cursor where a snapshot of plain text says it is. A screen with
// escape sequences does that itself.
func cursorTo(shown string, cursor any) string {
	at, _ := cursor.(map[string]any)
	x, hasX := place(at["x"])
	y, hasY := place(at["y"])
	if strings.Contains(shown, "\x1b") || !hasX || !hasY {
		return ""
	}
	return fmt.Sprintf("\x1b[%d;%dH", y+1, x+1)
}

// place is a column or a row, counted from 0.
func place(value any) (uint64, bool) {
	number, _ := value.(json.Number)
	at, err := strconv.ParseUint(number.String(), 10, 32)
	return at, err == nil
}

// notice is what somebody has to know although it is no terminal output.
func notice(frame map[string]any) string {
	text := ""
	switch frame["type"] {
	case "approval_pending":
		text = "What you typed waits for an approval."
	case "worker_disconnected":
		text = "The session is offline."
	case "error":
		message, _ := frame["message"].(string)
		text = "Error: " + sshkeytext.WithoutControls(message)
	default:
		return ""
	}
	return "\r\n[uterm] " + text + "\r\n"
}
