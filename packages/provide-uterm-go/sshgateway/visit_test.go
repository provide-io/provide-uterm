//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"context"
	"errors"
	"io"
	"net/http"
	"reflect"
	"strings"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/colors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
)

var here = Visitor{Fingerprint: "SHA256:" + strings.Repeat("A", 43), Address: "192.0.2.7"}

// typist is a terminal of three rows at which somebody types.
type typist struct {
	typed []string
	// stays is whether they stay once they have typed everything; else they are gone.
	stays bool
	mode  colors.ColorMode
	// hurry is how long the visit waits; patient if it is zero.
	hurry patience
	// each is called before the text of that number is typed.
	each func(number int)
	// broken is a text that cannot be written.
	broken string
}

var brisk = patience{choice: 20 * time.Second, reconnect: 10 * time.Millisecond, steady: time.Minute}

// visits is one visit of the typist at the desk: the exit status and what was shown.
func (p typist) visits(t *testing.T, d *desk, keys *Keys, wanted string) (int, string) {
	t.Helper()
	typed := make(chan []byte)
	done := make(chan struct{})
	defer close(done)
	go func() {
		for number, text := range p.typed {
			if p.each != nil {
				p.each(number)
			}
			select {
			case typed <- []byte(text):
			case <-done:
				return
			}
		}
		if !p.stays {
			close(typed)
		}
	}()
	var mu sync.Mutex
	shown := ""
	if p.hurry == (patience{}) {
		p.hurry = brisk
	}
	if p.mode == "" {
		p.mode = colors.ModePassthrough
	}
	v := &visit{
		server: newServer(t, d.URL, keys), visitor: here, patience: p.hurry,
		terminal: &terminal{typed: typed, rows: func() int { return 3 }, colorMode: p.mode, write: func(data []byte) error {
			if p.broken != "" && strings.Contains(string(data), p.broken) {
				return errors.New("gone")
			}
			mu.Lock()
			defer mu.Unlock()
			shown += string(data)
			return nil
		}},
	}
	code := v.run(t.Context(), wanted)
	mu.Lock()
	defer mu.Unlock()
	return code, shown
}

func bye(says ...string) opened { return script{says: says, code: websocket.StatusNormalClosure}.open }

func TestWhoOpensNothingIsToldSo(t *testing.T) {
	keys := newKeys(t)
	for name, tc := range map[string]struct{ answer, said string }{
		"no answer":            {"503 {}", cannotAsk},
		"no such door":         {"404 {}", noSSHLogin},
		"not let in":           {"401 {}", notLetIn},
		"no sessions":          {`{"subject":"alice","role":"operator","sessions":[]}`, greeting + noSessions},
		"a name with controls": {`{"subject":"al\u001b[31mice\u202e","role":"op\u0007erator","sessions":[]}`, "Signed in as al[31mice (operator)\r\n" + noSessions},
	} {
		t.Run(name, func(t *testing.T) {
			d := newDesk(t, keys)
			d.person = tc.answer
			if code, shown := (typist{}).visits(t, d, keys, "build"); code != 1 || shown != tc.said+"\r\n" {
				t.Errorf("%d %q", code, shown)
			}
		})
	}
}

func TestTheUserNameOpensItsSessionAtOnce(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys).opens(bye())
	code, shown := typist{stays: true}.visits(t, d, keys, "logs")
	if code != 0 || shown != greeting || !reflect.DeepEqual(d.wereOpened(), []string{"logs"}) {
		t.Errorf("%d %q %v", code, shown, d.wereOpened())
	}
	for _, pass := range d.passes {
		if pass.Fingerprint != here.Fingerprint || pass.Address != here.Address {
			t.Errorf("a pass for somebody else: %+v", pass)
		}
	}
}

func TestAnyOtherUserNameShowsTheSessions(t *testing.T) {
	keys := newKeys(t)
	for _, wanted := range []string{"alice", "secret", "", "BUILD", "Build machine"} {
		d := newDesk(t, keys).opens(bye())
		code, shown := typist{typed: []string{"2\r"}, stays: true}.visits(t, d, keys, wanted)
		if code != 0 || shown != greeting+listed+asked+"2\r\n" || !reflect.DeepEqual(d.wereOpened(), []string{"logs"}) {
			t.Errorf("%q: %d %q", wanted, code, shown)
		}
	}
}

