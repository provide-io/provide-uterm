//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

// What a browser is still to be sent, when it reads more slowly than its session
// prints. Port of server/bridge/browser_outbox.py.
//
// A send waits for as long as the browser does not read, and whoever sends to a
// session sends to every browser of it. So each browser has an outbox: a send that
// does not go out at once is left to it, the frames after it wait there in order,
// and nobody else notices.
//
// While every browser of a session is well behind, whoever sends waits, so that a
// program does not print faster than anybody can read. One that does not read at all
// is not waited for.
//
// The outbox has a bound. Past it the terminal output in it is dropped, and so is
// what follows, until the browser reads again: then it is sent the last screen, and
// the worker is asked for a new one. The other frames are kept, since nothing repeats
// them. A browser that is behind by the bound with those alone, or reads nothing for
// the time after which an idle connection ends, is closed; when it connects again, it
// is told everything anew.

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
)

const (
	// maxWaitingChars is how many characters may wait for one browser, and
	// farBehindChars with how many it is well behind.
	maxWaitingChars = 1 << 20
	farBehindChars  = maxWaitingChars / 4

	closeTooSlow       = 1013
	closeTooSlowReason = "reading too slowly"

	// outboxPatience is how long a send is waited for before it is left to the
	// outbox. One to a browser that keeps up is done at once.
	outboxPatience = 20 * time.Millisecond
	// outboxHoldUp is how long a sender waits for browsers that are all well
	// behind; then those that took nothing meanwhile are not reading. Less than the
	// hub gives a send.
	outboxHoldUp = 2 * time.Second
	// outboxLastWords is how long what waits may take to go out before a close.
	outboxLastWords = time.Second
)

var (
	errTooSlow     = errors.New(closeTooSlowReason)
	errBrowserGone = errors.New("the browser is gone")
	snapshotFrame  = regexp.MustCompile(`"type":\s*"snapshot"`)
)

// isOutput reports whether a frame is terminal output, which the next screen makes up
// for.
func isOutput(text string) bool {
	// A quote within a string is escaped, so this is no text on the screen.
	return !strings.HasPrefix(text, controlchannel.DLE+controlchannel.STX) || snapshotFrame.MatchString(text)
}

// sessionPace holds the outboxes of one session, and whether to print more for them.
type sessionPace struct {
	mu       sync.Mutex // of the outboxes as well
	outboxes map[*browserOutbox]struct{}
	// goOn is closed while a browser keeps up, or none is reading.
	goOn chan struct{}
	held bool // goOn is open
}

func newSessionPace() *sessionPace {
	goOn := make(chan struct{})
	close(goOn)
	return &sessionPace{outboxes: map[*browserOutbox]struct{}{}, goOn: goOn}
}

// look sets goOn anew, after an outbox changed. The caller holds the lock.
func (p *sessionPace) look() {
	reading, keepsUp := false, false
	for o := range p.outboxes {
		if !o.stuck && !o.missed && !o.ended { // it gets all the output, if late
			reading = true
			keepsUp = keepsUp || o.chars <= farBehindChars
		}
	}
	switch hold := reading && !keepsUp; {
	case hold && !p.held:
		p.goOn, p.held = make(chan struct{}), true
	case !hold && p.held:
		close(p.goOn)
		p.held = false
	}
}

// waitingFrame is a frame in an outbox.
type waitingFrame struct {
	text   string
	output bool
}

// outboxPeer is the browser of an outbox, and who knows the screen of its session.
type outboxPeer struct {
	write func(ctx context.Context, text string) error
	close func(code int, reason string)
	// lastScreen returns the frame of the last screen as the browser may see it, ""
	// if there is none, and askForScreen asks the worker for a new one.
	lastScreen   func(ctx context.Context) (string, error)
	askForScreen func(ctx context.Context)
}

