//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// What a config file's errors say ends up in a log, so none quotes a value:
// it may be a secret, or stand on the line of one.
func TestLoadErrorsQuoteNoValue(t *testing.T) {
	const secret = "hunter2xyzzy" // pragma: allowlist secret
	rows := map[string]string{
		"unterminated":       "worker_bearer_token = \"" + secret,
		"unterminated quote": "worker_bearer_token = '" + secret,
		"unquoted":           "worker_bearer_token = " + secret,
		"trailing text":      `worker_bearer_token = "x" ` + secret,
		"quote inside":       `worker_bearer_token = "x"` + secret + `"`,
		"bad escape":         `worker_bearer_token = "\q` + secret + `"`,
		"bad line before":    "mode = = \"jwt\"\nworker_bearer_token = \"" + secret + "\"",
		"bad line after":     "worker_bearer_token = \"" + secret + "\"\nmode = = \"jwt\"",
		"open string before": "mode = \"jwt\nworker_bearer_token = \"" + secret + "\"",
		"multi line":         "worker_bearer_token = \"\"\"" + secret,
		"given twice":        "worker_bearer_token = \"a\"\nworker_bearer_token = \"" + secret + "\"",
		"no equals":          "worker_bearer_token \"" + secret + "\"",
		"no key":             "= \"" + secret + "\"",
		"key is the secret":  secret + " \"\"",
		"unknown key":        "worker_bearer_tokn = \"" + secret + "\"",
		"in a list":          "worker_bearer_token = [\"" + secret + "\"]",
		"in a table":         "worker_bearer_token = {a = \"" + secret + "\"}",
		"for a number":       "clock_skew_seconds = \"" + secret + "\"",
		"for a flag":         "delegate_roles = \"" + secret + "\"",
		"for a list":         "jwt_algorithms = \"" + secret + "\"",
		"number":             "worker_bearer_token = 8675309421",
		"huge number":        "clock_skew_seconds = 86753094218675309421",
		"float":              "worker_bearer_token = 8675309421.5",
		"for the section":    "", // see below
	}
	for name, lines := range rows {
		text := "[auth]\n" + lines + "\n"
		if name == "for the section" {
			text = "auth = \"" + secret + "\"\n"
		}
		path := filepath.Join(t.TempDir(), "server.toml")
		if err := os.WriteFile(path, []byte(text), 0o600); err != nil {
			t.Fatal(err)
		}
		_, err := LoadServerConfig(path)
		if err == nil {
			t.Errorf("%s: accepted", name)
			continue
		}
		for _, form := range []string{"%v", "%+v", "%#v"} {
			said := fmt.Sprintf(form, err)
			for _, value := range []string{secret, secret[:6], "8675309421", "'h'"} {
				if strings.Contains(said, value) {
					t.Errorf("%s (%s): the error quotes %s: %s", name, form, value, said)
				}
			}
		}
	}
}

// A syntax error says where it is, which is how to find it without the line.
func TestSyntaxErrorsNameTheirPlace(t *testing.T) {
	path := filepath.Join(t.TempDir(), "server.toml")
	if err := os.WriteFile(path, []byte("[auth]\nmode = jwt\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	_, err := LoadServerConfig(path)
	if want := "toml: unexpected character at start of value (line 2, column 8)"; err == nil || err.Error() != want {
		t.Errorf("%v, want %s", err, want)
	}
}
