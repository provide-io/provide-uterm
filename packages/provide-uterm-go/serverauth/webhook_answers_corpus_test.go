//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"net/http"
	"os"
	"testing"
)

// webhookAnswers decodes webhookanswers_golden.json, recorded from the reference by
// packages/provide-uterm-ts/testdata/gen_webhookanswers_golden.py.
func webhookAnswers(t *testing.T, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/webhookanswers_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, into); err != nil {
		t.Fatal(err)
	}
}

// An answer lets one caller in, however its signature is spelt, and for as long as
// it verifies.
func TestAnAnswerLetsOneCallerInCorpus(t *testing.T) {
	var corpus struct {
		Secret string
		Rows   []struct {
			Name  string
			Steps []struct {
				At                            float64
				Body                          string
				Signature, Timestamp, Subject *string
			}
		} `json:"idp_replay"`
	}
	webhookAnswers(t, &corpus)
	if len(corpus.Rows) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Rows {
		idp := newIDP(t, "", WebhookIDPOptions{Secret: corpus.Secret}, 0)
		for i, step := range row.Steps {
			idp.now = func() float64 { return step.At }
			sent := http.Header{}
			for name, value := range map[string]*string{"X-Uterm-Signature": step.Signature, "X-Uterm-Timestamp": step.Timestamp} {
				if value != nil {
					sent.Set(name, *value)
				}
			}
			subject := ""
			if data, err := idp.verifyResponse([]byte(step.Body), sent, ""); err == nil {
				subject = data["subject_id"].(string)
			}
			if want := step.Subject; (want == nil && subject != "") || (want != nil && subject != *want) {
				t.Errorf("%s: step %d lets %q in", row.Name, i+1, subject)
			}
		}
	}
}
