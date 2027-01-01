//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"crypto/rand"
	"crypto/subtle"
	"encoding/base64"
	"errors"
	"net"
	"net/http"
	"net/netip"
	"strings"
	"sync"
	"time"
)

// DefaultTicketTTL is the default lifetime of a one-time loopback login ticket.
const DefaultTicketTTL = 120 * time.Second

// DefaultMaxTickets is the maximum number of live tickets retained in memory.
const DefaultMaxTickets = 256

type ticketEntry struct {
	token     string
	expiresAt time.Time
}

// LoginTicketStore is a thread-safe, bounded, single-use in-memory login ticket
// store. Port of provide.uterm.server.login_tickets.LoginTicketStore.
type LoginTicketStore struct {
	ttl        time.Duration
	maxEntries int
	now        func() time.Time

	mu      sync.Mutex
	entries map[string]ticketEntry
	order   []string
}

// NewLoginTicketStore creates a LoginTicketStore with DefaultTicketTTL,
// DefaultMaxTickets, and time.Now.
func NewLoginTicketStore() *LoginTicketStore {
	s, _ := NewLoginTicketStoreWithConfig(DefaultTicketTTL, DefaultMaxTickets, time.Now)
	return s
}

// NewLoginTicketStoreWithConfig creates a LoginTicketStore with explicit TTL,
// capacity, and optional clock (defaults to time.Now when nil).
func NewLoginTicketStoreWithConfig(ttl time.Duration, maxEntries int, clock func() time.Time) (*LoginTicketStore, error) {
	if ttl <= 0 {
		return nil, errors.New("ttl must be positive")
	}
	if maxEntries < 1 {
		return nil, errors.New("maxEntries must be >= 1")
	}
	if clock == nil {
		clock = time.Now
	}
	return &LoginTicketStore{
		ttl:        ttl,
		maxEntries: maxEntries,
		now:        clock,
		entries:    make(map[string]ticketEntry),
	}, nil
}

// TTL returns the configured ticket lifetime.
func (s *LoginTicketStore) TTL() time.Duration {
	return s.ttl
}

// Len purges expired entries and returns the number of currently live tickets.
func (s *LoginTicketStore) Len() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.purgeExpiredLocked(s.now())
	return len(s.entries)
}

func (s *LoginTicketStore) purgeExpiredLocked(now time.Time) {
	if len(s.order) == 0 {
		return
	}
	kept := s.order[:0]
	for _, key := range s.order {
		entry, ok := s.entries[key]
		if !ok || !entry.expiresAt.After(now) {
			delete(s.entries, key)
			continue
		}
		kept = append(kept, key)
	}
	s.order = kept
}

func (s *LoginTicketStore) removeFromOrderLocked(target string) {
	for i, key := range s.order {
		if key == target {
			s.order = append(s.order[:i], s.order[i+1:]...)
			return
		}
	}
}

// Issue mints a fresh single-use ticket (32 random bytes, base64url no-padding)
// bound to token. When the store is at capacity, the oldest entry is evicted.
func (s *LoginTicketStore) Issue(token string) (string, error) {
	clean := strings.TrimSpace(token)
	if clean == "" {
		return "", errors.New("token must be non-empty")
	}
	return s.issueValidated(clean), nil
}

// issueValidated takes a trimmed, non-empty bearer. crypto/rand.Read fills the
// entire buffer or terminates the process on the supported Go toolchain.
func (s *LoginTicketStore) issueValidated(clean string) string {
	var raw [32]byte
	_, _ = rand.Read(raw[:])
	ticket := base64.RawURLEncoding.EncodeToString(raw[:])

	now := s.now()
	s.mu.Lock()
	defer s.mu.Unlock()
	s.purgeExpiredLocked(now)
	for len(s.entries) >= s.maxEntries && len(s.order) > 0 {
		oldest := s.order[0]
		s.order = s.order[1:]
		delete(s.entries, oldest)
	}
	s.entries[ticket] = ticketEntry{
		token:     clean,
		expiresAt: now.Add(s.ttl),
	}
	s.order = append(s.order, ticket)
	return ticket
}

// Consume atomically validates (using constant-time comparison across all live
// keys) and removes candidate, returning its bound token.
func (s *LoginTicketStore) Consume(candidate string) (string, bool) {
	clean := strings.TrimSpace(candidate)
	if clean == "" {
		return "", false
	}
	cleanBytes := []byte(clean)
	now := s.now()

	s.mu.Lock()
	defer s.mu.Unlock()
	s.purgeExpiredLocked(now)

	matchedKey := ""
	found := false
	for _, storedKey := range s.order {
		if subtle.ConstantTimeCompare([]byte(storedKey), cleanBytes) == 1 {
			matchedKey = storedKey
			found = true
		}
	}
	if !found {
		return "", false
	}
	entry := s.entries[matchedKey]
	delete(s.entries, matchedKey)
	s.removeFromOrderLocked(matchedKey)
	return entry.token, true
}

