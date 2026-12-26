//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"os"
	"testing"
)

// shownBy is whoever presents a resume token, as the corpus names them.
type shownBy struct {
	Subject              *string
	Issuer, Tenant, Link *string
}

func (s shownBy) holder() string {
	p := &Principal{SubjectID: "anonymous", TenantID: s.Tenant, Claims: map[string]any{}}
	if s.Subject != nil {
		p.SubjectID = *s.Subject
	}
	if s.Issuer != nil {
		p.Claims["iss"] = *s.Issuer
	}
	if s.Link != nil {
		p = p.WithLink(&Principal{SubjectID: "share:s1:operator", LinkHash: *s.Link})
	}
	return p.Holder()
}

// TestHolderCorpus replays the holders of resumerights_golden.json, recorded from the
// reference: who is the same as the one that a token was given to.
func TestHolderCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/resumerights_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Holders []struct {
			Had, Shows json.RawMessage
			Same       bool
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Holders) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Holders), err)
	}
	for _, row := range corpus.Holders {
		var had, shows shownBy
		if err := json.Unmarshal(row.Had, &had); err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal(row.Shows, &shows); err != nil {
			t.Fatal(err)
		}
		if same := had.holder() == shows.holder(); same != row.Same {
			t.Errorf("%s shows what %s had: the same %t, want %t", row.Shows, row.Had, same, row.Same)
		}
	}
}
