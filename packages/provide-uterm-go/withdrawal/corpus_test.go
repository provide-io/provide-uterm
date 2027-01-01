//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"encoding/json"
	"io"
	"maps"
	"math"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress/inmemory"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// startOfWorld is when everybody comes, and goodForS how long what they came with is good.
const (
	startOfWorld = 1_800_000_000.0
	worldGoodS   = 60
)

type corpusPerson struct {
	Subject, Role string
	Tenant        *string
	Iat           *float64
}

type corpusSession struct {
	Owner      *string `json:"owner"`
	TenantID   *string `json:"tenant_id"`
	Visibility string  `json:"visibility"`
}

type corpusChange struct {
	Session map[string]any
	Links   string
	APIKey  string `json:"api_key"`
	Viewers string
	Deleted bool
	SignIn  string `json:"sign_in"`
}

type corpusOpen struct {
	ID                 int
	Session, Door, Who string
	Link, Role         *string
	OnlyWatch          *bool `json:"only_watch"`
}

// corpusEnd is how a visit ends, by the names of the ends.
type corpusEnd struct {
	As     string `json:"as"`
	Status int    `json:"status"`
	Detail string `json:"detail"`
}

type withdrawnCorpus struct {
	ExpiryDuringCheck []struct {
		Started  float64 `json:"started_s"`
		Finished float64 `json:"finished_s"`
		Expires  float64 `json:"expires_s"`
		Wait     float64 `json:"wait_s"`
	} `json:"expiry_during_check"`
	EveryS   float64 `json:"every_s"`
	Patience []struct {
		Name  string
		Steps []struct {
			At       float64
			Answered bool
			AgainInS *float64 `json:"again_in_s"`
		}
	}
	Ends map[string]struct {
		Code   int
		Reason string
		Event  map[string]string
	}
	People   map[string]corpusPerson
	Sessions map[string]corpusSession
	Changes  map[string]corpusChange
	Opened   []corpusOpen
	Judged   []struct {
		Session, Change string
		Ended           []struct {
			ID int
			corpusEnd
		}
	}
	Engine []struct {
		Change    string
		Answers   map[string]any
		Otherwise any
		Open      corpusOpen
		End       json.RawMessage
	}
	Agents []struct {
		CameWith string `json:"came_with"`
		Change   string
		Tokens   *struct{ Worker string }
		As       *string
	}
}

func readCorpus(t *testing.T) *withdrawnCorpus {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "withdrawn_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus withdrawnCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	return &corpus
}

var namedEnds = map[string]End{
	"link": LinkEnded, "changed": AccessChanged, "unanswered": Unanswered, "signed out": SignedOut, "tunnel": TunnelEnded,
}

// said is end by its name.
func said(end *End) *corpusEnd {
	if end == nil {
		return nil
	}
	for name, one := range namedEnds {
		if one.Code == end.Code && one.Reason == end.Reason {
			return &corpusEnd{name, end.Status, end.Detail}
		}
	}
	return &corpusEnd{"unknown: " + end.Reason, end.Status, end.Detail}
}

func TestPatienceCorpus(t *testing.T) {
	corpus := readCorpus(t)
	if RecheckEvery.Seconds() != corpus.EveryS || len(corpus.Patience) < 6 {
		t.Fatalf("every %v, %d cases", corpus.EveryS, len(corpus.Patience))
	}
	start := time.Unix(1000, 0)
	for _, one := range corpus.Patience {
		var patience Patience
		for i, step := range one.Steps {
			if step.Answered {
				patience.Answered()
				continue
			}
			pause, ok := patience.Pause(start.Add(time.Duration(step.At * float64(time.Second))))
			if ok != (step.AgainInS != nil) || ok && pause.Seconds() != *step.AgainInS {
				t.Errorf("%s, step %d: %v %t", one.Name, i, pause, ok)
			}
		}
	}
}

func TestEndsCorpus(t *testing.T) {
	corpus := readCorpus(t)
	if len(corpus.Ends) != len(namedEnds) {
		t.Fatalf("%d ends", len(corpus.Ends))
	}
	for name, want := range corpus.Ends {
		end := namedEnds[name]
		if end.Code != want.Code || end.Reason != want.Reason {
			t.Errorf("%s: %+v", name, end)
		}
		// An agent has no event stream.
		if want.Event != nil && (Event{want.Event["type"], want.Event["reason"]}) != end.Event() {
			t.Errorf("%s: %v", name, end.Event())
		}
	}
}

