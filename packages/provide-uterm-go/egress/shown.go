//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"errors"
	"net/url"
	"strconv"
	"strings"
)

const urlMask = "***"

// DisplayURL returns a URL as viewers and logs may see it. The user info, query
// and fragment are where credentials live, so each is masked when present;
// scheme, host, port and path stay readable. One of which that cannot be said is
// masked whole: one that cannot be read, and one with an "@" after the host.
// There, a user name or a password with a "/", "?" or "#" in it ended the host
// early, and what looks like host, port and path is part of it. Port of shown_url.
func DisplayURL(raw string) string {
	parsed, err := url.Parse(raw)
	if err == nil && parsed.Port() != "" {
		_, err = strconv.ParseUint(parsed.Port(), 10, 16)
	}
	if err != nil || strings.Contains(parsed.EscapedPath()+parsed.RawQuery+parsed.EscapedFragment(), "@") {
		return urlMask
	}
	shown := ""
	if parsed.Scheme != "" {
		shown = parsed.Scheme + "://"
	}
	if parsed.User != nil {
		shown += urlMask + "@"
	}
	shown += parsed.Host + parsed.EscapedPath()
	if parsed.RawQuery != "" {
		shown += "?" + urlMask
	}
	if parsed.Fragment != "" {
		shown += "#" + urlMask
	}
	return shown
}

// ErrorText says what err says, without the URL that the errors of [net/url] and
// [net/http] quote: what could not be read in it may be its password. Port of
// _http.error_text.
func ErrorText(err error) string {
	text := err.Error()
	var quoting *url.Error
	if !errors.As(err, &quoting) {
		return text
	}
	cause := "invalid URL"
	if quoting.Op != "parse" {
		cause = quoting.Err.Error()
	}
	return strings.ReplaceAll(text, quoting.Error(), cause)
}