func TestANameActsOnNoTerminal(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys)
	d.person = `{"subject":"a","role":"viewer","sessions":[` +
		`{"session_id":"a","display_name":"evil\u001b[2J\r\n9  fake"},{"session_id":"\u202eb","display_name":"b"}]}`
	if _, shown := (typist{typed: []string{"q\r"}}).visits(t, d, keys, ""); !strings.Contains(shown,
		"\r\n   1  evil[2J9  fake  (a)\r\n   2  b\r\nNumber") {
		t.Errorf("%q", shown)
	}
}

func TestHowASessionIsChosen(t *testing.T) {
	keys := newKeys(t)
	for _, tc := range []struct {
		typed        []string
		echo, opened string
	}{
		{[]string{"1\r"}, "1\r\n", "build"},
		{[]string{"1\n"}, "1\r\n", "build"},
		{[]string{"1", "\r\n"}, "1\r\n", "build"},
		{[]string{"3\r", "2\r"}, "3\r\n" + asked + "2\r\n", "logs"},
		{[]string{"0\r2\r"}, "0\r\n" + asked + "2\r\n", "logs"},
		{[]string{"\r2\r"}, "\r\n" + asked + "2\r\n", "logs"},
		{[]string{"x-/:1y\r"}, "1\r\n", "build"},
		{[]string{"\x7f12\x7f\x08\x082\r"}, "12\b \b\b \b2\r\n", "logs"},
		// An arrow or a function key has digits in it.
		{[]string{"\x1b[3~", "\x1b[1;5C", "2\r"}, "2\r\n", "logs"},
		{[]string{"12345678\r", "1\r"}, "123456\r\n" + asked + "1\r\n", "build"},
		{[]string{"q\r"}, "q\r\n", ""},
		{[]string{"q1q\r"}, "q\r\n", ""},
		{[]string{"q\x7f1q\r"}, "q\b \b1\r\n", "build"},
		{[]string{"1\x03"}, "1\r\n", ""},
		{[]string{"\x04"}, "\r\n", ""},
		{[]string{"1"}, "1", ""},
		{nil, "", ""},
	} {
		d := newDesk(t, keys)
		if tc.opened != "" {
			d.opens(bye())
		}
		code, shown := typist{typed: tc.typed, stays: tc.opened != ""}.visits(t, d, keys, "")
		if code != 0 || shown != greeting+listed+asked+tc.echo || strings.Join(d.wereOpened(), " ") != tc.opened {
			t.Errorf("%q: %d %q %v", tc.typed, code, strings.TrimPrefix(shown, greeting+listed), d.wereOpened())
		}
	}
}

func TestWhoDoesNotChooseIsNotWaitedFor(t *testing.T) {
	keys := newKeys(t)
	code, shown := typist{typed: []string{"1"}, stays: true, hurry: patience{choice: 100 * time.Millisecond}}.visits(t, newDesk(t, keys), keys, "")
	if code != 0 || !strings.HasSuffix(shown, asked+"1\r\n") {
		t.Errorf("%d %q", code, shown)
	}
}

func TestWhatIsTypedAfterTheChoiceGoesToTheSession(t *testing.T) {
	keys := newKeys(t)
	for typed, rest := range map[string]string{"1\rls\r": "ls\r", "1\r\nls\n": "ls\n", "1\nls\n": "ls\n"} {
		heard := ""
		d := newDesk(t, keys).opens(script{until: rest, code: 1000, heard: func(text string) { heard += text }}.open)
		if code, _ := (typist{typed: []string{typed}, stays: true}).visits(t, d, keys, ""); code != 0 || heard != rest {
			t.Errorf("%q: %d %q", typed, code, heard)
		}
	}
}

func TestTextGoesBothWaysAsUTF8(t *testing.T) {
	keys, typed := newKeys(t), "é€😀"
	d := newDesk(t, keys).opens(script{
		says: []string{"grüße ", controlchannel.EncodeTerminalData("\x10\x02 😀")}, until: typed, code: 1000,
	}.open)
	code, shown := typist{typed: []string{typed[:1], typed[1:4], typed[4:7], typed[7:]}, stays: true}.visits(t, d, keys, "build")
	if code != 0 || shown != greeting+"grüße \x10\x02 😀" {
		t.Errorf("%d %q", code, shown)
	}
}

