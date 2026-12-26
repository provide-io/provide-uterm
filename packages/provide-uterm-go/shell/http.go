//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"
)

// What the shell's commands ask of the web. Every request of `fetch`, `render`
// and `cast` is made here. Port of shell/_http.py.
const (
	userAgent = "provide-uterm/1.0"
	// fetchTimeout is the longest that `fetch` may take, redirects and all, and
	// mediaTimeout the longest that `render` and `cast` may take to get their file.
	fetchTimeout = 10 * time.Second
	mediaTimeout = 30 * time.Second
	// maxDownload is the longest picture or recording that is read, in bytes.
	maxDownload  = 32 << 20
	maxRedirects = 10
)

var methodRE = regexp.MustCompile("^[A-Z0-9!#$%&'*+.^_`|~-]+$")

// answer is what came back: at most as much of the body as was asked for.
type answer struct {
	status   int
	body     []byte
	more     bool // the body goes on after what was read
	location string
}

// allowed is the address that raw is, if the shell can ask it. It sees every
// address before that is asked, that of a redirect too. Where the shell may go
// beyond that is for whoever runs it: see [ConnectorConfig].Web.
func allowed(raw string) (*url.URL, error) {
	scheme, _, _ := strings.Cut(raw, ":")
	if scheme = strings.ToLower(scheme); scheme != "http" && scheme != "https" {
		return nil, errors.New("unsupported URL scheme (use http:// or https://)")
	}
	address, err := url.Parse(raw)
	if err != nil {
		return nil, noAddress(err)
	}
	if address.Hostname() == "" {
		return nil, errors.New("invalid URL: it names no host")
	}
	return address, nil
}

// noAddress is what url.Parse says of an address without the address itself: who
// typed the line knows it.
func noAddress(err error) error {
	return fmt.Errorf("invalid URL: %w", errors.Unwrap(err))
}

// request asks raw, and whatever it redirects to, for at most limit bytes.
func request(
	ctx context.Context, web http.RoundTripper, method, raw string, body *string, limit int64, timeout time.Duration,
) (answer, error) {
	if !methodRE.MatchString(method) {
		return answer{}, fmt.Errorf("invalid method: %s", method)
	}
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	for range maxRedirects + 1 {
		address, err := allowed(raw)
		if err != nil {
			return answer{}, err
		}
		got, err := send(ctx, web, method, address, body, limit)
		if errors.Is(err, context.DeadlineExceeded) {
			err = errors.New("timed out")
		}
		if err != nil {
			return answer{}, err
		}
		switch got.status {
		case http.StatusMovedPermanently, http.StatusFound, http.StatusSeeOther:
			if got.location != "" {
				body = nil
				if method != http.MethodHead {
					method = http.MethodGet
				}
			}
		case http.StatusTemporaryRedirect, http.StatusPermanentRedirect: // the same request again
		default:
			return got, nil
		}
		if got.location == "" {
			return got, nil
		}
		next, err := address.Parse(got.location)
		if err != nil {
			return answer{}, noAddress(err)
		}
		raw = next.String()
	}
	return answer{}, errors.New("too many redirects")
}

// send makes one request, and follows nothing.
func send(
	ctx context.Context, web http.RoundTripper, method string, address *url.URL, body *string, limit int64,
) (answer, error) {
	req := (&http.Request{Method: method, URL: address, Header: http.Header{"User-Agent": {userAgent}}}).WithContext(ctx)
	if body != nil {
		req.Body = io.NopCloser(strings.NewReader(*body))
		req.ContentLength = int64(len(*body))
	}
	resp, err := web.RoundTrip(req)
	if err != nil {
		return answer{}, err
	}
	defer func() { _ = resp.Body.Close() }()
	read, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil {
		return answer{}, err
	}
	got := answer{status: resp.StatusCode, body: read, location: resp.Header.Get("Location")}
	if got.more = int64(len(read)) > limit; got.more {
		got.body = read[:limit]
	}
	return got, nil
}

// download is the whole of a picture or a recording.
func download(ctx context.Context, web http.RoundTripper, raw string) ([]byte, error) {
	got, err := request(ctx, web, http.MethodGet, raw, nil, maxDownload, mediaTimeout)
	if err != nil {
		return nil, err
	}
	if got.status < 200 || got.status >= 300 {
		phrase := http.StatusText(got.status)
		if phrase != "" {
			phrase = ": " + phrase
		}
		return nil, fmt.Errorf("HTTP Error %d%s", got.status, phrase)
	}
	if got.more {
		return nil, fmt.Errorf("longer than %d MiB", maxDownload>>20)
	}
	return got.body, nil
}
