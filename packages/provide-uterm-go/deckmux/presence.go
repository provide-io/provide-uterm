//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ctrlmsg"
)

// Caps for the untrusted values a browser ships in a presence
// update — mirror _presence.py. These bound a memory-amplification /
// injection surface: a legitimate selection is a handful of small ints.
const (
	maxPresenceDictBytes = 2048
	maxPresenceDictKeys  = 16
)

// timeNow is the wall-clock source (Unix seconds), overridable in tests the
// way the Python suite patches _presence.time.
var timeNow = func() float64 { return float64(time.Now().UnixNano()) / 1e9 }

// explicitNull is stored for a field a browser sent as null, so that nil can
// keep meaning "never set".
type explicitNull struct{}

// UserPresence is the ephemeral presence state for a single user in a session,
// mirroring the _presence.UserPresence dataclass. The any-typed fields and
// Selection/Pin carry browser-supplied JSON values verbatim, as Python stores
// them unchecked (assigned wholesale, never mutated in place, so concurrent
// readers holding a prior copy never race). A nil any field is unset and
// serializes as its default.
type UserPresence struct {
	UserID         string
	Name           string
	Color          string
	Role           string
	Initials       string
	ScrollLine     any // default 0
	ScrollRange    any // default [0, 0]
	TotalLines     any // default 0
	Selection      map[string]any
	Pin            map[string]any
	Typing         any // default false
	QueuedKeys     string
	Cols           any // default 0
	Rows           any // default 0
	LastActivityAt float64
	IsOwner        bool
}

// IsIdle reports whether the user has been idle longer than thresholdS,
// mirroring UserPresence.is_idle.
func (p UserPresence) IsIdle(thresholdS float64) bool {
	return (timeNow() - p.LastActivityAt) > thresholdS
}

// ToDict serializes to a wire dict for JSON transport, mirroring
// UserPresence.to_dict (scroll_range as a 2-list, selection/pin as null when
// unset).
func (p UserPresence) ToDict() map[string]any {
	return map[string]any{
		"user_id":      p.UserID,
		"name":         p.Name,
		"color":        p.Color,
		"role":         p.Role,
		"initials":     p.Initials,
		"scroll_line":  wireValue(p.ScrollLine, 0),
		"scroll_range": wireValue(p.ScrollRange, []int{0, 0}),
		"total_lines":  wireValue(p.TotalLines, 0),
		"selection":    p.Selection,
		"pin":          p.Pin,
		"typing":       wireValue(p.Typing, false),
		"queued_keys":  p.QueuedKeys,
		"cols":         wireValue(p.Cols, 0),
		"rows":         wireValue(p.Rows, 0),
		"is_owner":     p.IsOwner,
	}
}

// wireValue is a stored browser value as it goes on the wire.
func wireValue(v, unset any) any {
	switch v.(type) {
	case nil:
		return unset
	case explicitNull:
		return nil
	}
	return v
}

// PresenceStore is a per-session ephemeral presence registry, mirroring
// _presence.PresenceStore. Unlike the single-threaded Python original it is
// safe for concurrent use. Iteration order is insertion order (like a Python
// dict), which several wire payloads depend on.
type PresenceStore struct {
	mu    sync.RWMutex
	users map[string]*UserPresence
	order []string // insertion order of user ids
}

// NewPresenceStore returns an empty store.
func NewPresenceStore() *PresenceStore {
	return &PresenceStore{users: make(map[string]*UserPresence)}
}

// Add inserts (or replaces) a user and returns a copy of the stored presence.
func (s *PresenceStore) Add(userID, name, color, role, initials string) UserPresence {
	s.mu.Lock()
	defer s.mu.Unlock()
	p := &UserPresence{
		UserID:         userID,
		Name:           name,
		Color:          color,
		Role:           role,
		Initials:       initials,
		LastActivityAt: timeNow(),
	}
	if _, exists := s.users[userID]; !exists {
		s.order = append(s.order, userID)
	}
	s.users[userID] = p
	return *p
}

// Update applies fields to an existing user, returning (copy, true) on
// success or (zero, false) when the user is absent. A nil-safe validation
// pass runs before any mutation, so a rejected value (error) leaves the
// stored user untouched. Mirrors PresenceStore.update.
func (s *PresenceStore) Update(userID string, fields map[string]any) (UserPresence, bool, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	p, ok := s.users[userID]
	if !ok {
		return UserPresence{}, false, nil
	}
	// Validate every field up front so a rejected value leaves state intact.
	for k, v := range fields {
		if !knownPresenceField(k) {
			return UserPresence{}, false, fmt.Errorf("unknown presence field: %s", k)
		}
		if err := validatePresenceField(k, v); err != nil {
			return UserPresence{}, false, err
		}
	}
	for k, v := range fields {
		setPresenceField(p, k, v)
	}
	p.LastActivityAt = timeNow()
	return *p, true, nil
}

