//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"fmt"
	"net/http"
	"regexp"
	"strconv"
	"strings"
)

// nameInCookie is the principal cookie's text for name, whatever characters a token
// has put in it: a cookie carries printable ASCII, the rest is percent-encoded. The
// percent sign is the escape, so it is encoded itself. Port of name_in_cookie.
func nameInCookie(name string) string {
	var text strings.Builder
	for _, char := range []byte(name) {
		if char < ' ' || char > '~' || char == '%' {
			fmt.Fprintf(&text, "%%%02X", char)
		} else {
			text.WriteByte(char)
		}
	}
	return text.String()
}

// bareCookie is what a cookie holds without quotes, plainInQuotes what stands for
// itself between them, as http.cookies of Python has it.
var (
	bareCookie    = regexp.MustCompile("^[A-Za-z0-9!#$%&'*+.^_`|~:-]*$")
	plainInQuotes = regexp.MustCompile("^[A-Za-z0-9!#$%&'*+.^_`|~: ()/<=>?@\\[\\]{}-]$")
	quotedPair    = regexp.MustCompile(`\\([0-3][0-7][0-7]|.)`)
)

// quotedCookie is value, printable ASCII, as a Set-Cookie header holds it. What
// net/http makes of it leaves out the characters that need an escape.
func quotedCookie(value string) string {
	if bareCookie.MatchString(value) {
		return value
	}
	text := []byte{'"'}
	for _, char := range []byte(value) {
		switch {
		case char == '"' || char == '\\':
			text = append(text, '\\', char)
		case plainInQuotes.Match([]byte{char}):
			text = append(text, char)
		default:
			text = fmt.Appendf(text, "\\%03o", char)
		}
	}
	return string(append(text, '"'))
}

// unquotedCookie is the value that text, from a Cookie header, holds.
func unquotedCookie(text string) string {
	if len(text) < 2 || text[0] != '"' || text[len(text)-1] != '"' {
		return text
	}
	return quotedPair.ReplaceAllStringFunc(text[1:len(text)-1], func(pair string) string {
		if len(pair) == 2 {
			return pair[1:]
		}
		char, _ := strconv.ParseUint(pair[1:], 8, 8)
		return string(rune(char))
	})
}

// cookiesOf returns the cookies that r carries, the last one of each name. net/http
// leaves out those with an escape in them.
func cookiesOf(r *http.Request) map[string]string {
	cookies := map[string]string{}
	for _, line := range r.Header.Values("Cookie") {
		for one := range strings.SplitSeq(line, ";") {
			name, value, named := strings.Cut(one, "=")
			if !named {
				name, value = "", one
			}
			if name, value = strings.TrimSpace(name), strings.TrimSpace(value); name != "" || value != "" {
				cookies[name] = unquotedCookie(value)
			}
		}
	}
	return cookies
}
