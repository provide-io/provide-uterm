//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package fanout

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// adminOf allows everything to everybody: who may send is not what these rows
// are about.
type adminOf struct{}

func (adminOf) IsGlobalAdmin(*serverauth.Principal) bool { return true }
func (adminOf) CanReadMember(context.Context, *serverauth.Principal, string) bool {
	return true
}

// ruleForAllButAdmins is an output policy.
type ruleForAllButAdmins []hub.RedactionRule

func (rules ruleForAllButAdmins) GetRedactionRules(_ context.Context, pc hub.PolicyContext) ([]hub.RedactionRule, error) {
	if *pc.Role == "admin" {
		return nil, nil
	}
	return rules, nil
}

// printing is a worker that answers any input with text.
type printing struct {
	h        *hub.TermHub
	id, text string
}

func (p *printing) SendText(ctx context.Context, _ string) error {
	_, err := p.h.AppendEventData(ctx, p.id, "term", map[string]any{"data": p.text})
	return err
}

// TestOutputPolicyCorpus replays fanout_golden.json: the sender of a command, the
// error pattern and the comparison between members see the same text of an
// answer, the one that the output policy lets the sender read.
func TestOutputPolicyCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/fanout_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Section struct {
			Rule  hub.RedactionRule
			Cases []struct {
				Name, Role string
				Group      struct {
					Mode                string
					StopOnFirstError    bool    `json:"stop_on_first_error"`
					ErrorPattern        string  `json:"error_pattern"`
					DivergenceThreshold float64 `json:"divergence_threshold"`
				}
				Outputs   map[string]string
				Divergent []string `json:"divergent_sessions"`
				Failed    []string `json:"failed_sessions"`
				Results   []struct {
					WorkerID    string  `json:"worker_id"`
					OutputDelta *string `json:"output_delta"`
					OK          bool
					Divergent   bool
				}
			}
		} `json:"output_policy"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Section.Cases) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Section.Cases), err)
	}
	for _, row := range corpus.Section.Cases {
		h := hub.NewTermHub(hub.TermHubConfig{
			EventBus: hub.NewEventBus(hub.EventBusOptions{}), OutputPolicyGate: ruleForAllButAdmins{corpus.Section.Rule},
		})
		var members []string
		for _, one := range row.Results {
			members = append(members, one.WorkerID)
			if _, err := h.RegisterWorker(t.Context(), one.WorkerID, &printing{h, one.WorkerID, row.Outputs[one.WorkerID]}); err != nil {
				t.Fatal(err)
			}
		}
		ctrl := NewController(h, Config{Authorizer: adminOf{}})
		group := newGroup(t, members, func(g *Group) {
			g.Mode, g.StopOnFirstError, g.ErrorPattern = row.Group.Mode, row.Group.StopOnFirstError, row.Group.ErrorPattern
			if row.Group.DivergenceThreshold != 0 {
				g.DivergenceThreshold = row.Group.DivergenceThreshold
			}
		})
		if _, err := ctrl.CreateGroup(group, "/bob"); err != nil {
			t.Fatal(err)
		}
		bob := &serverauth.Principal{SubjectID: "bob", Roles: serverauth.NewSet(row.Role)}
		got, err := ctrl.Send(t.Context(), group.GroupID, "id\r", bob, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		if !reflect.DeepEqual(got.DivergentSessions, row.Divergent) || !reflect.DeepEqual(got.FailedSessions, row.Failed) {
			t.Errorf("%s: divergent %v, failed %v", row.Name, got.DivergentSessions, got.FailedSessions)
		}
		for i, want := range row.Results {
			one := got.Results[i]
			if one.WorkerID != want.WorkerID || one.OK != want.OK || one.Divergent != want.Divergent ||
				!reflect.DeepEqual(one.OutputDelta, want.OutputDelta) {
				t.Errorf("%s: %+v with %q, want %+v", row.Name, one, derefStr(one.OutputDelta), want)
			}
		}
	}
}

// Nobody is shown what the policy could not be asked about.
func TestAnAnswerWithoutAPolicyIsWithheld(t *testing.T) {
	for _, mode := range []string{"parallel", "sequential"} {
		bus := hub.NewEventBus(hub.EventBusOptions{})
		h := newFakeHub(bus, "w1")
		h.onSend = func(id string) { waitAndEmitTerm(bus, id, "secret") }
		h.redact = func(string, *hub.Principal) (string, error) { return "", errors.New("no policy") }
		ctrl := newCtrl(h)
		if _, err := ctrl.CreateGroup(newGroup(t, []string{"w1"}, func(g *Group) { g.Mode = mode }), "/admin"); err != nil {
			t.Fatal(err)
		}
		got := mustSend(t, ctrl, "g1", "id\r", "admin", 0, 0)
		if one := got.Results[0]; one.OK || one.OutputDelta != nil || !reflect.DeepEqual(got.FailedSessions, []string{"w1"}) {
			t.Errorf("%s: %+v", mode, got)
		}
	}
}