// Remove deletes a user, returning the removed copy (or false when absent).
func (s *PresenceStore) Remove(userID string) (UserPresence, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	p, ok := s.users[userID]
	if !ok {
		return UserPresence{}, false
	}
	delete(s.users, userID)
	s.dropOrder(userID)
	return *p, true
}

// Get returns a copy of a user's presence (or false when absent).
func (s *PresenceStore) Get(userID string) (UserPresence, bool) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	p, ok := s.users[userID]
	if !ok {
		return UserPresence{}, false
	}
	return *p, true
}

// GetAll returns copies of all users in insertion order.
func (s *PresenceStore) GetAll() []UserPresence {
	s.mu.RLock()
	defer s.mu.RUnlock()
	out := make([]UserPresence, 0, len(s.order))
	for _, uid := range s.order {
		out = append(out, *s.users[uid])
	}
	return out
}

// GetOwner returns the current owner (first flagged, in insertion order), if
// any.
func (s *PresenceStore) GetOwner() (UserPresence, bool) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	for _, uid := range s.order {
		if p := s.users[uid]; p.IsOwner {
			return *p, true
		}
	}
	return UserPresence{}, false
}

// SetOwner marks userID as the sole owner (clearing any previous owner).
func (s *PresenceStore) SetOwner(userID string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for uid, p := range s.users {
		p.IsOwner = uid == userID
	}
}

// ClearOwner clears the owner flag from every user.
func (s *PresenceStore) ClearOwner() {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, p := range s.users {
		p.IsOwner = false
	}
}

// PruneIdle removes users idle longer than thresholdS and returns their ids
// (in insertion order).
func (s *PresenceStore) PruneIdle(thresholdS float64) []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	var stale []string
	for _, uid := range s.order {
		if s.users[uid].IsIdle(thresholdS) {
			stale = append(stale, uid)
		}
	}
	for _, uid := range stale {
		delete(s.users, uid)
		s.dropOrder(uid)
	}
	return stale
}

// GetSyncPayload builds a presence_sync message with every current user.
func (s *PresenceStore) GetSyncPayload(config map[string]any) map[string]any {
	s.mu.RLock()
	defer s.mu.RUnlock()
	users := make([]map[string]any, 0, len(s.order))
	for _, uid := range s.order {
		users = append(users, s.users[uid].ToDict())
	}
	return MakePresenceSync(users, config)
}

// TakenColors returns the set of colors currently in use.
func (s *PresenceStore) TakenColors() map[string]struct{} {
	s.mu.RLock()
	defer s.mu.RUnlock()
	taken := make(map[string]struct{}, len(s.users))
	for _, p := range s.users {
		taken[p.Color] = struct{}{}
	}
	return taken
}

// Count returns the number of users in the store.
func (s *PresenceStore) Count() int {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return len(s.users)
}

// dropOrder removes userID from the insertion-order slice. Caller holds the
// write lock.
func (s *PresenceStore) dropOrder(userID string) {
	for i, uid := range s.order {
		if uid == userID {
			s.order = append(s.order[:i], s.order[i+1:]...)
			return
		}
	}
}

// knownPresenceField reports whether key names a settable UserPresence field
// (mirrors the Python hasattr(p, k) guard).
func knownPresenceField(key string) bool {
	switch key {
	case "scroll_line", "scroll_range", "total_lines", "selection", "pin",
		"typing", "queued_keys", "cols", "rows", "is_owner", "initials",
		"name", "color", "role", "user_id", "last_activity_at":
		return true
	}
	return false
}

// setPresenceField sets a single validated field on p. All known fields are
// handled here (validation happened in the caller), so it never fails.
func setPresenceField(p *UserPresence, key string, value any) {
	switch key {
	case "scroll_line":
		p.ScrollLine = storedValue(value)
	case "total_lines":
		p.TotalLines = storedValue(value)
	case "cols":
		p.Cols = storedValue(value)
	case "rows":
		p.Rows = storedValue(value)
	case "scroll_range":
		p.ScrollRange, _ = pythonList(value)
	case "selection":
		p.Selection = asDict(value)
	case "pin":
		p.Pin = asDict(value)
	case "typing":
		p.Typing = storedValue(value)
	case "queued_keys":
		p.QueuedKeys = asString(value)
	case "is_owner":
		p.IsOwner = asBool(value)
	case "initials":
		p.Initials = asString(value)
	case "name":
		p.Name = asString(value)
	case "color":
		p.Color = asString(value)
	case "role":
		p.Role = asString(value)
	case "user_id":
		p.UserID = asString(value)
	case "last_activity_at":
		p.LastActivityAt = asFloat(value)
	}
}

// storedValue keeps an explicit null apart from an unset field.
func storedValue(v any) any {
	if v == nil {
		return explicitNull{}
	}
	return v
}

// pythonList is Python's list(v), which to_dict applies to scroll_range: a
// string gives its characters and a dict its keys (sorted here, since a Go map
// has no order). It reports false for a value that is not iterable.
func pythonList(v any) (any, bool) {
	switch x := v.(type) {
	case nil, bool, int, int64, float64, json.Number:
		return nil, false
	case string:
		out := make([]any, 0, len(x))
		for _, r := range x {
			out = append(out, string(r))
		}
		return out, true
	case map[string]any:
		return slices.Sorted(maps.Keys(x)), true
	}
	return v, true
}

