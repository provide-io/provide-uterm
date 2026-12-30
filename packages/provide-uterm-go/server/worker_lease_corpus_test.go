//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"reflect"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// thatIsAll is the last thing that a connection is sent when it is asked what it got.
const thatIsAll = "that is all"

// laterClock is the real one, some seconds on.
type laterClock struct {
	hub.Clock
	ahead atomic.Int64
	held  atomic.Pointer[heldMoment]
}

// heldMoment is when somebody asks for the time, and what they wait for then.
type heldMoment struct{ asked, goOn chan struct{} }

// hold makes the next one who asks what time it is wait.
func (c *laterClock) hold() *heldMoment {
	moment := &heldMoment{make(chan struct{}), make(chan struct{})}
	c.held.Store(moment)
	return moment
}

func (c *laterClock) Wall() float64 {
	if moment := c.held.Swap(nil); moment != nil {
		close(moment.asked)
		<-moment.goOn
	}
	return c.Clock.Wall()
}

func (c *laterClock) Monotonic() float64 { return c.Clock.Monotonic() + float64(c.ahead.Load()) }

// leasePeer is the other end of a connection: a browser's, a worker's or a tunnel's.
type leasePeer struct {
	*leaseScene
	conn    *websocket.Conn
	decoder *controlchannel.Decoder
	tunnel  bool
	browser bool
	whole   []map[string]any
	unasked [][]any // what it got while something else was waited for
}

// leaseScene is a server with one session.
type leaseScene struct {
	*testServer
	t       *testing.T
	ctx     context.Context
	url     string
	clock   *laterClock
	browser *leasePeer
	stands  *leasePeer
}

func newLeaseScene(t *testing.T) *leaseScene {
	s := &leaseScene{t: t}
	s.testServer = newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		s.clock = &laterClock{Clock: deps.Clock}
		deps.Clock = s.clock
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: s.clock, Logger: deps.Logger, AllowWorkersWithoutToken: true})
	})
	s.reg.add("s1", "root", "private")
	base, closeFn := wsServer(t, s.testServer)
	t.Cleanup(closeFn)
	s.url = base
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	t.Cleanup(cancel)
	s.ctx = ctx
	s.browser = s.connect("/ws/browser/s1/term")
	s.browser.browser = true
	s.browser.got()
	return s
}

func (s *leaseScene) connect(path string) *leasePeer {
	s.t.Helper()
	conn, _, err := websocket.Dial(s.ctx, s.url+path, &websocket.DialOptions{
		HTTPHeader: http.Header{"X-Subject": {"root"}, "X-Role": {"admin"}},
	})
	if err != nil {
		s.t.Fatal(err)
	}
	conn.SetReadLimit(-1)
	s.t.Cleanup(func() { _ = conn.CloseNow() })
	return &leasePeer{
		leaseScene: s, conn: conn, tunnel: strings.HasPrefix(path, "/tunnel/"),
		decoder: controlchannel.NewDecoder(controlchannel.DecoderOptions{}),
	}
}

// worker connects one of that kind, and returns once the server serves it.
func (s *leaseScene) worker(kind string) *leasePeer {
	s.t.Helper()
	path := map[string]string{"worker": "/ws/worker/s1/term", "tunnel": "/tunnel/s1"}[kind]
	peer := s.connect(path)
	peer.settle()
	return peer
}

// settle returns when the server has done all that the peer has said so far.
func (p *leasePeer) settle() {
	p.t.Helper()
	const barrier = "so far"
	p.types(barrier)
	p.leaseScene.browser.until([]any{"text", barrier})
}

func (p *leasePeer) types(text string) {
	p.t.Helper()
	if p.tunnel {
		p.write(websocket.MessageBinary, tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte(text), 0))
		return
	}
	p.write(websocket.MessageText, []byte(controlchannel.EncodeTerminalData(text)))
}

func (p *leasePeer) says(frame map[string]any) {
	p.t.Helper()
	if p.tunnel {
		raw, err := tunnelclient.EncodeControl(frame)
		if err != nil {
			p.t.Fatal(err)
		}
		p.write(websocket.MessageBinary, raw)
		return
	}
	text, err := controlchannel.EncodeControlFrame(frame)
	if err != nil {
		p.t.Fatal(err)
	}
	p.write(websocket.MessageText, []byte(text))
}

func (p *leasePeer) write(kind websocket.MessageType, raw []byte) {
	p.t.Helper()
	if err := p.conn.Write(p.ctx, kind, raw); err != nil {
		p.t.Fatal(err)
	}
}

// until waits for what is wanted, takes it out and keeps the rest for got.
func (p *leasePeer) until(wanted []any) {
	p.t.Helper()
	i := p.await(func(item []any) bool { return reflect.DeepEqual(item, wanted) })
	p.unasked = slices.Delete(p.unasked, i, i+1)
}

