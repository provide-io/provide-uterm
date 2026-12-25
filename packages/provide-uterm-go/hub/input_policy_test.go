//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"
)

// The rows are what Python's CommandSplitter returns.
func TestSplitCommand(t *testing.T) {
	for _, row := range []struct {
		command string
		want    []string
	}{
		{"", nil},
		{" \n", nil},
		{"ls", []string{"ls"}},
		{" ls -l \n", []string{"ls -l"}},
		{"a;b", []string{"a", "b"}},
		{"a && b", []string{"a", "b"}},
		{"a || b", []string{"a", "b"}},
		{"a|b", []string{"a", "b"}},
		{"a & b", []string{"a & b"}},
		{"a&", []string{"a&"}},
		{"a|", []string{"a"}},
		{"a;;b", []string{"a", "b"}},
		{"a|||b", []string{"a", "b"}},
		{"a &&& b", []string{"a", "& b"}},
		{"; a ;", []string{"a"}},
		{"echo 'a;b' ; c", []string{"echo 'a;b'", "c"}},
		{`echo "a|b" | c`, []string{`echo "a|b"`, "c"}},
		{`echo "it's; fine"; c`, []string{`echo "it's; fine"`, "c"}},
		{`echo 'say "x'; c`, []string{`echo 'say "x'`, "c"}},
		{`a\;b`, []string{`a\;b`}},
		{`echo "\";" ; c`, []string{`echo "\";"`, "c"}},
		{`echo '\'; c`, []string{`echo '\'`, "c"}},
		{`a;\`, []string{"a", `\`}},
		{`a;b\`, []string{"a", `b\`}},
		{"é;ü", []string{"é", "ü"}},
	} {
		if got := SplitCommand(row.command); !reflect.DeepEqual(got, row.want) {
			t.Errorf("SplitCommand(%q) = %q, want %q", row.command, got, row.want)
		}
	}
}

// leasedHub is a hub with worker w, held under REST lease h1, whose input gate
// judges.
func leasedHub(t *testing.T, gate PolicyGate) (*TermHub, *WorkerTermState, *fakeWorkerWS) {
	t.Helper()
	h, clock := newTestHub(t, func(c *TermHubConfig) { c.PolicyGate = gate })
	h.maxBufferChars = 10
	worker := &fakeWorkerWS{}
	st := registerWorkerState(h, "w", worker)
	st.HijackSession = &HijackSession{HijackID: "h1", LeaseExpiresAt: clock.Monotonic() + 60}
	return h, st, worker
}

func admit(t *testing.T, h *TermHub, keys string) RESTInput {
	t.Helper()
	input, err := h.AdmitRESTInput(bg(), "w", "h1", newBrowserWS("caller"), keys)
	if err != nil {
		t.Fatal(err)
	}
	return input
}

// Without a policy nothing is kept back, complete line or not.
func TestAdmitRESTInputWithoutAPolicy(t *testing.T) {
	h, st, _ := leasedHub(t, nil)
	if input := admit(t, h, "l"); !input.Allowed() || input.Command != "l" || st.HijackSession.InputLine != "" {
		t.Fatalf("%+v, line %q", input, st.HijackSession.InputLine)
	}
}

func TestAdmitRESTInputRefusals(t *testing.T) {
	h, st, _ := leasedHub(t, &wordGate{})
	if input := admit(t, h, strings.Repeat("é", 10)); !input.Buffered {
		t.Errorf("ten characters: %+v", input)
	}
	if input := admit(t, h, "x"); input.Reason != RESTInputTooLong || st.HijackSession.InputLine != "" {
		t.Errorf("an eleventh: %+v, line %q", input, st.HijackSession.InputLine)
	}
	if input := admit(t, h, "ls\n"); !input.Allowed() || input.Command != "ls\n" {
		t.Errorf("after it: %+v", input)
	}
	h.Approvals.Add(&ApprovalRequest{ID: "first", Status: ApprovalPending, ExpiresAt: h.clock.Wall() + 60})
	if input := admit(t, h, "again\n"); input.Reason != RESTInputCollision || st.HijackSession.AwaitingApproval != "" {
		t.Errorf("held under an id that is taken: %+v, waiting for %q", input, st.HijackSession.AwaitingApproval)
	}
	st.HijackSession.HijackID = "h2"
	if input := admit(t, h, "ls\n"); input.Reason != RESTInputInvalidLease {
		t.Errorf("under another lease: %+v", input)
	}
	if input, err := h.AdmitRESTInput(bg(), "gone", "h1", nil, "ls\n"); err != nil || input.Reason != RESTInputInvalidLease {
		t.Errorf("a worker that is gone: %+v, %v", input, err)
	}
}

// endingGate allows what it is asked, or holds it, after calling end.
type endingGate struct {
	hold bool
	end  func()
}

func (g *endingGate) InterceptInput(context.Context, string, PolicyContext) (PolicyDecision, error) {
	g.end()
	if g.hold {
		return PolicyDecision{Action: "hold", TimeoutS: 60}, nil
	}
	return AllowDecision(), nil
}

// A lease can end while the policy thinks: what it says then is nobody's.
func TestAdmitRESTInputLeaseEndsWhileJudged(t *testing.T) {
	for _, row := range []struct {
		keys string
		hold bool
	}{{"l", false}, {"l", true}, {"ls\n", true}} {
		gate := &endingGate{hold: row.hold}
		h, st, _ := leasedHub(t, gate)
		gate.end = func() { st.HijackSession = nil }
		if input := admit(t, h, row.keys); input.Reason != RESTInputInvalidLease || len(h.Approvals.PendingApprovals()) != 0 {
			t.Errorf("%+v: %+v", row, input)
		}
	}
}

func TestAdmitRESTInputPolicyFails(t *testing.T) {
	h, _, _ := leasedHub(t, &wordGate{})
	for _, keys := range []string{"fail", "fail\n"} {
		if input, err := h.AdmitRESTInput(bg(), "w", "h1", nil, keys); err == nil || input.Allowed() {
			t.Errorf("%q: %+v, %v", keys, input, err)
		}
	}
	boom := errors.New("idp down")
	h.State.identityProvider = failingIdentity{boom}
	if _, err := h.AdmitRESTInput(bg(), "w", "h1", nil, "ls\n"); !errors.Is(err, boom) {
		t.Errorf("identity: %v", err)
	}
}

// A request that nobody answers in time lets its lease type again.
func TestHeldRESTInputExpires(t *testing.T) {
	h, st, worker := leasedHub(t, &wordGate{})
	browser := newBrowserWS("b")
	st.Browsers[browser] = "viewer"
	input := admit(t, h, "rm\n")
	held := h.Approvals.Get(input.RequestID)
	if held == nil || held.Command != "rm\n" || held.SubmitterID == "" || input.ExpiresAt != held.ExpiresAt {
		t.Fatalf("held %+v for %+v", held, input)
	}
	told := browser.payloads()
	if frame := decodeOneControl(t, told[len(told)-1]); frame["type"] != "approval_pending" || frame["request_id"] != held.ID {
		t.Errorf("the browser was told %v", frame)
	}
	if waiting := admit(t, h, "ls\n"); waiting.Reason != RESTInputWaiting {
		t.Errorf("meanwhile: %+v", waiting)
	}
	h.settleExpiredApproval(&ApprovalRequest{ID: "another", WorkerID: "w"})
	if st.HijackSession.AwaitingApproval != held.ID {
		t.Error("another request's end released it")
	}
	h.settleExpiredApproval(held)
	if after := admit(t, h, "ls\n"); !after.Allowed() || len(worker.payloads()) != 0 {
		t.Errorf("afterwards: %+v, sent %q", after, worker.payloads())
	}
}

// An approved command is typed under the lease it came from, or by nobody.
func TestApprovedRESTInput(t *testing.T) {
	for _, gone := range []bool{false, true} {
		h, st, worker := leasedHub(t, &wordGate{})
		id := admit(t, h, "rm\n").RequestID
		if gone {
			st.HijackSession.HijackID = "h2"
		}
		resolved, err := h.ResolveApproval(bg(), id, true, nil, nil)
		if !resolved || errors.Is(err, ErrApprovalOwnershipInvalid) != gone {
			t.Errorf("gone %v: %v, %v", gone, resolved, err)
		}
		if sent := worker.payloads(); (len(sent) == 0) != gone || (!gone && decodeTerminalData(t, sent[0]) != "rm\n") {
			t.Errorf("gone %v: sent %q", gone, sent)
		}
		if st.HijackSession.AwaitingApproval != "" {
			t.Errorf("gone %v: the lease still waits", gone)
		}
	}
}