// world is one session, its links and an API key, as somebody finds them who comes.
type world struct {
	t       *testing.T
	corpus  *withdrawnCorpus
	session *serverconfig.SessionDefinition
	tokens  *tunnel.TokenRecord
	keys    *serverauth.ApiKeyStore
	keyID   string
	now     float64
	judge   *Judge
}

func newWorld(t *testing.T, corpus *withdrawnCorpus, session string, authz *serverauth.AuthorizationService) *world {
	made := corpus.Sessions[session]
	w := &world{
		t: t, corpus: corpus, now: startOfWorld, keys: serverauth.NewApiKeyStore(),
		session: &serverconfig.SessionDefinition{
			SessionID: "s1", ConnectorType: "shell", Owner: made.Owner, TenantID: made.TenantID, Visibility: made.Visibility,
		},
		tokens: &tunnel.TokenRecord{
			ShareTokenHash: tunnel.HashToken("share"), ControlTokenHash: tunnel.HashToken("control"),
			ExpiresAt: startOfWorld + worldGoodS,
		},
	}
	clock := func() float64 { return w.now }
	w.keys.SetClock(clock)
	_, key, err := w.keys.CreateForTenant("acme", "k", serverauth.NewSet("admin"), new(worldGoodS))
	if err != nil {
		t.Fatal(err)
	}
	w.keyID = key.KeyID
	w.judge = NewJudge(Judge{
		Authz: authz, APIKeys: w.keys, Clock: clock,
		Definition: func(string) (*serverconfig.SessionDefinition, bool) { return w.session, w.session != nil },
		Tokens: func(string) (tunnel.TokenRecord, bool) {
			if w.tokens == nil {
				return tunnel.TokenRecord{}, false
			}
			return *w.tokens, true
		},
	})
	return w
}

func (w *world) principal(who string, link *string) *serverauth.Principal {
	person := w.corpus.People[who]
	p := &serverauth.Principal{
		SubjectID: person.Subject, TenantID: person.Tenant,
		Roles: serverauth.NewSet(person.Role), Scopes: serverauth.NewSet("*"), Claims: map[string]any{},
	}
	switch person.Subject {
	case "anonymous":
	case "apikey":
		p.SubjectID += ":" + w.keyID
	default:
		p.SignedInUntil = new(startOfWorld + worldGoodS)
	}
	if person.Iat != nil {
		p.Claims["iat"] = *person.Iat
	}
	switch {
	case link == nil:
		return p
	case *link == "watch":
		return p.WithLink(&serverauth.Principal{
			SubjectID: "share:s1:viewer", Roles: serverauth.NewSet("viewer"), Scopes: serverauth.NewSet("session.read"),
			Claims: map[string]any{}, TunnelShare: true, LinkHash: w.tokens.ShareTokenHash,
		})
	}
	return p.WithLink(&serverauth.Principal{
		SubjectID: "share:s1:operator", Roles: serverauth.NewSet("admin"), Scopes: serverauth.NewSet("*"),
		Claims: map[string]any{}, AdminSessionScope: new("s1"), LinkHash: w.tokens.ControlTokenHash,
	})
}

// letIn is the visit of who, nil if they are not let in.
func (w *world) letIn(door, who string, link *string) *Visit {
	if link == nil && who == "nobody" {
		return nil // a server that asks for a sign-in knows nobody without a name
	}
	held := Held{Principal: w.principal(who, link)}
	switch door {
	case Terminal:
		role, onlyWatches := w.judge.Authz.BrowserRole(held.Principal, w.session, false)
		if role == "" {
			return nil
		}
		held.Role, held.Among = role, !onlyWatches
	case Reader:
		held.Among = w.judge.Authz.Reaches(held.Principal, w.session)
	}
	visit := &Visit{SessionID: "s1", Door: door}
	visit.LetIn(held)
	if end, err := w.judge.Judge(visit); err != nil || end != nil {
		return nil
	}
	return visit
}