// browserOutbox sends to one browser. Its state is under the lock of its session's
// pace.
type browserOutbox struct {
	peer      outboxPeer
	pace      *sessionPace
	idleLimit time.Duration
	life      context.Context // ends with stop
	end       context.CancelFunc

	waiting []waitingFrame
	chars   int
	// writing is there while a send is under way, and closed when all have gone.
	writing chan struct{}
	missed  bool // output was dropped since the last screen
	ended   bool
	stuck   bool // it took nothing while a sender waited
	taken   int
}

func newBrowserOutbox(peer outboxPeer, pace *sessionPace, idleLimit time.Duration) *browserOutbox {
	o := &browserOutbox{peer: peer, pace: pace, idleLimit: idleLimit}
	o.life, o.end = context.WithCancel(context.Background())
	pace.mu.Lock()
	defer pace.mu.Unlock()
	pace.outboxes[o] = struct{}{}
	pace.look()
	return o
}

// stop sends nothing more; the connection has ended.
func (o *browserOutbox) stop() {
	o.end()
	o.pace.mu.Lock()
	delete(o.pace.outboxes, o)
	o.dropAll()
	writing := o.writing
	o.pace.mu.Unlock()
	if writing != nil {
		<-writing
	}
}

// send sends text, or leaves it to the outbox. An error says that the browser is gone.
func (o *browserOutbox) send(text string) error {
	o.pace.mu.Lock()
	if o.ended {
		o.pace.mu.Unlock()
		return errTooSlow
	}
	if o.writing != nil {
		o.keep(text)
		o.pace.look()
		goOn, taken := o.pace.goOn, o.taken
		o.pace.mu.Unlock()
		o.holdUp(goOn, taken)
		return nil
	}
	o.writing = make(chan struct{})
	o.pace.mu.Unlock()
	sent := make(chan error, 1)
	go o.run(text, sent)
	select {
	case err := <-sent:
		return err
	case <-time.After(outboxPatience):
		return nil
	}
}

// holdUp waits while all of the session are well behind.
func (o *browserOutbox) holdUp(goOn <-chan struct{}, taken int) {
	select {
	case <-goOn:
	case <-time.After(outboxHoldUp):
		o.pace.mu.Lock()
		defer o.pace.mu.Unlock()
		o.stuck = o.taken == taken
		o.pace.look()
	}
}

// keep puts text at the end of what waits. The caller holds the lock.
func (o *browserOutbox) keep(text string) {
	output := isOutput(text)
	if output && o.missed {
		return
	}
	o.waiting = append(o.waiting, waitingFrame{text, output})
	if o.chars += utf8.RuneCountInString(text); o.chars <= maxWaitingChars {
		return
	}
	var others []waitingFrame
	o.chars = 0
	for _, frame := range o.waiting {
		if frame.output {
			o.missed = true
			continue
		}
		others = append(others, frame)
		o.chars += utf8.RuneCountInString(frame.text)
	}
	if o.waiting = others; o.chars > maxWaitingChars {
		o.dropAll()
	}
}

// dropAll ends the outbox. The caller holds the lock.
func (o *browserOutbox) dropAll() {
	o.ended, o.missed = true, false
	o.waiting, o.chars = nil, 0
	o.pace.look()
}

// lastWords gives what waits a little time to go out before a close, and ends the
// outbox if anything did.
func (o *browserOutbox) lastWords() {
	o.pace.mu.Lock()
	writing := o.writing
	o.pace.mu.Unlock()
	if writing == nil {
		return
	}
	select {
	case <-writing:
	case <-time.After(outboxLastWords):
	}
	o.pace.mu.Lock()
	defer o.pace.mu.Unlock()
	o.dropAll()
}

// run sends text and says so, and then what waits, one after the other, until nothing
// does.
func (o *browserOutbox) run(text string, sent chan<- error) {
	err := o.inTime(text)
	rests := err == nil && o.rest()
	sent <- err
	if rests {
		return
	}
	for err == nil {
		if err = o.next(); err == nil && o.rest() {
			return
		}
	}
	o.pace.mu.Lock()
	o.dropAll()
	writing := o.writing
	o.pace.mu.Unlock()
	if !errors.Is(err, errBrowserGone) && o.life.Err() == nil {
		o.peer.close(closeTooSlow, closeTooSlowReason)
	}
	close(writing)
}

