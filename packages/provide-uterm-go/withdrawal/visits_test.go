//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"bytes"
	"log/slog"
	"strings"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// house is a server of one session s1 whose clock is that of its test's bubble.
type house struct {
	*Visits
	session serverconfig.SessionDefinition
	tokens  tunnel.TokenRecord
	log     *bytes.Buffer
}

func wall() float64 { return float64(time.Now().UnixNano()) / 1e9 }

func newHouse() *house {
	h := &house{
		log:     &bytes.Buffer{},
		session: serverconfig.SessionDefinition{SessionID: "s1", ConnectorType: "shell", Owner: new("alice"), Visibility: "operator"},
	}
	h.Visits = &Visits{Logger: slog.New(slog.NewTextHandler(h.log, nil)), Judge: NewJudge(Judge{
		Authz: serverauth.NewAuthorizationService(), Clock: wall,
		Definition: func(string) (*serverconfig.SessionDefinition, bool) { session := h.session; return &session, true },
		Tokens:     func(string) (tunnel.TokenRecord, bool) { return h.tokens, true },
	})}
	return h
}

func bob() *serverauth.Principal {
	return &serverauth.Principal{SubjectID: "bob", Roles: serverauth.NewSet("operator"), Scopes: serverauth.NewSet("*"), Claims: map[string]any{}}
}

// silent is an authorization that nobody answers: its engine is where no request goes.
func silent() *serverauth.AuthorizationService {
	return serverauth.NewAuthorizationServiceWith(
		serverauth.NewWebhookAuthorizationProvider("http://169.254.169.254/", "", 1, nil))
}

// comes has p read s1 in h, and watched.
func (h *house) comes(p *serverauth.Principal) *Visit {
	visit := h.Open("s1", Reader)
	visit.LetIn(Held{Principal: p, Among: true})
	h.Settle(visit)
	return visit
}

// ends fails unless visit ends with want within that time, and not before before.
func ends(t *testing.T, visit *Visit, before, within time.Duration, want End) {
	t.Helper()
	start := time.Now()
	select {
	case <-visit.Ended():
	case <-time.After(within + time.Millisecond):
		t.Fatal("it did not end")
	}
	synctest.Wait() // it is written down after that
	if took := time.Since(start); took < before || *visit.End() != want {
		t.Errorf("after %v: %+v", took, visit.End())
	}
}

func TestSomethingChanges(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit, other := h.comes(bob()), h.Open("s2", Reader)
		defer other.Close()
		h.Settle(other) // nobody is let in there yet
		h.SessionChanged("s1")
		synctest.Wait()
		if visit.End() != nil {
			t.Fatalf("%+v", visit.End())
		}
		h.session.Visibility = "private"
		h.SessionChanged("s1")
		ends(t, visit, 0, 0, AccessChanged)
		if len(h.Of("s1")) != 1 || len(h.All()) != 2 || !strings.Contains(h.log.String(), "withdrawal_ended") {
			t.Error("it is open until it is closed")
		}
		visit.Close()
		if len(h.Of("s1")) != 0 || len(h.All()) != 1 {
			t.Error("it was closed")
		}
		h.Settle(visit) // changes nothing
	})
}

// What nobody tells the server of is seen within a minute.
func TestEverythingIsJudgedAgain(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit := h.comes(bob())
		defer visit.Close()
		time.Sleep(RecheckEvery + time.Second)
		synctest.Wait()
		h.session.Visibility = "private"
		ends(t, visit, RecheckEvery-2*time.Second, RecheckEvery-time.Second, AccessChanged)
	})
}

// What changes between the question at the door and the first word is not missed, and what
// changes later is judged before the next.
func TestNothingGoesOutAfterAChange(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit := h.Open("s1", Reader)
		defer visit.Close()
		h.session.Visibility = "private"
		h.SessionChanged("s1")
		visit.LetIn(Held{Principal: bob()})
		h.Settle(visit)
		if visit.End() == nil {
			t.Error("it was let in")
		}
		h.session.Visibility = "operator"
		later := h.comes(bob())
		defer later.Close()
		h.session.Visibility = "private"
		h.SessionChanged("s1")
		h.Settle(later)
		if later.End() == nil {
			t.Error("it is told more")
		}
	})
}

func TestWhatRunsOut(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		signedIn, late, linked := bob(), bob(), bob()
		signedIn.SignedInUntil = new(wall() + 90)
		late.SignedInUntil = new(wall())
		h.tokens = tunnel.TokenRecord{ShareTokenHash: "watch", ExpiresAt: wall() + 30.5}
		linked.SubjectID, linked.Roles = "eve", serverauth.NewSet("viewer")
		linked = linked.WithLink(&serverauth.Principal{
			SubjectID: "share:s1:viewer", Roles: serverauth.NewSet("viewer"), Scopes: serverauth.NewSet("session.read"),
			TunnelShare: true, LinkHash: "watch",
		})
		one, two, three := h.comes(signedIn), h.comes(late), h.comes(linked)
		defer one.Close()
		defer two.Close()
		defer three.Close()
		if end := two.End(); end == nil || *end != SignedOut {
			t.Errorf("%+v", end)
		}
		ends(t, three, 30500*time.Millisecond, 30501*time.Millisecond, LinkEnded)
		ends(t, one, 59*time.Second, 60*time.Second, SignedOut)
	})
}

