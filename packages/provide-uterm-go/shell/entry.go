//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"encoding/json"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ctrlmsg"
)

// tunnelSecret tells what a session's entry holds to open its tunnel with: tokens and
// invitations, as themselves or as digests. They are for the session, and for nobody who
// reads the entry; what a shell shows is recorded besides.
func tunnelSecret(field string) bool {
	switch field {
	case "worker_token", "worker_token_hash",
		"share_token", "share_token_hash", "share_invite_token", "share_invite_hash",
		"control_token", "control_token_hash", "control_invite_token", "control_invite_hash":
		return true
	}
	return false
}

// entryAsShown is a stored entry without its tunnel's secrets. Text that is no entry stays as
// it is. Port of session_entry.entry_as_shown.
func entryAsShown(raw string) string {
	var fields map[string]json.RawMessage
	if err := boundedjson.Unmarshal([]byte(raw), &fields); err != nil || fields == nil {
		return raw
	}
	decoder := json.NewDecoder(strings.NewReader(raw))
	decoder.UseNumber()
	return shown(decoder, tunnelSecret)
}

// shown writes the next value as Python's json does, close together and in the order it was
// written, without the fields of the outermost object that hidden names. The text is known
// to be JSON.
func shown(decoder *json.Decoder, hidden func(field string) bool) string {
	token, _ := decoder.Token()
	switch value := token.(type) {
	case json.Delim:
		if value == '[' {
			items := []string{}
			for decoder.More() {
				items = append(items, shown(decoder, nil))
			}
			_, _ = decoder.Token()
			return "[" + strings.Join(items, ",") + "]"
		}
		order, fields := []string{}, map[string]string{}
		for decoder.More() {
			field, _ := decoder.Token()
			name := field.(string)
			text := shown(decoder, nil)
			if hidden != nil && hidden(name) {
				continue
			}
			if _, again := fields[name]; !again {
				order = append(order, name)
			}
			fields[name] = quoted(name) + ":" + text
		}
		_, _ = decoder.Token()
		for i, name := range order {
			order[i] = fields[name]
		}
		return "{" + strings.Join(order, ",") + "}"
	case string:
		return quoted(value)
	}
	text, _ := ctrlmsg.CanonicalJSON(token)
	return text
}

func quoted(text string) string {
	var b strings.Builder
	audit.EncodeString(&b, text)
	return b.String()
}
