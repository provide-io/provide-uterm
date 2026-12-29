//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"errors"
	"fmt"
	"net/url"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// websocketConfigKeys mirrors WebSocketSessionConnector._VALID_CONFIG_KEYS.
var websocketConfigKeys = keySet("url", "input_mode", "hub_overlay", "block_private_connector_targets")

// newWebSocket builds a websocket connector over the WS transport. The url is
// required and must be ws:// or wss:// with a host, mirroring the Python
// connector's construction-time validation.
func newWebSocket(sessionID, displayName string, config map[string]any) (*transportConnector, error) {
	if err := validateKeys(config, "websocket", websocketConfigKeys); err != nil {
		return nil, err
	}
	if config["url"] == nil {
		return nil, errors.New("websocket connector requires connector_config.url")
	}
	raw := configStr(config, "url", "")
	parsed, err := url.Parse(raw)
	if err != nil {
		return nil, fmt.Errorf("websocket connector_config.url is invalid")
	}
	if parsed.Scheme != "ws" && parsed.Scheme != "wss" {
		return nil, fmt.Errorf("websocket connector_config.url scheme must be ws or wss")
	}
	if parsed.Hostname() == "" {
		return nil, fmt.Errorf("websocket connector_config.url must include a host")
	}
	inputMode := configStr(config, "input_mode", "open")

	// A text message is text and a binary one CP437, so the session is a stream of UTF-8.
	var c *transportConnector
	build := func() *termsession.TransportSession {
		return termsession.NewWSSession(raw, termsession.WSOptions{
			ReceiveEncoding: emulator.UTF8, TextFrames: transports.TextUTF8, BinaryAsUTF8: true, Received: c.received,
		})
	}
	c = newTransportConnector(sessionID, displayName, "websocket", []string{"url: " + egress.DisplayURL(raw)}, inputMode, build)
	c.countsItself = true
	return c, nil
}
