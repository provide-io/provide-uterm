//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package lineeditor

import (
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestLineEditorCorpus replays line_editor_golden: what each key does to a line.
func TestLineEditorCorpus(t *testing.T) {
	var corpus struct {
		Cases []struct {
			Name         string
			MaxLength    int  `json:"max_length"`
			PasswordMode bool `json:"password_mode"`
			Steps        []struct {
				Char, Emitted, Buffer string
				Line                  *string
				Cursor                int
			}
		}
		SilentMode struct {
			Buffer string
			Cursor int
		} `json:"silent_mode"`
	}
	sharedcorpus.Read(t, "line_editor", &corpus)
	for _, row := range corpus.Cases {
		var written strings.Builder
		editor := New(row.MaxLength, row.PasswordMode, func(text string) error {
			written.WriteString(text)
			return nil
		})
		for _, step := range row.Steps {
			written.Reset()
			var got *string
			if line, done, err := editor.ProcessChar([]rune(step.Char)[0]); err != nil {
				t.Fatal(err)
			} else if done {
				got = &line
			}
			sharedcorpus.Same(t, row.Name, []any{written.String(), got, editor.Buffer(), editor.cursorPos},
				[]any{step.Emitted, step.Line, step.Buffer, step.Cursor})
		}
	}
	silent := New(80, false, nil)
	for _, ch := range "abc\x7f" {
		if _, _, err := silent.ProcessChar(ch); err != nil {
			t.Fatal(err)
		}
	}
	sharedcorpus.Same(t, "silent_mode", []any{silent.Buffer(), silent.cursorPos}, []any{corpus.SilentMode.Buffer, corpus.SilentMode.Cursor})
}