// IsLoopbackPeer reports whether host is a loopback IP address (127.0.0.0/8,
// ::1, IPv4-mapped loopback such as ::ffff:127.0.0.1) or "localhost".
func IsLoopbackPeer(host string) bool {
	text := strings.ToLower(strings.TrimSpace(host))
	if text == "" {
		return false
	}
	if strings.HasPrefix(text, "[") && strings.HasSuffix(text, "]") {
		text = text[1 : len(text)-1]
	}
	if text == "localhost" {
		return true
	}
	addr, err := netip.ParseAddr(text)
	if err != nil {
		return false
	}
	return addr.IsLoopback() // netip also recognizes IPv4-mapped loopback addresses.
}

// IsLoopbackRequest reports whether r arrived directly from a loopback peer
// with no X-Forwarded-For or Forwarded headers set.
func IsLoopbackRequest(r *http.Request) bool {
	if r == nil {
		return false
	}
	for _, hdr := range []string{"X-Forwarded-For", "Forwarded"} {
		for _, v := range r.Header.Values(hdr) {
			if strings.TrimSpace(v) != "" {
				return false
			}
		}
	}
	raw := strings.TrimSpace(r.RemoteAddr)
	if raw == "" {
		return false
	}
	host := raw
	if h, _, err := net.SplitHostPort(raw); err == nil {
		host = h
	}
	return IsLoopbackPeer(host)
}

func (s *Server) appMountPrefix() string {
	p := strings.TrimRight(strings.TrimSpace(s.cfg.UI.AppPath), "/")
	if p == "" || p == "/" {
		return ""
	}
	if !strings.HasPrefix(p, "/") {
		return "/" + p
	}
	return p
}

func (s *Server) exchangeLoginTicket(w http.ResponseWriter, r *http.Request, ticket string) {
	if !IsLoopbackRequest(r) {
		detailError(w, http.StatusForbidden, "forbidden")
		return
	}
	token, ok := s.loginTickets.Consume(ticket)
	if !ok {
		detailError(w, http.StatusUnauthorized, "invalid or expired ticket")
		return
	}
	cookieName := s.cfg.Auth.TokenCookie
	if cookieName == "" {
		cookieName = "uterm_token"
	}
	http.SetCookie(w, &http.Cookie{
		Name:     cookieName,
		Value:    token,
		Path:     "/",
		HttpOnly: true,
		SameSite: http.SameSiteStrictMode,
		Secure:   r.TLS != nil || strings.EqualFold(r.URL.Scheme, "https"),
	})
	prefix := s.appMountPrefix()
	target := "/"
	if prefix != "" {
		target = prefix + "/"
	}
	http.Redirect(w, r, target, http.StatusSeeOther)
}

// loopbackTicketMiddleware intercepts GET {app_path}/?ticket=... (and
// {app_path}?ticket=...) before route auth runs, matching Python's
// _LoopbackTicketMiddleware.
func (s *Server) loopbackTicketMiddleware(next http.Handler) http.Handler {
	prefix := s.appMountPrefix()
	matchA := prefix
	if matchA == "" {
		matchA = "/"
	}
	matchB := prefix + "/"

	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet && (r.URL.Path == matchA || r.URL.Path == matchB) {
			if q := r.URL.Query(); q.Has("ticket") {
				s.exchangeLoginTicket(w, r, q.Get("ticket"))
				return
			}
		}
		next.ServeHTTP(w, r)
	})
}

func (s *Server) registerLoginTicketRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /auth/ticket", s.handleExchangeLoginTicket)
	mux.HandleFunc("POST /auth/ticket", s.handleMintLoginTicket)
}

func (s *Server) handleExchangeLoginTicket(w http.ResponseWriter, r *http.Request) {
	s.exchangeLoginTicket(w, r, r.URL.Query().Get("ticket"))
}

func (s *Server) handleMintLoginTicket(w http.ResponseWriter, r *http.Request) {
	if !IsLoopbackRequest(r) {
		detailError(w, http.StatusForbidden, "forbidden")
		return
	}
	token := bearerToken(r)
	if token == "" {
		detailError(w, http.StatusUnauthorized, "authentication required")
		return
	}
	p := s.resolvePrincipal(r)
	if isAnonymous(p) {
		detailError(w, http.StatusUnauthorized, "authentication required")
		return
	}
	ticket := s.loginTickets.issueValidated(token)
	prefix := s.appMountPrefix()
	loginPath := "/?ticket=" + ticket
	if prefix != "" {
		loginPath = prefix + "/?ticket=" + ticket
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ticket":     ticket,
		"url":        loginPath,
		"expires_in": int(s.loginTickets.TTL().Seconds()),
	})
}