func TestAPasteIsSentInPiecesAndAControlCharacterIsNoFrame(t *testing.T) {
	keys := newKeys(t)
	text := "\x10\x02" + strings.Repeat("é", 5000) + "b"
	var sent []string
	d := newDesk(t, keys).opens(script{until: "éb", code: 1000, heard: func(text string) { sent = append(sent, text) }}.open)
	if code, _ := (typist{typed: []string{text}, stays: true}).visits(t, d, keys, "build"); code != 0 {
		t.Error(code)
	}
	letters := []rune(text)
	want := []string{controlchannel.EncodeTerminalData(string(letters[:4096])), string(letters[4096:])}
	if !reflect.DeepEqual(sent, want) {
		t.Errorf("%d messages", len(sent))
	}
	for range pieces("ab") {
		break // whoever takes one piece gets no other
	}
}

const screened = "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[H"

func TestWhatIsShownOfAFrame(t *testing.T) {
	keys := newKeys(t)
	for frame, shown := range map[string]string{
		`{"type":"term","data":"x"}`:                                       "x",
		`{"type":"term","data":5}`:                                         "",
		`{"type":"term"}`:                                                  "",
		`{"type":"hello","role":"operator"}`:                               "",
		`{"type":"redirect","path":"/ws/browser/other/term"}`:              "",
		`{"type":"approval_pending","command":"rm"}`:                       "\r\n[uterm] What you typed waits for an approval.\r\n",
		`{"type":"worker_disconnected"}`:                                   "\r\n[uterm] The session is offline.\r\n",
		`{"type":"error","message":"rate_\u001b[2Jlimited"}`:               "\r\n[uterm] Error: rate_[2Jlimited\r\n",
		`{"type":"error"}`:                                                 "\r\n[uterm] Error: \r\n",
		`{"type":"snapshot","screen":"a\nb"}`:                              screened + "a\r\nb",
		`{"type":"snapshot"}`:                                              screened,
		`{"type":"snapshot","screen":"a","cursor":{"x":4,"y":0}}`:          screened + "a\x1b[1;5H",
		`{"type":"snapshot","screen":"\u001b[1ma","cursor":{"x":4,"y":0}}`: screened + "\x1b[1ma",
		`{"type":"snapshot","screen":"a","cursor":null}`:                   screened + "a",
		`{"type":"snapshot","screen":"a","cursor":[1,2]}`:                  screened + "a",
		`{"type":"snapshot","screen":"a","cursor":{"x":1}}`:                screened + "a",
		`{"type":"snapshot","screen":"a","cursor":{"y":1}}`:                screened + "a",
		`{"type":"snapshot","screen":"a","cursor":{"x":-1,"y":0}}`:         screened + "a",
		`{"type":"snapshot","screen":"a","cursor":{"x":0,"y":-1}}`:         screened + "a",
		`{"type":"snapshot","screen":"a","cursor":{"x":true,"y":1}}`:       screened + "a",
		`{"type":"snapshot","screen":"a","cursor":{"x":"1","y":1}}`:        screened + "a",
	} {
		d := newDesk(t, keys).opens(bye(frameText(t, frame)))
		if code, text := (typist{stays: true}).visits(t, d, keys, "build"); code != 0 || text != greeting+shown {
			t.Errorf("%s: %d %q", frame, code, text)
		}
	}
}

func TestOnlyTheFirstScreenMovesUpWhatWasThere(t *testing.T) {
	keys := newKeys(t)
	frame := framed(t, map[string]any{"type": "snapshot", "screen": "a"})
	d := newDesk(t, keys).opens(script{says: []string{frame, frame}, code: 1012}.open, bye(frame))
	want := greeting + screened + "a" + preamble + "a" + "\r\n" + lost + "\r\n" + preamble + "a"
	if _, shown := (typist{stays: true}).visits(t, d, keys, "build"); shown != want {
		t.Errorf("%q", shown)
	}
}

func TestColoursThatTheTerminalHasNotAreChanged(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys).opens(bye("\x1b[38;2;255;0;0mx"))
	if _, shown := (typist{stays: true, mode: colors.Mode256}).visits(t, d, keys, "build"); shown != greeting+"\x1b[38;5;196mx" {
		t.Errorf("%q", shown)
	}
}

