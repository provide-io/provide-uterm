//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"context"

	mcpgo "github.com/mark3labs/mcp-go/v2/mcp"
	"github.com/mark3labs/mcp-go/v2/server"
)

func guiTools(c UtermClient, auth *AuthorizationContext) []server.ServerTool {
	return []server.ServerTool{
		guiHijackBeginTool(c, auth),
		guiHijackReleaseTool(c, auth),
		guiScreenshotTool(c, auth),
		guiClickTool(c, auth),
		guiTypeTool(c, auth),
		guiKeyTool(c, auth),
		guiDragTool(c, auth),
	}
}

func guiHijackBeginTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	return auth.tool("gui_hijack_begin", "Acquire a lease-based hijack session for GUI interactions.", []param{
		required("worker_id", text), optional("lease_s", integer, 90), optional("owner", text, "operator"),
	}, hijackBegin(c))
}

func guiHijackReleaseTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	return auth.tool("gui_hijack_release", "Release GUI hijack session.", []param{
		required("worker_id", text), required("hijack_id", text),
	}, hijackRelease(c))
}

func guiScreenshotTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		m, err := c.GUIScreenshot(ctx, workerID, hijackID)
		return resultFromObject(m, err)
	}
	return auth.tool("gui_screenshot", "Take a screenshot of the GUI.", []param{
		required("worker_id", text), required("hijack_id", text),
	}, fn)
}

func guiClickTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		x := int(req.GetFloat("x", 0))
		y := int(req.GetFloat("y", 0))
		btn := req.GetString("button", "left")
		m, err := c.GUIClick(ctx, workerID, hijackID, x, y, btn)
		return resultFromObject(m, err)
	}
	return auth.tool("gui_click", "Click on the GUI.", []param{
		required("worker_id", text), required("hijack_id", text), required("x", integer),
		required("y", integer), optional("button", text, "left"),
	}, fn)
}

func guiTypeTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		text := req.GetString("text", "")
		m, err := c.GUIType(ctx, workerID, hijackID, text)
		return resultFromObject(m, err)
	}
	return auth.tool("gui_type", "Type text on the GUI.", []param{
		required("worker_id", text), required("hijack_id", text), required("text", text),
	}, fn)
}

func guiKeyTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		keyName := req.GetString("key_name", "")
		m, err := c.GUIKey(ctx, workerID, hijackID, keyName)
		return resultFromObject(m, err)
	}
	return auth.tool("gui_key", "Send GUI key event.", []param{
		required("worker_id", text), required("hijack_id", text), required("key_name", text),
	}, fn)
}

func guiDragTool(c UtermClient, auth *AuthorizationContext) server.ServerTool {
	fn := func(ctx context.Context, req mcpgo.CallToolRequest) map[string]any {
		workerID := req.GetString("worker_id", "")
		hijackID := req.GetString("hijack_id", "")
		if r := rejectBadIDs(idPair{workerID, "worker_id"}, idPair{hijackID, "hijack_id"}); r != nil {
			return r
		}
		startX := int(req.GetFloat("start_x", 0))
		startY := int(req.GetFloat("start_y", 0))
		endX := int(req.GetFloat("end_x", 0))
		endY := int(req.GetFloat("end_y", 0))
		m, err := c.GUIDrag(ctx, workerID, hijackID, startX, startY, endX, endY)
		return resultFromObject(m, err)
	}
	return auth.tool("gui_drag", "Send GUI drag event.", []param{
		required("worker_id", text), required("hijack_id", text), required("start_x", integer),
		required("start_y", integer), required("end_x", integer), required("end_y", integer),
	}, fn)
}