func (w *world) change(visit *Visit, change corpusChange) {
	switch change.Links {
	case "revoked":
		w.tokens = nil
	case "rotated":
		w.tokens.ShareTokenHash, w.tokens.ControlTokenHash = tunnel.HashToken("a"), tunnel.HashToken("b")
	case "expired":
		w.tokens.ExpiresAt = w.now
	}
	switch change.APIKey {
	case "revoked":
		w.keys.Revoke(w.keyID)
	case "expired":
		key, _ := w.keys.Find(w.keyID)
		*key.ExpiresAt = w.now
	}
	if held := *visit.Held(); change.SignIn != "" && held.Principal.SignedInUntil != nil {
		p := *held.Principal
		p.SignedInUntil, held.Principal = &w.now, &p
		visit.LetIn(held)
	}
	if change.Viewers != "" {
		if _, err := w.judge.Authz.RevokeShareViewers("s1", w.now); err != nil {
			w.t.Fatal(err)
		}
	}
	for field, value := range change.Session {
		text := value.(string)
		switch field {
		case "visibility":
			w.session.Visibility = text
		case "owner":
			w.session.Owner = &text
		case "tenant_id":
			w.session.TenantID = &text
		default:
			w.t.Fatalf("no field %s", field)
		}
	}
	if change.Deleted {
		w.session = nil
	}
}

func TestOpenedAndJudgedCorpus(t *testing.T) {
	corpus := readCorpus(t)
	next, byID := 0, map[int]corpusOpen{}
	for _, row := range corpus.Opened {
		byID[row.ID] = row
	}
	// Everybody else is not let in.
	for _, session := range []string{"public", "of the operators", "private", "a viewer's own", "of no tenant"} {
		for _, door := range []string{Terminal, Console, Reader, Lease} {
			for who := range corpus.People {
				for _, link := range []*string{nil, new("watch"), new("drive")} {
					visit := newWorld(t, corpus, session, serverauth.NewAuthorizationService()).letIn(door, who, link)
					var row *corpusOpen
					for _, one := range corpus.Opened {
						if one.Session == session && one.Door == door && one.Who == who && reflect.DeepEqual(one.Link, link) {
							row = &one
						}
					}
					if (visit != nil) != (row != nil) {
						t.Errorf("%s, %s, %s, %v: let in %t", session, door, who, link, visit != nil)
						continue
					}
					if row == nil {
						continue
					}
					next++
					held := visit.Held()
					if row.Role != nil && held.Role != *row.Role || row.OnlyWatch != nil && held.Among == *row.OnlyWatch {
						t.Errorf("row %d: %+v", row.ID, held)
					}
				}
			}
		}
	}
	if next != len(corpus.Opened) || next < 400 {
		t.Errorf("%d of %d came", next, len(corpus.Opened))
	}
	if len(corpus.Judged) != len(corpus.Sessions)*len(corpus.Changes) || len(corpus.Judged) < 90 {
		t.Fatalf("%d were judged", len(corpus.Judged))
	}
	for _, row := range corpus.Judged {
		ended := map[int]corpusEnd{}
		for _, one := range row.Ended {
			ended[one.ID] = one.corpusEnd
		}
		for id, open := range byID {
			if open.Session != row.Session {
				continue
			}
			w := newWorld(t, corpus, open.Session, serverauth.NewAuthorizationService())
			visit := w.letIn(open.Door, open.Who, open.Link)
			w.change(visit, corpus.Changes[row.Change])
			end, err := w.judge.Judge(visit)
			want, ends := ended[id]
			if err != nil || (end != nil) != ends || ends && *said(end) != want {
				t.Errorf("%s, %s, %+v: %+v %v, want %+v", row.Session, row.Change, open, said(end), err, want)
			}
		}
	}
}

// engine is a policy engine that says yes to everything until told otherwise.
type engine struct {
	*httptest.Server
	mu        sync.Mutex
	answers   map[string]any
	otherwise any
}

var yes = map[string]any{"allow": true, "role": "operator"}

