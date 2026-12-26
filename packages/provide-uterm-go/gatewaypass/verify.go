//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaypass

import (
	"bytes"
	"container/heap"
	"crypto/ecdsa"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"maps"
	"math/big"
	"net/netip"
	"regexp"
	"strconv"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionid"
)

var (
	credentials = regexp.MustCompile(`^(?i:` + Scheme + `) ([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)$`)
	passID      = regexp.MustCompile(`^[0-9a-f]{32}$`)
	digits      = regexp.MustCompile(`^[0-9]+$`)
)

// RefusedError is the refusal of a pass. Its Reason is for the log and the audit trail
// and never for whoever sent the pass.
type RefusedError struct {
	Reason string
	// Said is what the pass says once the signature has proved who made it. Before that
	// it is nil, because nothing in the pass is evidence.
	Said *Pass
}

func (e *RefusedError) Error() string { return "the pass is refused: " + e.Reason }

const (
	// RateReason is that of a good pass from a gateway that has asked too often.
	RateReason = "rate"
	// BeforeStartReason is that of one that may have been used before the server started.
	// Another one is good in a moment.
	BeforeStartReason = "before_start"
)

func refused(reason string) error { return &RefusedError{Reason: reason} }

// Used are the ids of the passes that were used, each until its pass has expired. It
// never drops one that is still good: when it is full, there is no room for another.
type Used struct {
	limit  int
	ids    map[string]struct{}
	expiry expiries
}

type expiry struct {
	until float64
	id    string
}

// expiries is a heap, the first to expire first.
type expiries []expiry

func (e expiries) Len() int           { return len(e) }
func (e expiries) Less(i, j int) bool { return e[i].until < e[j].until }
func (e expiries) Swap(i, j int)      { e[i], e[j] = e[j], e[i] }
func (e *expiries) Push(one any)      { *e = append(*e, one.(expiry)) }
func (e *expiries) Pop() any {
	last := len(*e) - 1
	one := (*e)[last]
	*e = (*e)[:last]
	return one
}

// NewUsed is a table with room for limit passes.
func NewUsed(limit int) *Used { return &Used{limit: limit, ids: map[string]struct{}{}} }

// Len is how many passes are remembered.
func (u *Used) Len() int { return len(u.ids) }

// use takes note of id; or it says why it cannot be used.
func (u *Used) use(id string, until, now float64) (reason string) {
	for len(u.expiry) > 0 && u.expiry[0].until <= now {
		delete(u.ids, heap.Pop(&u.expiry).(expiry).id)
	}
	if _, used := u.ids[id]; used {
		return "used"
	}
	if len(u.ids) >= u.limit {
		return "full"
	}
	u.ids[id] = struct{}{}
	heap.Push(&u.expiry, expiry{until, id})
	return ""
}

// Verifier judges the passes of the configured gateways for one server. It is for one
// caller at a time.
type Verifier struct {
	Gateways  map[string]*ecdsa.PublicKey
	Audience  string
	SkewS     int
	StartedAt float64
	// Allow is asked, once a pass has proved good, whether its gateway may have another
	// lookup now. It is asked before the pass counts as used, so that no gateway can
	// fill the table of used passes for the others.
	Allow func(gateway string) bool
	Used  *Used
}

// Request is what a request brings, and what it asks for.
type Request struct {
	Authorization []string
	// OtherCredentials is whether it carries a cookie or an API key also.
	OtherCredentials bool
	Act              string
	SessionID        string
	Now              float64
}

// Verify is the pass in request, if it opens the door Act now, and else a *RefusedError.
func (v *Verifier) Verify(request Request) (*Pass, error) {
	if len(request.Authorization) != 1 || request.OtherCredentials {
		return nil, refused("credentials")
	}
	signed, header, claims, signature, ok := read(request.Authorization[0])
	if !ok {
		return nil, refused("malformed")
	}
	if !maps.Equal(header, map[string]any{"alg": algorithm, "typ": mediaType}) {
		return nil, refused("header")
	}
	said, ok := passOf(claims)
	if !ok {
		return nil, refused("claims")
	}
	key, known := v.Gateways[said.Gateway]
	if !known {
		return nil, refused("gateway")
	}
	if !isSigned(key, signed, signature) {
		return nil, refused("signature")
	}
	skew := float64(min(max(v.SkewS, 0), MaxSkewS))
	ahead := min(skew, MaxAheadS)
	until := float64(said.ExpiresAt) + skew
	reason := v.judge(said, request, ahead, until)
	if reason == "" && !v.Allow(said.Gateway) {
		reason = RateReason
	}
	if reason == "" {
		reason = v.Used.use(said.ID, until, request.Now)
	}
	if reason != "" {
		return nil, &RefusedError{Reason: reason, Said: said}
	}
	return said, nil
}