// await is where in unasked what is wanted is, once it is there.
func (p *leasePeer) await(wanted func([]any) bool) int {
	p.t.Helper()
	for {
		if i := slices.IndexFunc(p.unasked, wanted); i >= 0 {
			return i
		}
		kind, raw, err := p.conn.Read(p.ctx)
		if err != nil {
			p.t.Fatalf("after %v: %v", p.unasked, err)
		}
		p.unasked = append(p.unasked, p.items(kind, raw)...)
	}
}

func (p *leasePeer) items(kind websocket.MessageType, raw []byte) (items [][]any) {
	p.t.Helper()
	if kind == websocket.MessageBinary {
		frame, err := tunnelclient.DecodeFrame(raw)
		if err != nil {
			p.t.Fatal(err)
		}
		return [][]any{{"bytes", float64(frame.Channel), string(frame.Payload)}}
	}
	chunks, err := p.decoder.Feed(string(raw))
	if err != nil {
		p.t.Fatal(err)
	}
	for _, chunk := range chunks {
		control, is := chunk.(controlchannel.ControlChunk)
		if !is {
			items = append(items, []any{"text", chunk.(controlchannel.DataChunk).Data})
			continue
		}
		frame := control.Control
		p.whole = append(p.whole, frame)
		switch frame["type"] {
		case "hijack_state":
			items = append(items, []any{"hijack_state", frame["owner"], frame["input_mode"]})
		case "error":
			items = append(items, []any{"error", frame["message"]})
		default:
			items = append(items, []any{"frame", frame["type"], frame["action"]})
		}
	}
	return items
}

// got is all that it was sent since it was last asked.
func (p *leasePeer) got() [][]any {
	p.t.Helper()
	switch {
	case p.browser:
		p.says(map[string]any{"type": "ping"})
		p.until([]any{"frame", "pong", nil})
	case p.tunnel:
		p.mark(map[string]any{"type": "input", "data": thatIsAll})
		p.until([]any{"bytes", float64(tunnelclient.ChannelData), thatIsAll})
	default:
		p.mark(map[string]any{"type": thatIsAll})
		p.until([]any{"frame", thatIsAll, nil})
	}
	got := p.unasked
	p.unasked = nil
	return append([][]any{}, got...)
}

func (p *leasePeer) mark(message map[string]any) {
	p.t.Helper()
	if sent, err := p.hub.SendWorker(p.ctx, "s1", message); err != nil || !sent {
		p.t.Fatalf("%v, %v", sent, err)
	}
}

func (p *leasePeer) hello(mode *string) {
	p.t.Helper()
	switch {
	case mode == nil:
		return
	case p.tunnel:
		p.says(map[string]any{"type": "open", "input_mode": *mode, "tunnel_type": "terminal"})
	default:
		p.says(map[string]any{"type": "worker_hello", "input_mode": *mode})
	}
	p.settle()
}

// ended is the code with which the server closed it.
func (p *leasePeer) ended() any {
	p.t.Helper()
	for {
		kind, raw, err := p.conn.Read(p.ctx)
		if err != nil {
			return float64(websocket.CloseStatus(err))
		}
		p.unasked = append(p.unasked, p.items(kind, raw)...)
	}
}

// leaseAnswer is what came of something that was asked under a lease.
type leaseAnswer struct {
	Ask    string
	Status int
	Error  *string
	Gets   [][]any
	Got    [][]any
}

func (s *leaseScene) rest(what, hijackID string) leaseAnswer {
	s.t.Helper()
	path, body, who := "/"+hijackID+"/"+what, "{}", "root"
	switch what {
	case "acquire":
		path, body, who = "/acquire", `{"owner":"two"}`, "two"
	case "heartbeat":
		body = `{"lease_s":60}`
	case "send":
		body = `{"keys":"x"}`
	}
	rec := s.do(http.MethodPost, "/worker/s1/hijack"+path, body, map[string]string{"X-Subject": who, "X-Role": "admin"})
	answer := leaseAnswer{Ask: what, Status: rec.Code, Got: s.stands.got()}
	if rec.Code != http.StatusOK {
		text, _ := decode(s.t, rec.Body.Bytes())["error"].(string)
		answer.Error = &text
	}
	return answer
}

func (s *leaseScene) byBrowser(what string) leaseAnswer {
	s.t.Helper()
	if what == "input" {
		s.browser.says(map[string]any{"type": "input", "data": "x"})
	} else {
		s.browser.says(map[string]any{"type": "hijack_" + what})
	}
	return leaseAnswer{Ask: what, Gets: s.browser.got(), Got: s.stands.got()}
}

// leaseRow is a lease, and who comes and goes under it.
type leaseRow struct {
	First, Taken, How string
	Then, Says        *string
	FirstGot          [][]any `json:"first_got"`
	ThenGot           [][]any `json:"then_got"`
	FirstEnded        any     `json:"first_ended"`
	AfterHello        [][]any `json:"then_got_after_hello"`
	WatcherGot        [][]any `json:"watcher_got"`
	Mode              string
	Leased            bool
	Asked             []leaseAnswer
	Pause             map[string]any
}