// pythonTruthy is bool(v) for a decoded JSON value.
func pythonTruthy(v any) bool {
	switch x := v.(type) {
	case nil:
		return false
	case bool:
		return x
	case string:
		return x != ""
	case json.Number:
		f, _ := x.Float64() // an overflow is an infinity, which is truthy
		return f != 0
	case []any:
		return len(x) > 0
	case map[string]any:
		return len(x) > 0
	}
	return asFloat(v) != 0
}

// validatePresenceField checks an untrusted value before storage. Beyond
// Python's selection/pin checks, Go holds every field a browser can set to the
// same byte cap, because they are stored and re-broadcast the same way, and
// refuses a scroll_range that is not iterable: Python stores one and then raises
// TypeError whenever it serializes that user.
func validatePresenceField(field string, value any) error {
	switch field {
	case "selection", "pin":
		return validatePresenceDict(field, value)
	case "scroll_range":
		if _, ok := pythonList(value); !ok {
			return fmt.Errorf("invalid presence %s: must be a list", field)
		}
		return checkPresenceSize(field, value)
	case "scroll_line", "total_lines", "typing", "cols", "rows":
		return checkPresenceSize(field, value)
	}
	return nil
}

// validatePresenceDict validates an untrusted selection/pin value before
// storage, mirroring _validate_presence_dict. nil is allowed (clears the
// field).
func validatePresenceDict(field string, value any) error {
	if value == nil {
		return nil
	}
	m, ok := value.(map[string]any)
	if !ok {
		return fmt.Errorf("invalid presence %s: must be a dict or None", field)
	}
	if len(m) > maxPresenceDictKeys {
		return fmt.Errorf("invalid presence %s: too many keys (%d > %d)", field, len(m), maxPresenceDictKeys)
	}
	return checkPresenceSize(field, value)
}

// checkPresenceSize applies the byte cap to one untrusted value.
func checkPresenceSize(field string, value any) error {
	size, err := pythonJSONSize(value)
	if err != nil {
		return fmt.Errorf("invalid presence %s: %w", field, err)
	}
	if size > maxPresenceDictBytes {
		return fmt.Errorf("invalid presence %s: too large (%d > %d bytes)", field, size, maxPresenceDictBytes)
	}
	return nil
}

// pythonJSONSize returns len(json.dumps(v)): the canonical encoding plus the
// space its default separators put after each "," and ":". It fails for a value
// that json.dumps(v, allow_nan=False) refuses.
func pythonJSONSize(v any) (int, error) {
	// Round-trip first, so values built in Go reduce to the decoded JSON types.
	raw, err := json.Marshal(v)
	if err != nil {
		return 0, err
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	var decoded any
	_ = dec.Decode(&decoded) // json.Marshal output always decodes
	if !finiteNumbers(decoded) {
		return 0, errors.New("not a JSON number")
	}
	text, _ := ctrlmsg.CanonicalJSON(decoded)
	return len(text) + countSeparators(decoded), nil
}

// finiteNumbers reports whether every number in a decoded value is one JSON can
// carry back out. 1e400 decodes to Python's infinity, which re-encodes to a bare
// Infinity that no viewer's decoder accepts; an integer has no such limit.
func finiteNumbers(v any) bool {
	switch x := v.(type) {
	case json.Number:
		_, err := x.Float64()
		return err == nil || !strings.ContainsAny(string(x), ".eE")
	case map[string]any:
		for _, item := range x {
			if !finiteNumbers(item) {
				return false
			}
		}
	case []any:
		for _, item := range x {
			if !finiteNumbers(item) {
				return false
			}
		}
	}
	return true
}

// countSeparators counts the "," and ":" that structure v's JSON encoding.
func countSeparators(v any) int {
	n := 0
	switch x := v.(type) {
	case map[string]any:
		n = max(0, 2*len(x)-1)
		for _, item := range x {
			n += countSeparators(item)
		}
	case []any:
		n = max(0, len(x)-1)
		for _, item := range x {
			n += countSeparators(item)
		}
	}
	return n
}

// asDict coerces a validated selection/pin value to map[string]any (nil for a
// cleared field).
func asDict(v any) map[string]any {
	if m, ok := v.(map[string]any); ok {
		return m
	}
	return nil
}

// asFloat coerces a numeric to float64.
func asFloat(v any) float64 {
	switch n := v.(type) {
	case float64:
		return n
	case float32:
		return float64(n)
	case int:
		return float64(n)
	case int64:
		return float64(n)
	}
	return 0
}

// asBool coerces a value to bool (non-bool → false).
func asBool(v any) bool {
	b, _ := v.(bool)
	return b
}

// asString coerces a value to string (non-string → "").
func asString(v any) string {
	s, _ := v.(string)
	return s
}
