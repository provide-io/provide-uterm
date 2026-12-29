//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// browserFanoutSend handles a browser fanout_send frame. Port of the
// dispatch_browser_event fanout branch: it verifies the caller owns/can-access
// the group (get_group with the connection principal) and, on success,
// broadcasts to the group and writes a fanout_result control frame back. When
// the caller has no access, get_group returns nil and the handler silently does
// nothing (matching the Python bare `continue` — no response frame, socket
// stays live).
func (s *Server) browserFanoutSend(ctx context.Context, bc *browserConn, msg map[string]any) {
	p := bc.principal
	if p == nil {
		p = serverauth.AnonymousPrincipal()
	}
	// A gateway's pass is good for the session it names, not for a group.
	if p.Gateway != "" || !s.deps.Authz.IsAdmin(p) {
		s.writeFrame(ctx, bc, frames.MakeErrorFrame("global admin role required"))
		return
	}
	for _, field := range []string{"group_id", "data"} {
		if value, given := msg[field]; given {
			if _, isText := value.(string); !isText {
				s.writeFrame(ctx, bc, frames.MakeErrorFrame(field+" must be a string"))
				return
			}
		}
	}
	groupID, _ := msg["group_id"].(string)
	data, _ := msg["data"].(string)

	// Ownership / access check: nil == caller doesn't own or have access.
	group := s.fanout.GetGroup(groupID, identityOf(p))
	if group == nil {
		return
	}
	result, err := s.fanout.Send(ctx, groupID, data, p, nil, nil)
	if err != nil {
		s.writeFrame(ctx, bc, frames.MakeErrorFrame(err.Error()))
		return
	}
	s.recordFanoutSend(p, bc.sourceIP, data, result)
	frame := result.Map()
	frame["type"] = "fanout_result"
	// Strings, ints, bools and string slices only: the encode cannot fail.
	payload, _ := encodeControlMap(frame)
	_ = bc.SendText(ctx, payload)
}