func TestNoAnswer(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit := h.comes(bob())
		defer visit.Close()
		answers := h.Judge.Authz
		h.Judge.Authz = silent()
		h.SessionChanged("s1")
		time.Sleep(GiveUpAfter - time.Second)
		synctest.Wait()
		if visit.End() != nil {
			t.Fatal("it gave up")
		}
		if asked := strings.Count(h.log.String(), "withdrawal_no_answer"); asked != 10 {
			t.Errorf("asked %d times", asked)
		}
		h.Judge.Authz = answers
		h.SessionChanged("s1")
		synctest.Wait()
		h.Judge.Authz = silent()
		h.SessionChanged("s1")
		ends(t, visit, GiveUpAfter, GiveUpAfter, Unanswered)
	})
}

func TestAnotherSessionOfThatName(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit := h.comes(bob())
		defer visit.Close()
		h.SessionCreated("s1")
		if end := visit.End(); end == nil || *end != AccessChanged {
			t.Errorf("%+v", end)
		}
	})
}

func TestAKeyIsRevoked(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		h.Judge.APIKeys = serverauth.NewApiKeyStore()
		_, key := h.Judge.APIKeys.Create("k", nil, nil)
		program, named := bob(), bob()
		program.SubjectID, named.SubjectID = "apikey:"+key.KeyID, "apikey:unknown"
		one, two, waits := h.comes(program), h.comes(named), h.Open("s1", Reader)
		defer one.Close()
		defer two.Close()
		defer waits.Close()
		h.Judge.APIKeys.Revoke(key.KeyID)
		h.RightWithdrawn()
		ends(t, one, 0, 0, func() End { end := AccessChanged; end.Status, end.Detail = 401, "authentication required"; return end }())
		if two.End() != nil {
			t.Error("a name is no key")
		}
	})
}

func TestViewersAreRevoked(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		guest := func() *Visit {
			return h.comes(&serverauth.Principal{
				SubjectID: "share:s1:guest", Roles: serverauth.NewSet("viewer"), Scopes: serverauth.NewSet("*"),
				Claims: map[string]any{"iat": wall()},
			})
		}
		one, two, waits := guest(), h.comes(bob()), h.Open("s1", Reader)
		defer one.Close()
		defer two.Close()
		defer waits.Close()
		if _, err := h.Judge.Authz.RevokeShareViewers("s1", wall()); err != nil {
			t.Fatal(err)
		}
		if ended := h.ViewersRevoked("s1"); ended != 1 || *one.End() != LinkEnded || two.End() != nil {
			t.Errorf("%d ended", ended)
		}
		if ended := h.ViewersRevoked("s1"); ended != 0 {
			t.Errorf("%d ended again", ended)
		}
		three := guest() // whose token was judged before
		defer three.Close()
		if three.End() == nil {
			t.Error("a revoked guest came")
		}
	})
}

// What nobody closes is closed once it is seen to be gone.
func TestWhatIsGone(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit := h.Open("s1", Lease)
		var gone atomic.Bool
		visit.Gone = gone.Load
		p := bob()
		p.Roles = serverauth.NewSet("admin")
		visit.LetIn(Held{Principal: p, LeaseID: "l"})
		h.Settle(visit)
		time.Sleep(3 * RecheckEvery)
		synctest.Wait()
		if len(h.All()) != 1 {
			t.Fatal("it is there")
		}
		gone.Store(true)
		time.Sleep(RecheckEvery)
		synctest.Wait()
		if len(h.All()) != 0 || visit.End() != nil {
			t.Error("it is gone, and was not ended")
		}
	})
}

// A worker without a definition shows its terminal, and nothing else.
func TestASessionWithoutADefinition(t *testing.T) {
	h := newHouse()
	h.Judge.Definition = func(string) (*serverconfig.SessionDefinition, bool) { return nil, false }
	h.Judge.AdhocObservers = true
	judged := func(door string) *End {
		visit := &Visit{SessionID: "s1", Door: door}
		visit.LetIn(Held{Principal: bob(), Role: "operator", Adhoc: true, Among: true})
		end, err := h.Judge.Judge(visit)
		if err != nil {
			t.Fatal(err)
		}
		return end
	}
	if end := judged(Terminal); end != nil {
		t.Errorf("%+v", end)
	}
	if end := judged(Console); end == nil || *end != AccessChanged {
		t.Errorf("%+v", end)
	}
	h.Judge.AdhocObservers = false
	if end := judged(Terminal); end == nil || *end != AccessChanged {
		t.Errorf("%+v", end)
	}
}
