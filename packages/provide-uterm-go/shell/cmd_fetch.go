//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"context"
	"fmt"
	"net/http"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// As much of an answer as is shown, and as much as is read for it.
const (
	shownChars = 800
	readBytes  = 4096
)

// cmdFetch issues an HTTP request and returns a formatted response preview.
// Port of commands/fetch.py:cmd_fetch (the js.fetch browser branch is dropped;
// Go always uses the net/http path).
func cmdFetch(ctx context.Context, web http.RoundTripper, arg string) Result {
	if arg == "" {
		return textResult(ErrorMsg("usage: fetch [-X METHOD] <url> [body]") + Prompt)
	}

	method := "GET"
	rest := arg
	if rest == "-X" || strings.HasPrefix(rest, "-X ") || strings.HasPrefix(rest, "-X\t") {
		parts := pySplit1(rest[2:])
		if len(parts) == 0 {
			return textResult(ErrorMsg("usage: fetch [-X METHOD] <url> [body]") + Prompt)
		}
		method = strings.ToUpper(parts[0])
		if len(parts) > 1 {
			rest = parts[1]
		} else {
			rest = ""
		}
	}

	urlBody := pySplit1(rest)
	url := ""
	if len(urlBody) > 0 {
		url = urlBody[0]
	}
	var body *string
	if len(urlBody) > 1 {
		body = &urlBody[1]
	}

	if url == "" {
		return textResult(ErrorMsg("usage: fetch [-X METHOD] <url> [body]") + Prompt)
	}

	got, err := request(ctx, web, method, url, body, readBytes, fetchTimeout)
	if err != nil {
		return textResult(ErrorMsg(err.Error()) + Prompt)
	}

	status := got.status
	runes := []rune(screen.DecodeUTF8(got.body))
	truncated := ""
	if len(runes) > shownChars {
		truncated = " …"
		runes = runes[:shownChars]
	}
	preview := strings.ReplaceAll(string(runes), "\n", "\r\n")
	color := Green
	if status >= 500 {
		color = Red
	} else if status >= 400 {
		color = Yellow
	}
	return textResult(fmt.Sprintf("%sHTTP %d%s\r\n%s%s\r\n", color, status, Reset, preview, truncated) + Prompt)
}
