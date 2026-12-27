//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

const (
	// answerTimeout is how long the server has to answer, and maxAnswerBytes how much
	// it may say. maxFrameBytes is for one message of a terminal.
	answerTimeout  = 10 * time.Second
	maxAnswerBytes = 4 * 1024 * 1024
	maxFrameBytes  = 16 * 1024 * 1024

	noEncoding = "identity"
)

var (
	// ErrNoAnswer says that the server could not be asked, or that what it said is no
	// answer: any status that is not looked for, one that has just started included.
	ErrNoAnswer = errors.New("the server does not answer")
	// ErrNoSSHLogin is an ErrNoAnswer of a server without such doors, as a Worker is.
	ErrNoSSHLogin = fmt.Errorf("%w: it has no SSH login", ErrNoAnswer)
	// ErrNotLetIn says that the server does not let this person in, or no longer.
	ErrNotLetIn = errors.New("the server does not let this person in")
	// errNotOpened says that this person may not open the session.
	errNotOpened = errors.New("the session cannot be opened")

	errUnsafeAddress = errors.New("the server's address must be https, unless its host is loopback")
)

// Visitor is somebody at the gateway: the key they hold, and where they are.
type Visitor struct{ Fingerprint, Address string }

// Session is one that a person may open.
type Session struct{ ID, Name string }

// Person is whom a key stands for, as the server says.
type Person struct {
	Subject, Role string
	Sessions      []Session
}

// Target is a server that somebody named: its origin, and the address below which its
// doors are. A token goes to an https address, or to this machine, alone.
func Target(address string) (origin, base string, err error) {
	origin, err = gatewaypass.Audience(address)
	if err != nil {
		return "", "", err
	}
	if !gatewaypass.IsSafeOrigin(origin) {
		return "", "", errUnsafeAddress
	}
	parsed, _ := url.Parse(address) // as Audience has done
	return origin, origin + strings.TrimRight(parsed.EscapedPath(), "/"), nil
}

// HTTPClient asks a server and nobody else: no proxy and no redirect. The certificate is
// checked, against caFile alone if there is one.
func HTTPClient(caFile string) (*http.Client, error) {
	settings := &tls.Config{MinVersion: tls.VersionTLS12}
	if caFile != "" {
		content, err := os.ReadFile(caFile)
		if err != nil {
			return nil, err
		}
		settings.RootCAs = x509.NewCertPool()
		if !settings.RootCAs.AppendCertsFromPEM(content) {
			return nil, fmt.Errorf("%s holds no certificate", caFile)
		}
	}
	return egress.NamedClient(&http.Transport{TLSClientConfig: settings, DisableCompression: true}), nil
}

// Ask is the status and the JSON of the answer to one request, or [ErrNoAnswer]. A body
// that is nil is none.
func Ask(ctx context.Context, client *http.Client, method, address, authorization string, body any) (int, any, error) {
	status, answer, err := ask(ctx, client, method, address, authorization, body)
	if err != nil {
		diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Warn("gateway_no_answer")
		return 0, nil, ErrNoAnswer
	}
	return status, answer, nil
}

func ask(ctx context.Context, client *http.Client, method, address, authorization string, body any) (int, any, error) {
	ctx, cancel := context.WithTimeout(ctx, answerTimeout)
	defer cancel()
	var content io.Reader
	if body != nil {
		encoded, err := json.Marshal(body)
		if err != nil {
			return 0, nil, err
		}
		content = bytes.NewReader(encoded)
	}
	request, err := http.NewRequestWithContext(ctx, method, address, content)
	if err != nil {
		return 0, nil, err
	}
	request.Header.Set("Authorization", authorization)
	// What is compressed could be short and still fill the memory.
	request.Header.Set("Accept-Encoding", noEncoding)
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	response, err := client.Do(request)
	if err != nil {
		return 0, nil, err
	}
	defer func() { _ = response.Body.Close() }()
	if encoding := response.Header.Get("Content-Encoding"); encoding != "" && encoding != noEncoding {
		return 0, nil, errors.New("the answer is compressed")
	}
	said, err := io.ReadAll(io.LimitReader(response.Body, maxAnswerBytes+1))
	if err != nil {
		return 0, nil, err
	}
	if len(said) > maxAnswerBytes || !utf8.Valid(said) {
		return 0, nil, errors.New("the answer is too long or no text")
	}
	var answer any
	if err := json.Unmarshal(said, &answer); err != nil {
		return 0, nil, err
	}
	return response.StatusCode, answer, nil
}