func TestWhoGoesLeavesTheSession(t *testing.T) {
	keys, left := newKeys(t), make(chan websocket.StatusCode, 1)
	d := newDesk(t, keys).opens(func(t *testing.T, w http.ResponseWriter, r *http.Request) {
		socket, err := websocket.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		for err == nil {
			_, _, err = socket.Read(r.Context())
		}
		left <- websocket.CloseStatus(err)
	})
	if code, _ := (typist{typed: []string{"x"}}).visits(t, d, keys, "build"); code != 0 {
		t.Error(code)
	}
	if code := <-left; code != websocket.StatusNormalClosure {
		t.Error(code)
	}
}

func TestWhoDoesNotSeeAnythingAnyMoreHasGone(t *testing.T) {
	keys := newKeys(t)
	for _, broken := range []string{"Signed", "The sessions", lost, "bye"} {
		wanted, sockets := "build", []opened{script{says: []string{"bye"}, code: 1012}.open}
		if broken == "The sessions" {
			wanted = ""
		}
		d := newDesk(t, keys).opens(sockets...)
		if broken == "bye" {
			d.opens(script{says: []string{"bye"}, until: "never"}.open, status(http.StatusUnauthorized))
		}
		want := 0
		if broken == "bye" {
			want = 1
		}
		if code, _ := (typist{stays: true, broken: broken}).visits(t, d, keys, wanted); code != want {
			t.Errorf("%q: %d", broken, code)
		}
	}
}

func TestWhatTheServerSaysLastIsStillShown(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys).opens(bye("one ", "two ", "bye"))
	if code, shown := (typist{typed: []string{"x", "y", "z"}, stays: true}).visits(t, d, keys, "build"); code != 0 || shown != greeting+"one two bye" {
		t.Fatalf("%d %q", code, shown)
	}
}

// Keep the real handshake and incoming stream, but fail the first typed input.
type readOnlyUpgrade struct {
	http.RoundTripper
	failed chan struct{}
}

func (r readOnlyUpgrade) RoundTrip(req *http.Request) (*http.Response, error) {
	resp, err := r.RoundTripper.RoundTrip(req)
	if err == nil && resp.StatusCode == http.StatusSwitchingProtocols {
		resp.Body = &readOnlyStream{ReadCloser: resp.Body, failed: sync.OnceFunc(func() { close(r.failed) })}
	}
	return resp, err
}

type readOnlyStream struct {
	io.ReadCloser
	failed func()
}

func (s *readOnlyStream) Write([]byte) (int, error) {
	s.failed()
	return 0, io.ErrClosedPipe
}

func TestFailedInputWaitsForPendingOutput(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys).opens(script{says: []string{"goodbye"}}.open)
	server := newServer(t, d.URL, keys)
	failed := make(chan struct{})
	server.client.Transport = readOnlyUpgrade{server.client.Transport, failed}
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	typed := make(chan []byte)
	shown := make(chan string, 1)
	term := &terminal{colorMode: colors.ModePassthrough, write: func(data []byte) error {
		// Type while the last message is still being painted.
		select {
		case typed <- []byte("x"):
		case <-ctx.Done():
			return ctx.Err()
		}
		select {
		case <-failed:
			shown <- string(data)
			return nil
		case <-ctx.Done():
			return ctx.Err()
		}
	}}
	v := visit{server: server, visitor: here}
	end, err := v.connect(ctx, &keyboard{typed: typed}, &view{terminal: term}, "build")
	if err != nil || end.code != -1 || ctx.Err() != nil {
		t.Fatalf("unexpected close: code %d, error %v, context %v", end.code, err, ctx.Err())
	}
	select {
	case text := <-shown:
		if text != "goodbye" {
			t.Fatalf("last message = %q", text)
		}
	default:
		t.Fatal("connection returned before the terminal received the last message")
	}
}

func TestHowTheServerEndsAVisitForGood(t *testing.T) {
	keys := newKeys(t)
	for name, tc := range map[string]struct {
		socket opened
		said   string
	}{
		"a removed key": {
			script{code: 4403, reason: "this SSH key\x1b was removed"}.open,
			"\r\nThe server has ended this connection: this SSH key was removed",
		},
		"closed to them":                    {script{code: 1008, reason: "insufficient privileges"}.open, notOpened},
		"closed to them before the upgrade": {status(http.StatusForbidden), notOpened},
		"not let in any more":               {status(http.StatusUnauthorized), notLetIn},
	} {
		d := newDesk(t, keys).opens(tc.socket)
		if code, shown := (typist{stays: true}).visits(t, d, keys, "build"); code != 1 || shown != greeting+tc.said+"\r\n" {
			t.Errorf("%s: %d %q", name, code, shown)
		}
	}
}

