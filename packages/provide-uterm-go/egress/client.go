//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"strings"
	"time"
)

// DialFunc opens one connection, as [net.Dialer.DialContext] does.
type DialFunc func(ctx context.Context, network, address string) (net.Conn, error)

type routeKey struct{}

// Via returns req addressed to its URL's host, in lower case, over route. A
// client of [Guard.Client] sends a request without a route nowhere.
func Via(req *http.Request, route Route) *http.Request {
	req = req.Clone(context.WithValue(req.Context(), routeKey{}, route))
	req.URL.Host = strings.ToLower(req.URL.Host)
	req.Host = req.URL.Host
	return req
}

// Client returns a client for requests that name their route ([Via]). Only the
// socket goes to the route's addresses, or to the guard's proxy: the Host
// header, the TLS server name and the certificate check stay those of the URL.
// No proxy from the environment is used, for it would resolve the name itself,
// no redirect is followed, for nobody has checked where it leads, and no
// connection is kept for a request whose route may differ. Port of
// _http.async_client.
func (g *Guard) Client(timeout time.Duration) *http.Client {
	dial := g.Dial
	if dial == nil {
		dial = (&net.Dialer{}).DialContext
	}
	return &http.Client{
		Timeout: timeout,
		Transport: &http.Transport{
			DisableKeepAlives: true,
			TLSClientConfig:   g.TLS,
			Proxy: func(req *http.Request) (*url.URL, error) {
				if route, _ := req.Context().Value(routeKey{}).(Route); route.viaProxy {
					return g.Proxy, nil
				}
				return nil, nil
			},
			DialContext: func(ctx context.Context, network, hostPort string) (net.Conn, error) {
				route, _ := ctx.Value(routeKey{}).(Route)
				if route.viaProxy {
					route.Addresses = g.proxyAddresses(ctx)
				}
				// A share of the time each, so an address that never answers
				// leaves some for the next.
				share := timeout / time.Duration(max(len(route.Addresses), 1))
				return DialFirst(ctx, dial, network, hostPort, route.Addresses, share)
			},
		},
		CheckRedirect: takeRedirect,
	}
}

// NamedClient returns a client for a server that somebody named, to which a request
// may bring a token. It takes a redirect for the answer: the token is for no other.
// A nil transport is the default one.
func NamedClient(transport http.RoundTripper) *http.Client {
	return &http.Client{Transport: transport, CheckRedirect: takeRedirect}
}

func takeRedirect(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }

// WebhookClient calls the webhooks an operator configures.
type WebhookClient struct {
	guard   *Guard
	timeout time.Duration
	client  *http.Client
}

// WebhookClient returns a client whose timeout bounds one exchange. The DNS
// lookup before it has a limit of its own. A nil guard is one with the defaults.
func (g *Guard) WebhookClient(timeout time.Duration) *WebhookClient {
	if g == nil {
		g = NewGuard(nil, nil)
	}
	return &WebhookClient{guard: g, timeout: timeout, client: g.Client(timeout)}
}

// Do sends req to an address the guard allows, or returns a [BlockedError].
func (c *WebhookClient) Do(req *http.Request) (*http.Response, error) {
	route, err := c.guard.WebhookRoute(req.Context(), req.URL.String())
	if err != nil {
		return nil, err
	}
	return c.client.Do(Via(req, route))
}

// MaxAnswerBytes is the longest answer that [WebhookClient.Exchange] reads.
const MaxAnswerBytes = 1 << 20

// Answer is all that a webhook answered.
type Answer struct {
	Status int
	Header http.Header
	Body   []byte
}

// Exchange sends req as Do does and returns all of the answer.
// The timeout covers all of it, from the name lookup to the last byte. An answer
// longer than [MaxAnswerBytes] is an error, and so is a compressed one, which
// could be short and still fill the memory. Port of _http.send_checked.
func (c *WebhookClient) Exchange(req *http.Request) (Answer, error) {
	ctx, cancel := context.WithTimeout(req.Context(), c.timeout)
	defer cancel()
	req = req.Clone(ctx)
	req.Header.Set("Accept-Encoding", "identity")
	resp, err := c.Do(req)
	if err != nil {
		return Answer{}, err
	}
	defer func() { _ = resp.Body.Close() }()
	if encoding := resp.Header.Get("Content-Encoding"); encoding != "" && encoding != "identity" {
		return Answer{}, errors.New("the answer is compressed, which was not asked for")
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, MaxAnswerBytes+1))
	if err != nil {
		return Answer{}, err
	}
	if len(body) > MaxAnswerBytes {
		return Answer{}, fmt.Errorf("the answer is longer than %d bytes", MaxAnswerBytes)
	}
	return Answer{Status: resp.StatusCode, Header: resp.Header, Body: body}, nil
}

// DialFirst connects to the first of the checked addresses that answers, on the
// port of hostPort. The host in hostPort is not looked at: it was resolved when
// the addresses were checked. Each address has at most eachTimeout.
func DialFirst(
	ctx context.Context, dial DialFunc, network, hostPort string, addresses []string, eachTimeout time.Duration,
) (net.Conn, error) {
	_, port, _ := net.SplitHostPort(hostPort)
	err := errors.New("no address to dial")
	for _, address := range addresses {
		var conn net.Conn
		dialCtx, cancel := context.WithTimeout(ctx, eachTimeout)
		conn, err = dial(dialCtx, network, net.JoinHostPort(address, port))
		cancel()
		if err == nil {
			return conn, nil
		}
	}
	return nil, err
}
