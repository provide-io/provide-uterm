//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bodylimit

import (
	"bufio"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// counting answers with how long the body was that it was given.
func counting() http.Handler {
	return Wrap(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		_, _ = fmt.Fprint(w, len(body), err)
	}))
}

func TestABodyIsHeldToALength(t *testing.T) {
	server := httptest.NewTestServer(t, counting())
	client := server.Client()
	for length, want := range map[int]string{
		0: "0 <nil>", 1: "1 <nil>", MaxBodyBytes: "2097152 <nil>",
		MaxBodyBytes + 1: refusal, 3 * MaxBodyBytes: refusal,
	} {
		for _, declared := range []bool{true, false} {
			request, _ := http.NewRequest(http.MethodPost, server.URL, io.MultiReader(strings.NewReader(strings.Repeat("a", length))))
			if request.ContentLength = -1; declared {
				request.ContentLength = int64(length)
				if length == 0 {
					request.Body = nil
				}
			}
			answer, err := client.Do(request)
			if err != nil {
				t.Fatalf("%d, declared %v: %v", length, declared, err)
			}
			said, _ := io.ReadAll(answer.Body)
			_ = answer.Body.Close()
			refused := want == refusal
			if string(said) != want || (answer.StatusCode == http.StatusRequestEntityTooLarge) != refused || answer.Close != refused {
				t.Errorf("%d, declared %v: %d %s, closed %v", length, declared, answer.StatusCode, said, answer.Close)
			}
			if refused && answer.Header.Get("Content-Type") != "application/json" {
				t.Errorf("the refusal is %v", answer.Header)
			}
		}
	}
}

// A request that is no request, or whose sender has gone, reaches no route.
func TestABodyThatCannotBeRead(t *testing.T) {
	answer := httptest.NewRecorder()
	request := httptest.NewRequest(http.MethodPost, "/", io.MultiReader(strings.NewReader("a"), gone{}))
	Wrap(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { t.Error("it was handed on") })).ServeHTTP(answer, request)
	if answer.Code != http.StatusBadRequest {
		t.Errorf("answered %d", answer.Code)
	}
}

type gone struct{}

func (gone) Read([]byte) (int, error) { return 0, io.ErrUnexpectedEOF }

// Whoever sends on and on has the answer at once, and is cut off a little later.
func TestWhoeverSendsTooMuchIsCutOff(t *testing.T) {
	server := httptest.NewServer(counting())
	t.Cleanup(server.Close)
	connection, err := net.Dial("tcp", strings.TrimPrefix(server.URL, "http://"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = connection.Close() }()
	began := time.Now()
	_, _ = fmt.Fprintf(connection, "POST / HTTP/1.1\r\nHost: here\r\nContent-Length: %d\r\n\r\na", MaxBodyBytes+1)
	reader := bufio.NewReader(connection)
	answer, err := http.ReadResponse(reader, nil)
	if err != nil || answer.StatusCode != http.StatusRequestEntityTooLarge || time.Since(began) > linger/2 {
		t.Fatalf("answered %v, %v after %s", answer, err, time.Since(began))
	}
	_, _ = io.Copy(io.Discard, answer.Body)
	if _, err := reader.ReadByte(); err != io.EOF || time.Since(began) < linger/2 {
		t.Errorf("ended with %v after %s", err, time.Since(began))
	}
}