// play does what row says, and returns row as this server has it.
func (row leaseRow) play(t *testing.T) leaseRow {
	s := newLeaseScene(t)
	here := leaseRow{First: row.First, Taken: row.Taken, How: row.How, Then: row.Then, Says: row.Says}
	hijack := "hijack"
	s.stands = s.worker(row.First)
	s.stands.hello(&hijack)
	s.browser.got()
	s.stands.got()

	hijackID := ""
	between := row.How == "in between"
	switch {
	case row.Taken == "rest":
		rec := s.do(http.MethodPost, "/worker/s1/hijack/acquire", `{"owner":"me","lease_s":60}`,
			map[string]string{"X-Subject": "root", "X-Role": "admin"})
		if rec.Code != http.StatusOK {
			t.Fatalf("%d: %s", rec.Code, rec.Body)
		}
		hijackID = decode(t, rec.Body.Bytes())["hijack_id"].(string)
	case between && row.First == "worker":
		// The first one is about to be told to pause.
		pause := s.clock.hold()
		s.browser.says(map[string]any{"type": "hijack_request"})
		<-pause.asked
		time.AfterFunc(20*time.Millisecond, func() { close(pause.goOn) })
	default:
		s.browser.says(map[string]any{"type": "hijack_request"})
		if between {
			// A tunnel has no pause handshake. Wait for the browser's lease
			// announcement before replacing it. Keep the frame for WatcherGot.
			s.browser.await(func(item []any) bool { return item[0] == "hijack_state" })
		}
	}
	if !between {
		s.browser.got()
		here.FirstGot = s.stands.got()
	}

	switch row.How {
	case "expired":
		s.clock.ahead.Add(3600)
	case "gone":
		_ = s.stands.conn.Close(websocket.StatusNormalClosure, "")
		s.browser.await(func(item []any) bool { return item[1] == "worker_disconnected" })
		s.browser.await(func(item []any) bool { return item[0] == "hijack_state" })
	}
	if row.Then != nil {
		before := s.stands
		s.stands = s.worker(*row.Then)
		here.ThenGot = s.stands.got()
		if row.How != "gone" {
			here.FirstEnded = before.ended()
		}
		if between {
			here.FirstGot = append([][]any{}, before.unasked...)
		}
		s.stands.hello(row.Says)
		here.AfterHello = s.stands.got()
		here.WatcherGot = slices.DeleteFunc(s.browser.got(), func(item []any) bool {
			return item[0] != "hijack_state" && item[1] != "worker_connected" && item[1] != "worker_disconnected"
		})
	}
	here.Mode = map[bool]string{true: "open", false: "hijack"}[s.hub.IsInputOpenMode("s1")]
	here.Leased = s.hub.CheckStillHijacked("s1")
	if row.Taken == "rest" {
		for _, what := range []string{"heartbeat", "send", "step", "acquire", "release"} {
			here.Asked = append(here.Asked, s.rest(what, hijackID))
		}
	} else {
		if here.Leased {
			here.Asked = append(here.Asked, s.rest("acquire", ""))
		}
		for _, what := range []string{"input", "step", "release"} {
			here.Asked = append(here.Asked, s.byBrowser(what))
		}
	}
	if row.Pause != nil {
		for _, frame := range s.stands.whole {
			if frame["action"] == "pause" {
				if id, _ := frame["hijack_id"].(string); id != hijackID {
					t.Errorf("paused for %q, not for %q", id, hijackID)
				}
				delete(frame, "hijack_id")
				delete(frame, "ts")
				here.Pause = frame
			}
		}
	}
	return here
}

// TestWorkerLeaseCorpus replays workerlease_golden.json, recorded from the reference by
// packages/provide-uterm-ts/testdata/gen_workerlease_golden.py: a lease, and the
// connections that come and go under it.
//
// The rows "in between" are compared without the order in which the newcomer and the
// browser are told. The reference puts the newcomer in its place and tells it to pause
// once the lease is taken. Here it waits for the lease and is told before it has the
// place (hub.ConnectionManager.RegisterWorker), so that nobody ever stands there untold.
func TestWorkerLeaseCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "workerlease_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct{ Rows []leaseRow }
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		name := strings.Join([]string{row.First, row.Taken, row.How}, ", ")
		if row.Then != nil {
			name += ", then " + *row.Then
		}
		if row.Says != nil {
			name += " " + *row.Says
		}
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			played := row.play(t)
			if row.How == "in between" {
				for _, told := range [][][]any{played.ThenGot, played.WatcherGot, row.ThenGot, row.WatcherGot} {
					slices.SortFunc(told, func(a, b []any) int { return strings.Compare(fmt.Sprint(a...), fmt.Sprint(b...)) })
				}
			}
			got, _ := json.Marshal(played)
			if want, _ := json.Marshal(row); string(got) != string(want) {
				t.Errorf("got  %s\nwant %s", got, want)
			}
		})
	}
}
