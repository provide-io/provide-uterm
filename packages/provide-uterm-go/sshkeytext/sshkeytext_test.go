//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshkeytext

import (
	"encoding/json"
	"maps"
	"os"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestSSHKeysCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "sshkeys_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Limits map[string]int
		Lines  []struct {
			Name, Line, Head, Repeat, Tail      string
			Times                               int
			KeyType                             string `json:"key_type"`
			Text, Fingerprint, Refused, Message string
		}
		Names []struct {
			Text  string
			Name  *string
			Shown string
		}
		Broken struct{ JSON string } `json:"broken_name"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Lines) < 94 || len(corpus.Names) < 35 {
		t.Fatalf("%d lines, %d names, %v", len(corpus.Lines), len(corpus.Names), err)
	}
	limits := map[string]int{
		"max_line_bytes": MaxLineBytes, "min_rsa_bits": MinRSABits, "max_rsa_bits": MaxRSABits, "max_name_chars": MaxNameChars,
	}
	if !maps.Equal(limits, corpus.Limits) {
		t.Errorf("the limits are %v, want %v", limits, corpus.Limits)
	}
	for _, row := range corpus.Lines {
		line := row.Line + row.Head + strings.Repeat(row.Repeat, row.Times) + row.Tail
		key, err := Parse(line)
		if row.Refused != "" {
			if err != (Error{row.Refused}) || err.Error() != row.Message {
				t.Errorf("%s: %#v, want %s", row.Name, err, row.Refused)
			}
			continue
		}
		if want := (PublicKey{row.KeyType, row.Text, row.Fingerprint}); err != nil || key != want {
			t.Errorf("%s: %v, %v, want %v", row.Name, key, err, want)
		}
	}
	for _, row := range corpus.Names {
		name, ok := CleanName(row.Text)
		if ok != (row.Name != nil) || ok && name != *row.Name {
			t.Errorf("%q: %q, %v", row.Text, name, ok)
		}
		if shown := WithoutControls(row.Text); shown != row.Shown {
			t.Errorf("%q is shown as %q, want %q", row.Text, shown, row.Shown)
		}
	}
	// Half of a character does not reach this: what reads a request refuses it before.
	if !controlchannel.HasLoneSurrogate(corpus.Broken.JSON) {
		t.Errorf("%s is a text", corpus.Broken.JSON)
	}
	if _, ok := CleanName("a\xff"); ok {
		t.Error("what is no UTF-8 names something")
	}
}

// What a key is cut short to is damaged, wherever that is.
func TestCutShort(t *testing.T) {
	for _, blob := range []string{"", "\x00", "\x00\x00\x00\x05abcd"} {
		if got := check("ssh-ed25519", []byte(blob)); got != "damaged" {
			t.Errorf("%q: %q", blob, got)
		}
	}
	if got := check("ecdsa-sha2-nistp256", []byte("\x00\x00\x00\x13ecdsa-sha2-nistp256")); got != "damaged" {
		t.Errorf("a type alone: %q", got)
	}
}