// newEngine starts an engine, and returns it with a guard that leads to it in memory.
func newEngine(t *testing.T) (*engine, *egress.Guard) {
	e := &engine{otherwise: yes}
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var asked struct{ Action string }
		body, _ := io.ReadAll(r.Body)
		if err := json.Unmarshal(body, &asked); err != nil {
			t.Error(err)
		}
		e.mu.Lock()
		defer e.mu.Unlock()
		answer, known := e.answers[asked.Action]
		if !known {
			answer = e.otherwise
		}
		if answer == nil {
			w.WriteHeader(http.StatusBadGateway) // away
			return
		}
		_ = json.NewEncoder(w).Encode(answer)
	})
	e.Server = httptest.NewServer(handler)
	t.Cleanup(e.Close)
	return e, inmemory.Webhook(t, handler)
}

func (e *engine) says(answers map[string]any, otherwise any) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.answers, e.otherwise = maps.Clone(answers), otherwise
}

func TestEngineCorpus(t *testing.T) {
	corpus := readCorpus(t)
	if len(corpus.Engine) < 1000 {
		t.Fatalf("%d rows", len(corpus.Engine))
	}
	asked, inMemory := newEngine(t)
	for i, row := range corpus.Engine {
		provider := serverauth.NewWebhookAuthorizationProvider(inmemory.URL, "", 10, inMemory)
		if i%100 == 0 { // over a real connection
			provider = serverauth.NewWebhookAuthorizationProvider(asked.URL, "", 10, nil)
		}
		asked.says(nil, yes)
		w := newWorld(t, corpus, "of the operators", serverauth.NewAuthorizationServiceWith(provider))
		visit := w.letIn(row.Open.Door, row.Open.Who, row.Open.Link)
		if visit == nil {
			t.Fatalf("row %d: not let in", i)
		}
		w.change(visit, corpus.Changes[row.Change])
		asked.says(row.Answers, row.Otherwise)
		end, err := w.judge.Judge(visit)
		var got any = said(end)
		if err != nil {
			got = "no answer"
		}
		if text, _ := json.Marshal(got); !sameJSON(t, text, row.End) {
			t.Errorf("row %d: %s, want %s: %+v", i, text, row.End, row)
		}
	}
}

func sameJSON(t *testing.T, one, other []byte) bool {
	t.Helper()
	var first, second any
	if json.Unmarshal(one, &first) != nil || json.Unmarshal(other, &second) != nil {
		t.Fatalf("%s or %s", one, other)
	}
	return reflect.DeepEqual(first, second)
}

func TestAgentsCorpus(t *testing.T) {
	corpus := readCorpus(t)
	judged := 0
	for _, row := range corpus.Agents {
		if row.CameWith != "tunnel" { // nobody watches the others
			continue
		}
		judged++
		w := newWorld(t, corpus, "private", serverauth.NewAuthorizationService())
		if row.Tokens == nil {
			w.tokens = nil
		} else {
			w.tokens.WorkerTokenHash = tunnel.HashToken(row.Tokens.Worker)
			w.tokens.ExpiresAt = startOfWorld // which ends nobody
		}
		agent := &Visit{SessionID: "s1", Door: Agent}
		agent.LetIn(Held{TokenHash: tunnel.HashToken("run")})
		end, err := w.judge.Judge(agent)
		if got := said(end); err != nil || (got != nil) != (row.As != nil) || got != nil && got.As != *row.As {
			t.Errorf("%s: %+v %v", row.Change, got, err)
		}
		if !math.IsInf(w.judge.goodForS(agent, agent.Held(), w.judge.Clock()), 1) {
			t.Errorf("%s: an agent's token ends", row.Change)
		}
	}
	if judged != 8 {
		t.Errorf("%d agents", judged)
	}
}

func TestExpiryDuringCheckCorpus(t *testing.T) {
	rows := readCorpus(t).ExpiryDuringCheck
	if len(rows) != 6 {
		t.Fatalf("got %d expiry cases, want 6", len(rows))
	}
	for _, row := range rows {
		h := newHouse()
		h.Judge.Clock = func() float64 { return row.Finished }
		p := bob()
		p.SignedInUntil = &row.Expires
		visit := h.Open("s1", Reader)
		visit.LetIn(Held{Principal: p})
		got := min(RecheckEvery.Seconds(), h.Judge.goodForS(visit, visit.Held(), row.Started))
		visit.Close()
		if got != row.Wait {
			t.Errorf("check %+v: got %gs", row, got)
		}
	}
}
