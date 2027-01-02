//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"context"

	mcpgo "github.com/mark3labs/mcp-go/v2/mcp"
	"github.com/mark3labs/mcp-go/v2/server"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/client"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sanitizer"
)

// hijackTools registers the six hijack-lease tools plus the four server/worker
// control tools. Port of provide.uterm.ai.server_tools_hijack.

func hijackTools(c UtermClient, auth *AuthorizationContext) []server.ServerTool {
	return []server.ServerTool{
		hijackBeginTool(c, auth),
		hijackHeartbeatTool(c, auth),
		hijackReadTool(c, auth),
		hijackSendTool(c, auth),
		hijackStepTool(c, auth),
		hijackReleaseTool(c, auth),
		serverHealthTool(c, auth),
		sessionSetModeTool(c, auth),
		workerInputModeTool(c, auth),
		workerDisconnectTool(c, auth),
	}
}

func hijackBeginTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	return auth.tool("hijack_begin", "Acquire a lease-based hijack session for a running worker.", []param{
		required("worker_id", text), optional("lease_s", integer, 90), optional("owner", text, "operator"),
	}, hijackBegin(c))
}

// hijackBegin is the body hijack_begin and gui_hijack_begin share.
func hijackBegin(c UtermClient) toolFunc {
	return func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		if r := rejectBadID(workerID, "worker_id"); r != nil {
			return r
		}
		m, err := c.Acquire(ctx, workerID, client.AcquireOptions{
			Owner:  req.GetString("owner", "operator"),
			LeaseS: req.GetInt("lease_s", 90),
		})
		return resultFromObject(m, err)
	}
}

func hijackHeartbeatTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		m, err := c.Heartbeat(ctx, workerID, hijackID, req.GetInt("lease_s", 90))
		return resultFromObject(m, err)
	}
	return auth.tool("hijack_heartbeat", "Extend a hijack lease.", []param{
		required("worker_id", text), required("hijack_id", text), optional("lease_s", integer, 90),
	}, fn)
}

func hijackReadTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		mode := req.GetString("mode", "snapshot")
		output := req.GetString("output", "text")
		var (
			m   map[string]any
			err error
		)
		if mode == "events" {
			m, err = c.Events(ctx, workerID, hijackID, client.EventsOptions{
				AfterSeq: req.GetInt("after_seq", 0),
				Limit:    req.GetInt("limit", 200),
			})
		} else {
			m, err = c.Snapshot(ctx, workerID, hijackID, req.GetInt("wait_ms", 1500))
		}
		result := resultFromObject(m, err)
		if err == nil && mode != "events" {
			if snap, ok := result["snapshot"].(map[string]any); ok && len(snap) > 0 {
				result["snapshot"] = cleanSnapshot(snap, output, optInt(req, "tail_lines"))
			}
		}
		return result
	}
	return auth.tool("hijack_read", "Read snapshot or events from an active hijack session.\n\nParameters\n----------\nmode:\n  "+
		"  ``\"snapshot\"`` for current terminal state,\n    ``\"events\"`` for event log.\noutput:\n "+
		"   ``\"text\"`` — plain text, ANSI stripped (default).\n    ``\"rendered\"`` — visual grid "+
		"with layout metadata.\n    ``\"raw\"`` — full fidelity, ANSI intact.\nwait_ms:\n    "+
		"Snapshot polling timeout (snapshot mode only).\nafter_seq:\n    Return events after "+
		"this sequence number (events mode only).\nlimit:\n    Max events to return (events mode "+
		"only).\ntail_lines:\n    When set, trim the screen text to the last N lines.\n    Useful "+
		"for reducing context when only recent output matters.\n", []param{
		required("worker_id", text), required("hijack_id", text), optional("mode", text, "snapshot"),
		optional("output", text, "text"), optional("wait_ms", integer, 1500),
		optional("after_seq", integer, 0), optional("limit", integer, 200), nullable("tail_lines", integer),
	}, fn)
}

func hijackSendTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		expectRegex := optString(req, "expect_regex")
		if r := rejectBadPattern(expectRegex); r != nil {
			return r
		}
		m, err := c.Send(ctx, workerID, hijackID, client.SendOptions{
			Keys:           sanitizer.PrepareKeystrokes(req.GetString("keys", ""), MaxKeystrokeBytes),
			ExpectPromptID: deref(optString(req, "expect_prompt_id")),
			ExpectRegex:    deref(expectRegex),
			TimeoutMS:      req.GetInt("timeout_ms", 2000),
			PollIntervalMS: req.GetInt("poll_interval_ms", 120),
		})
		return sendResult(m, err)
	}
	return auth.tool("hijack_send", "Send input to a hijacked worker, optionally guarded by prompt/regex.\n\n``success`` "+
		"means the keys were typed. Keys that are held for approval or\nkept until the line is "+
		"complete are not, and ``status`` and ``message``\nsay so.\n", []param{
		required("worker_id", text), required("hijack_id", text), required("keys", text),
		nullable("expect_prompt_id", text), nullable("expect_regex", text),
		optional("timeout_ms", integer, 2000), optional("poll_interval_ms", integer, 120),
	}, fn)
}

func hijackStepTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		m, err := c.Step(ctx, workerID, hijackID)
		return resultFromObject(m, err)
	}
	return auth.tool("hijack_step", "Single-step a hijacked worker loop.", []param{
		required("worker_id", text), required("hijack_id", text),
	}, fn)
}

func hijackReleaseTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	return auth.tool("hijack_release", "Release hijack session and resume worker automation.", []param{
		required("worker_id", text), required("hijack_id", text),
	}, hijackRelease(c))
}

// hijackRelease is the body hijack_release and gui_hijack_release share.
func hijackRelease(c UtermClient) toolFunc {
	return func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		m, err := c.Release(ctx, workerID, hijackID)
		return resultFromObject(m, err)
	}
}

func serverHealthTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, _ mcpgo.CallToolRequest) map[string]any {
		m, err := c.Health(ctx)
		return resultFromObject(m, err)
	}
	return auth.tool("server_health", "Health check the provide-uterm server.", nil, fn)
}

func sessionSetModeTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		m, err := c.SetSessionMode(ctx, sessionID, req.GetString("mode", ""))
		return resultFromObject(m, err)
	}
	return auth.tool("session_set_mode", "Set session input mode (hijack/open).", []param{
		required("session_id", text), required("mode", text),
	}, fn)
}

func workerInputModeTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		if r := rejectBadID(workerID, "worker_id"); r != nil {
			return r
		}
		m, err := c.SetInputMode(ctx, workerID, req.GetString("mode", ""))
		return resultFromObject(m, err)
	}
	return auth.tool("worker_input_mode", "Set worker input mode directly (hijack/open).", []param{
		required("worker_id", text), required("mode", text),
	}, fn)
}

func workerDisconnectTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		if r := rejectBadID(workerID, "worker_id"); r != nil {
			return r
		}
		m, err := c.DisconnectWorker(ctx, workerID)
		return resultFromObject(m, err)
	}
	return auth.tool("worker_disconnect", "Disconnect a worker WebSocket.", []param{
		required("worker_id", text),
	}, fn)
}