func (v *Verifier) judge(said *Pass, request Request, ahead, until float64) (reason string) {
	lifetime := said.ExpiresAt - said.IssuedAt
	switch {
	case said.Audience != v.Audience:
		return "audience"
	case lifetime <= 0 || lifetime > MaxLifetimeS:
		return "lifetime"
	case float64(said.IssuedAt) > request.Now+ahead:
		return "not_yet"
	case request.Now >= until:
		return "expired"
	case float64(said.IssuedAt) < v.StartedAt+ahead:
		// Any pass from before this may have been used already, by the clock that is
		// furthest ahead, and the table of used ones begins empty.
		return BeforeStartReason
	case said.Act != request.Act:
		return "door"
	case said.SessionID != request.SessionID:
		return "session"
	}
	return ""
}

// read takes a pass apart: what is signed, the header and the claims, and the signature.
func read(authorization string) (signed string, header, claims map[string]any, signature []byte, ok bool) {
	parts := credentials.FindStringSubmatch(authorization)
	if parts == nil || len(authorization) > len(Scheme)+1+MaxChars {
		return "", nil, nil, nil, false
	}
	// Strict: there is one way to spell the bytes, and any other is refused.
	strict := base64.RawURLEncoding.Strict()
	head, firstErr := strict.DecodeString(parts[1])
	body, bodyErr := strict.DecodeString(parts[2])
	signature, signatureErr := strict.DecodeString(parts[3])
	if firstErr != nil || bodyErr != nil || signatureErr != nil {
		return "", nil, nil, nil, false
	}
	header, headOK := object(head)
	claims, bodyOK := object(body)
	return parts[1] + "." + parts[2], header, claims, signature, headOK && bodyOK
}

// object is the JSON object that data is; one with a name that comes twice, or with half
// of a surrogate pair, is none. Its numbers are json.Number.
func object(data []byte) (map[string]any, bool) {
	if !utf8.Valid(data) || !json.Valid(data) || controlchannel.HasLoneSurrogate(string(data)) ||
		!boundedjson.Within(data, boundedjson.MaxDepth) {
		return nil, false
	}
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.UseNumber()
	value, ok := next(decoder)
	members, isObject := value.(map[string]any)
	return members, ok && isObject
}

// next is the value that decoder is at, out of valid JSON. ok is false for a name that
// comes twice.
func next(decoder *json.Decoder) (value any, ok bool) {
	token, _ := decoder.Token()
	switch token {
	case json.Delim('['):
		list := []any{}
		for decoder.More() {
			one, ok := next(decoder)
			if !ok {
				return nil, false
			}
			list = append(list, one)
		}
		_, _ = decoder.Token()
		return list, true
	case json.Delim('{'):
		members := map[string]any{}
		for decoder.More() {
			name, _ := decoder.Token()
			one, ok := next(decoder)
			if _, twice := members[name.(string)]; twice || !ok {
				return nil, false
			}
			members[name.(string)] = one
		}
		_, _ = decoder.Token()
		return members, true
	}
	return token, true
}

// passOf is what claims say, if they are exactly those that a pass has.
func passOf(claims map[string]any) (*Pass, bool) {
	said := &Pass{}
	texts := map[string]*string{
		"iss": &said.Gateway, "aud": &said.Audience, "jti": &said.ID, "act": &said.Act,
		"fp": &said.Fingerprint, "ip": &said.Address,
	}
	if claims["act"] == ActOpen {
		texts["sid"] = &said.SessionID
	}
	times := map[string]*int64{"iat": &said.IssuedAt, "exp": &said.ExpiresAt}
	if len(claims) != len(texts)+len(times) {
		return nil, false
	}
	for name, to := range texts {
		text, isText := claims[name].(string)
		if !isText {
			return nil, false
		}
		*to = text
	}
	for name, to := range times {
		// In digits alone, no larger than every port reads exactly.
		number, _ := claims[name].(json.Number)
		at, err := strconv.ParseInt(number.String(), 10, 64)
		if err != nil || !digits.MatchString(number.String()) || at > maxSafeInteger {
			return nil, false
		}
		*to = at
	}
	return said, IsGatewayID(said.Gateway) && passID.MatchString(said.ID) &&
		(said.Act == ActKey || said.Act == ActSessions || said.Act == ActOpen) &&
		IsFingerprint(said.Fingerprint) && isAddress(said.Address) &&
		(said.Act != ActOpen || sessionid.IsValid(said.SessionID))
}

// isAddress reports whether text is an IP address in its one short form, without a zone.
// An IPv4 address is written as one, never as the IPv6 address it maps to.
func isAddress(text string) bool {
	ip, err := netip.ParseAddr(text)
	return err == nil && ip.Zone() == "" && !ip.Is4In6() && ip.String() == text
}

func isSigned(key *ecdsa.PublicKey, signed string, signature []byte) bool {
	if len(signature) != 2*coordinateBytes {
		return false
	}
	digest := sha256.Sum256([]byte(signed))
	r, s := new(big.Int).SetBytes(signature[:coordinateBytes]), new(big.Int).SetBytes(signature[coordinateBytes:])
	return ecdsa.Verify(key, digest[:], r, s)
}