// rest ends the writing if there is nothing more to send, and reports whether it did.
func (o *browserOutbox) rest() bool {
	o.pace.mu.Lock()
	defer o.pace.mu.Unlock()
	if o.missed || o.ended || len(o.waiting) > 0 {
		return false
	}
	close(o.writing)
	o.writing = nil
	return true
}

// next sends the next of what waits.
func (o *browserOutbox) next() error {
	o.pace.mu.Lock()
	if o.ended {
		o.pace.mu.Unlock()
		return errTooSlow
	}
	if o.missed {
		o.pace.mu.Unlock()
		return o.catchUp()
	}
	text := o.waiting[0].text
	o.waiting = o.waiting[1:]
	o.chars -= utf8.RuneCountInString(text)
	o.pace.mu.Unlock()
	return o.inTime(text)
}

// catchUp sends the last screen in place of the output that was dropped.
func (o *browserOutbox) catchUp() error {
	screen, err := o.peer.lastScreen(o.life)
	if err != nil {
		return err // it may not be shown
	}
	o.pace.mu.Lock()
	o.missed = false // what comes from here on is newer than that screen
	o.pace.look()
	o.pace.mu.Unlock()
	if screen != "" {
		if err := o.inTime(screen); err != nil {
			return err
		}
	}
	o.peer.askForScreen(o.life)
	return nil
}

// inTime writes text. A browser that has not taken it by the idle limit is closed,
// which ends the write.
func (o *browserOutbox) inTime(text string) error {
	idle := time.AfterFunc(o.idleLimit, func() {
		o.pace.mu.Lock()
		o.dropAll()
		o.pace.mu.Unlock()
		o.peer.close(closeTooSlow, closeTooSlowReason)
	})
	defer idle.Stop()
	err := o.peer.write(o.life, text)
	o.pace.mu.Lock()
	defer o.pace.mu.Unlock()
	if err != nil {
		o.dropAll()
		return fmt.Errorf("%w: %w", errBrowserGone, err)
	}
	o.taken++
	o.stuck = false
	o.pace.look()
	return nil
}

// sessionPaces are the paces of the sessions that somebody watches.
type sessionPaces struct {
	mu   sync.Mutex
	open map[string]*sharedPace
}

type sharedPace struct {
	*sessionPace
	browsers int
}

// join returns the pace of a session for one browser more, and what to call when that
// one has gone.
func (p *sessionPaces) join(workerID string) (pace *sessionPace, leave func()) {
	p.mu.Lock()
	defer p.mu.Unlock()
	shared := p.open[workerID]
	if shared == nil {
		if p.open == nil {
			p.open = map[string]*sharedPace{}
		}
		shared = &sharedPace{sessionPace: newSessionPace()}
		p.open[workerID] = shared
	}
	shared.browsers++
	return shared.sessionPace, func() {
		p.mu.Lock()
		defer p.mu.Unlock()
		if shared.browsers--; shared.browsers == 0 {
			delete(p.open, workerID)
		}
	}
}

// behindAnOutbox has bc sent what it is sent through an outbox, so that it may read as
// slowly as it likes without anybody else noticing. The caller calls stop when the
// connection has ended.
func (s *Server) behindAnOutbox(bc *browserConn, workerID string) (stop func()) {
	pace, leave := s.browserPaces.join(workerID)
	outbox := newBrowserOutbox(outboxPeer{
		write: bc.wsBase.SendText,
		close: func(code int, reason string) { _ = bc.closeSocket(code, reason) },
		lastScreen: func(ctx context.Context) (string, error) {
			screen, err := s.deps.Hub.GetLastSnapshot(ctx, workerID, bc)
			if err != nil || screen == nil {
				return "", err
			}
			return encodeControlMap(screen)
		},
		askForScreen: func(ctx context.Context) { _ = s.deps.Hub.RequestSnapshot(ctx, workerID) },
	}, pace, s.deps.Hub.WSIdleTimeout())
	bc.outbox = outbox
	return func() {
		outbox.stop()
		leave()
	}
}
