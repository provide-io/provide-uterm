//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
)

// TestBodyLengthsCorpus replays the manager's rows of jsonnesting_golden § lengths.
func TestBodyLengthsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/jsonnesting_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Lengths []struct {
			App, Method, Path, Before, After string
			Bytes, Status                    int
			Declared                         bool
			Who                              *string
			Answer                           map[string]any
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	config := testManager(t, nil).Config
	config.StateFile = ""
	_, handler, err := CreateManagerApp(config, AppOptions{Getenv: func(name string) string {
		return map[string]string{config.AuthTokenEnvVar: "operator"}[name]
	}})
	if err != nil {
		t.Fatal(err)
	}
	web := httptest.NewServer(handler)
	defer web.Close()
	rows := 0
	for _, row := range corpus.Lengths {
		if row.App != "manager" {
			continue
		}
		rows++
		body := row.Before + strings.Repeat("a", row.Bytes-len(row.Before)-len(row.After)) + row.After
		request, _ := http.NewRequest(row.Method, web.URL+row.Path, io.MultiReader(strings.NewReader(body)))
		if row.Declared {
			request.ContentLength = int64(row.Bytes)
		}
		if row.Who != nil {
			request.Header.Set("Authorization", "Bearer operator")
		}
		answer, err := http.DefaultClient.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		said, _ := io.ReadAll(answer.Body)
		_ = answer.Body.Close()
		if answer.StatusCode != row.Status || row.Answer != nil && string(said) != `{"detail":"request body too large"}` {
			t.Errorf("%s %s, %d bytes, declared %v, who %v: %d %.200s, want %d",
				row.Method, row.Path, row.Bytes, row.Declared, row.Who != nil, answer.StatusCode, said, row.Status)
		}
	}
	if rows == 0 {
		t.Fatal("there are no rows of the manager")
	}
}