// Server is the server behind a gateway, asked in the name of that gateway.
type Server struct {
	id, audience, base string
	key                *ecdsa.PrivateKey
	client             *http.Client
	now                func() time.Time
}

// NewServer is the server at address, for the gateway of that id, whose passes key signs.
func NewServer(address, id string, key *ecdsa.PrivateKey, caFile string) (*Server, error) {
	if !gatewaypass.IsGatewayID(id) {
		return nil, errors.New("a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -")
	}
	origin, base, err := Target(address)
	if err != nil {
		return nil, err
	}
	client, err := HTTPClient(caFile)
	if err != nil {
		return nil, err
	}
	return &Server{id: id, audience: origin, base: base, key: key, client: client, now: time.Now}, nil
}

// URL is the address below which the server has its doors.
func (s *Server) URL() string { return s.base }

func (s *Server) keysPage() string { return s.base + gatewaypass.KeysPage }

func (s *Server) pass(act string, visitor Visitor, sessionID string) string {
	return gatewaypass.Make(s.key, gatewaypass.Order{
		Gateway: s.id, Audience: s.audience, Act: act, Fingerprint: visitor.Fingerprint,
		Address: visitor.Address, SessionID: sessionID, Now: s.now(),
	})
}

// IsKnown reports whether the visitor's key opens anything. A 401 here is about this
// gateway and not about the key, so it is no answer.
func (s *Server) IsKnown(ctx context.Context, visitor Visitor) (bool, error) {
	status, answer, err := Ask(ctx, s.client, http.MethodPost, s.base+"/api/gateway/key",
		s.pass(gatewaypass.ActKey, visitor, ""), nil)
	if err != nil {
		return false, err
	}
	object, _ := answer.(map[string]any)
	known, ok := object["known"].(bool)
	if status != http.StatusOK || !ok {
		return false, noAnswer("gateway_key_not_checked", status)
	}
	return known, nil
}

// Person is who the holder of the visitor's key is, and what they may open.
func (s *Server) Person(ctx context.Context, visitor Visitor) (*Person, error) {
	status, answer, err := Ask(ctx, s.client, http.MethodGet, s.base+"/api/gateway/sessions",
		s.pass(gatewaypass.ActSessions, visitor, ""), nil)
	if err != nil {
		return nil, err
	}
	if status == http.StatusUnauthorized {
		return nil, ErrNotLetIn
	}
	person := personIn(answer)
	if status != http.StatusOK || person == nil {
		return nil, noAnswer("gateway_sessions_not_told", status)
	}
	return person, nil
}

func noAnswer(event string, status int) error {
	diagnostics.GetLogger(context.Background(), "provide.uterm.sshgateway").Warn(event, "status", status)
	if status == http.StatusNotFound {
		return ErrNoSSHLogin
	}
	return ErrNoAnswer
}

// personIn is the person in an answer, or nil if anything is missing or of another type.
func personIn(answer any) *Person {
	object, _ := answer.(map[string]any)
	subject, hasSubject := object["subject"].(string)
	role, hasRole := object["role"].(string)
	rows, hasSessions := object["sessions"].([]any)
	if !hasSubject || !hasRole || !hasSessions {
		return nil
	}
	person := &Person{Subject: subject, Role: role}
	for _, row := range rows {
		fields, _ := row.(map[string]any)
		id, hasID := fields["session_id"].(string)
		name, hasName := fields["display_name"].(string)
		if !hasID || !hasName {
			return nil
		}
		person.Sessions = append(person.Sessions, Session{ID: id, Name: name})
	}
	return person
}

// openTerminal is the terminal socket of a session, opened for the holder of the key.
func (s *Server) openTerminal(ctx context.Context, visitor Visitor, sessionID string) (*websocket.Conn, error) {
	ctx, cancel := context.WithTimeout(ctx, answerTimeout)
	defer cancel()
	socket, response, err := websocket.Dial(ctx, s.base+"/ws/browser/"+url.PathEscape(sessionID)+"/term",
		&websocket.DialOptions{
			HTTPClient: s.client,
			HTTPHeader: http.Header{"Authorization": {s.pass(gatewaypass.ActOpen, visitor, sessionID)}},
		})
	if err == nil {
		socket.SetReadLimit(maxFrameBytes)
		return socket, nil
	}
	if response != nil {
		switch response.StatusCode {
		case http.StatusUnauthorized:
			return nil, ErrNotLetIn
		case http.StatusForbidden:
			// A server says so here or, once the socket is open, with a 1008.
			return nil, errNotOpened
		}
	}
	diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Warn("gateway_no_terminal")
	return nil, ErrNoAnswer
}