func TestALostConnectionIsMadeAgain(t *testing.T) {
	keys := newKeys(t)
	for name, socket := range map[string]opened{
		"restarts":            script{code: 1012}.open,
		"goes away":           script{code: 1001}.open,
		"without a word":      script{}.open,
		"has just started":    status(http.StatusServiceUnavailable),
		"does not know it":    status(http.StatusNotFound),
		"is no stream of its": script{says: []string{"\x10\x02zzzzzzzz:{}"}, until: "never"}.open,
	} {
		d := newDesk(t, keys).opens(socket, bye("back"))
		code, shown := typist{stays: true}.visits(t, d, keys, "build")
		if code != 0 || shown != greeting+"\r\n"+lost+"\r\nback" || len(d.wereOpened()) != 2 {
			t.Errorf("%s: %d %q %v", name, code, shown, d.wereOpened())
		}
	}
}

func TestWhatIsTypedIntoNothingGoesNowhere(t *testing.T) {
	keys, heard := newKeys(t), ""
	reached := make(chan struct{})
	d := newDesk(t, keys)
	d.opens(status(http.StatusServiceUnavailable), func(t *testing.T, w http.ResponseWriter, r *http.Request) {
		close(reached)
		script{until: "y", code: 1000, heard: func(text string) { heard += text }}.open(t, w, r)
	})
	// The rest of the choice, half a character and a command, before there is a session again.
	code, _ := typist{
		typed: []string{"1\rls", "\xc3", "rm -rf /\r", "y"}, stays: true,
		hurry: patience{choice: time.Minute, reconnect: 200 * time.Millisecond, steady: time.Minute},
		each: func(number int) {
			if number == 3 {
				<-reached
			}
		},
	}.visits(t, d, keys, "")
	if code != 0 || heard != "y" {
		t.Errorf("%d %q", code, heard)
	}
}

func TestWhoWaitsForTheServerCanLeave(t *testing.T) {
	keys := newKeys(t)
	for _, typed := range [][]string{{"x\x03"}, nil} {
		d := newDesk(t, keys).opens(status(http.StatusServiceUnavailable))
		code, _ := typist{typed: typed, stays: typed != nil, hurry: patience{reconnect: time.Minute, steady: time.Minute}}.visits(t, d, keys, "build")
		if code != 0 {
			t.Errorf("%q: %d", typed, code)
		}
	}
}

func TestItIsGivenUpAfterTwelveAttempts(t *testing.T) {
	keys := newKeys(t)
	refusals := make([]opened, 20)
	for i := range refusals {
		refusals[i] = status(http.StatusServiceUnavailable)
	}
	d := newDesk(t, keys).opens(refusals[:13]...)
	code, shown := typist{stays: true}.visits(t, d, keys, "build")
	if code != 1 || shown != greeting+strings.Repeat("\r\n"+lost+"\r\n", 12)+cannotAsk+"\r\n" {
		t.Errorf("%d %q", code, shown)
	}
	// A connection that lasted begins the count anew.
	d = newDesk(t, keys).opens(append(refusals, bye())...)
	code, _ = typist{stays: true, hurry: patience{reconnect: time.Millisecond}}.visits(t, d, keys, "build")
	if code != 0 {
		t.Error(code)
	}
}

func TestAVisitEndsWithItsConnection(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		keys := &keyboard{typed: make(chan []byte)}
		ctx := t.Context()
		over, cancel := context.WithCancel(ctx)
		cancel()
		if _, err := keys.key(over); !errors.Is(err, errLeft) {
			t.Error(err)
		}
		if _, left, _ := keys.text(over, nil); !left {
			t.Error("still there")
		}
		if err := keys.idle(over, time.Hour); !errors.Is(err, errLeft) {
			t.Error(err)
		}
		if err := keys.idle(ctx, time.Hour); err != nil {
			t.Error(err)
		}
	})
}
