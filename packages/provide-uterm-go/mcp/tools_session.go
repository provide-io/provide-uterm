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
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// sessionTools registers session management, real-time event subscription,
// fan-out, and annotation tools. Port of provide.uterm.ai.server_tools_session.

func sessionTools(c UtermClient, auth *AuthorizationContext) []server.ServerTool {
	return []server.ServerTool{
		sessionListTool(c, auth),
		sessionStatusTool(c, auth),
		sessionReadTool(c, auth),
		sessionConnectTool(c, auth),
		sessionDisconnectTool(c, auth),
		sessionCreateTool(c, auth),
		sessionWatchTool(c, auth),
		sessionSubscribeTool(c, auth),
		fanoutGroupCreateTool(c, auth),
		fanoutSendTool(c, auth),
		sessionAnnotateTool(c, auth),
	}
}

// clampInt clamps v to [lo, hi].
func clampInt(v, lo, hi int) int {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}

// clampFloat clamps v to [lo, hi].
func clampFloat(v, lo, hi float64) float64 {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}

func sessionListTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, _ mcpgo.CallToolRequest) map[string]any {
		v, err := c.ListSessions(ctx)
		return resultFromAny(v, err)
	}
	return auth.tool("session_list", "List all sessions with status.", nil, fn)
}

func sessionStatusTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		m, err := c.GetSession(ctx, sessionID)
		return resultFromObject(m, err)
	}
	return auth.tool("session_status", "Get a single session's details.", []param{
		required("session_id", text),
	}, fn)
}

func sessionReadTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		v, err := c.SessionSnapshot(ctx, sessionID)
		if snap, ok := v.(map[string]any); ok && err == nil {
			v = cleanSnapshot(snap, req.GetString("output", "text"), optInt(req, "tail_lines"))
		}
		return resultFromAny(v, err)
	}
	return auth.tool("session_read", "Get terminal snapshot for a session.\n\nThe snapshot's fields are the result's own, "+
		"beside ``success``. A\nsession that has shown nothing yet has ``data`` null "+
		"instead.\n\nParameters\n----------\noutput:\n    ``\"text\"`` — plain text, ANSI stripped "+
		"(default).\n    ``\"rendered\"`` — visual grid with layout metadata.\n    ``\"raw\"`` — "+
		"full fidelity, ANSI intact.\ntail_lines:\n    When set, trim the screen text to the "+
		"last N lines.\n", []param{
		required("session_id", text), optional("output", text, "text"), nullable("tail_lines", integer),
	}, fn)
}

func sessionConnectTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		m, err := c.ConnectSession(ctx, sessionID)
		return resultFromObject(m, err)
	}
	return auth.tool("session_connect", "Start/connect a session.", []param{
		required("session_id", text),
	}, fn)
}

func sessionDisconnectTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		m, err := c.DisconnectSession(ctx, sessionID)
		return resultFromObject(m, err)
	}
	return auth.tool("session_disconnect", "Stop/disconnect a session.", []param{
		required("session_id", text),
	}, fn)
}

func sessionCreateTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		connectorType := req.GetString("connector_type", "")
		host := optString(req, "host")
		urlArg := optString(req, "url")
		port := optInt(req, "port")
		if r := validateSessionCreateConfig(connectorType, urlArg, port, host); r != nil {
			return r
		}
		config := map[string]any{}
		if host != nil {
			config["host"] = *host
		}
		if port != nil {
			config["port"] = *port
		}
		if urlArg != nil {
			config["url"] = *urlArg
		}
		if username := optString(req, "username"); username != nil {
			config["username"] = *username
		}
		if password := optString(req, "password"); password != nil {
			config["password"] = *password
		}
		if inputMode := optString(req, "input_mode"); inputMode != nil {
			config["input_mode"] = *inputMode
		}
		m, err := c.QuickConnect(ctx, connectorType, client.QuickConnectOptions{
			DisplayName: deref(optString(req, "display_name")),
			Config:      config,
		})
		return resultFromObject(m, err)
	}
	return auth.tool("session_create", "Create an ephemeral session via quick-connect.", []param{
		required("connector_type", text), nullable("display_name", text), nullable("host", text),
		nullable("port", integer), nullable("url", text), nullable("username", text),
		nullable("password", text), nullable("input_mode", text),
	}, fn)
}

func sessionWatchTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		pattern := optString(req, "pattern")
		if r := rejectBadPattern(pattern); r != nil {
			return r
		}
		timeoutMS := int(clampFloat(req.GetFloat("timeout_s", 10.0), 0.1, MaxWatchS) * 1000)
		v, err := c.WatchSessionEvents(ctx, sessionID, client.WatchOptions{
			EventTypes: deref(optString(req, "event_types")),
			Pattern:    deref(pattern),
			TimeoutMS:  timeoutMS,
			MaxEvents:  clampInt(req.GetInt("max_events", 50), 1, 50),
		})
		return resultFromAny(v, err)
	}
	return auth.tool("session_watch", "Watch a session for events in real time.\n\nSubscribes to the session event stream and "+
		"returns events as they arrive.\nWhen the server's EventBus is not configured, returns "+
		"recent events from\nthe ring buffer instead (graceful "+
		"fallback).\n\nParameters\n----------\nevent_types:\n    Comma-separated list of event "+
		"types to filter on\n    (e.g. ``\"snapshot,input_send\"``).  Omit to receive all "+
		"types.\npattern:\n    Regex applied to ``snapshot`` event ``data.screen`` text.\n    "+
		"Only matching snapshots are returned.\ntimeout_s:\n    How long to wait for events "+
		"before returning (clamped to 30 s).\nmax_events:\n    Maximum events to collect before "+
		"returning early (clamped to\n    1-50).\n", []param{
		required("session_id", text), nullable("event_types", text), nullable("pattern", text),
		optional("timeout_s", number, 10.0), optional("max_events", integer, 50),
	}, fn)
}

func sessionSubscribeTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		pattern := optString(req, "pattern")
		compiled, rejection := compiledPatternOrRejection(pattern)
		if rejection != nil {
			return rejection
		}
		durationMS := int(clampFloat(req.GetFloat("duration_s", 30.0), 1.0, MaxWatchS) * 1000)
		v, err := c.WatchSessionEvents(ctx, sessionID, client.WatchOptions{
			EventTypes: deref(optString(req, "event_types")),
			Pattern:    deref(pattern),
			TimeoutMS:  durationMS,
			MaxEvents:  clampInt(req.GetInt("max_events", 200), 1, MaxWatchEvents),
		})
		result := resultFromAny(v, err)
		matched := false
		if compiled != nil && err == nil {
			if events, ok := result["events"].([]any); ok {
				for _, ev := range events {
					evMap, isMap := ev.(map[string]any)
					if !isMap {
						continue
					}
					if compiled.MatchString(eventScreen(evMap)) {
						matched = true
						break
					}
				}
			}
		}
		result["matched_pattern"] = matched
		return result
	}
	return auth.tool("session_subscribe", "Session subscription for agent loops.\n\nLike ``session_watch``, but it waits as long "+
		"and collects as much as\nthe server allows by default, and says whether *pattern* "+
		"fired — for\nexample, to wait for a shell prompt before sending the next command.\nCall "+
		"it again to keep waiting.\n\nReturns when *max_events* events have been collected, the "+
		"*pattern*\nfires at least once, or *duration_s* elapses — whichever comes "+
		"first.\n\nParameters\n----------\nevent_types:\n    Comma-separated list of event types to "+
		"filter on\n    (e.g. ``\"snapshot\"``).  Omit to receive all types.\npattern:\n    Regex "+
		"applied to ``snapshot`` event ``data.screen`` text.\n    Only matching snapshots are "+
		"returned.  When this fires,\n    ``matched_pattern`` will be ``True`` in the "+
		"response.\nduration_s:\n    How long to subscribe before returning (clamped to 1-30 "+
		"s).\nmax_events:\n    Maximum events to collect before returning early (clamped to\n    "+
		"1-200).\n", []param{
		required("session_id", text), nullable("event_types", text), nullable("pattern", text),
		optional("duration_s", number, 30.0), optional("max_events", integer, 200),
	}, fn)
}

// eventScreen extracts the screen text from an event's "data" payload, matching
// the Python enrichment loop (payload.get("screen", ""), stringified).
func eventScreen(ev map[string]any) string {
	payload, ok := ev["data"].(map[string]any)
	if !ok {
		return ""
	}
	value, given := payload["screen"]
	if !given {
		return ""
	}
	return screen.PyStr(value)
}

func fanoutGroupCreateTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionIDs := req.GetStringSlice("session_ids", nil)
		v, err := c.Post(ctx, "/api/fanout/groups", map[string]any{
			"name":       req.GetString("name", "fleet"),
			"worker_ids": sessionIDs,
			"mode":       req.GetString("mode", "parallel"),
		})
		return resultFromAny(v, err)
	}
	return auth.tool("fanout_group_create", "Create a fan-out group to broadcast input to multiple sessions simultaneously.", []param{
		required("session_ids", textList), optional("name", text, "fleet"),
		optional("mode", text, "parallel"),
	}, fn)
}

func fanoutSendTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		groupID := req.GetString("group_id", "")
		if r := rejectBadID(groupID, "group_id"); r != nil {
			return r
		}
		v, err := c.Post(ctx, "/api/fanout/groups/"+groupID+"/send", map[string]any{
			"data":            req.GetString("data", ""),
			"quiesce_ms":      req.GetInt("quiesce_ms", 500),
			"max_response_ms": req.GetInt("max_response_ms", 10000),
		})
		return resultFromAny(v, err)
	}
	return auth.tool("fanout_send", "Broadcast input to all sessions in a fan-out group and return per-session results "+
		"with divergence detection.", []param{
		required("group_id", text), required("data", text), optional("quiesce_ms", integer, 500),
		optional("max_response_ms", integer, 10000),
	}, fn)
}

func sessionAnnotateTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		sessionID := req.GetString("session_id", "")
		if r := rejectBadID(sessionID, "session_id"); r != nil {
			return r
		}
		v, err := c.Post(ctx, "/api/sessions/"+sessionID+"/annotate", map[string]any{
			"label":       req.GetString("label", ""),
			"description": req.GetString("description", ""),
			"severity":    req.GetString("severity", "info"),
		})
		return resultFromAny(v, err)
	}
	return auth.tool("session_annotate", "Add an annotation to a session's recording timeline. Use this to mark important "+
		"moments.", []param{
		required("session_id", text), required("label", text), optional("description", text, ""),
		optional("severity", text, "info"),
	}, fn)
}
