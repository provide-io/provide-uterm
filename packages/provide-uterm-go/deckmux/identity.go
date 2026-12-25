//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ctrlmsg"
)

// ResolvedIdentity mirrors provide.uterm.auth.ResolvedIdentity: an opaque,
// consumer-defined subject plus free-form claims and an SSH fingerprint.
type ResolvedIdentity struct {
	Subject     string
	Claims      map[string]any
	Fingerprint string
}

// ParseIdentityFrame extracts a ResolvedIdentity from a control-channel frame,
// mirroring _identity.parse_identity_frame. It returns nil when the frame is
// not an "identity" message, the version is not understood, the subject is
// missing/empty/non-string, or (when expectedSecret is non-empty) the HMAC
// signature is missing or invalid. Malformed claims downgrade to an empty map
// rather than rejecting the identity.
//
// The signature covers the claims and version as Python prints them, where 3 and
// 3.0 differ. Decode the frame with json.Decoder.UseNumber, as
// controlchannel.Decoder does: a plain decode turns both into float64(3), which
// is read as Python's float 3.0.
func ParseIdentityFrame(frame map[string]any, expectedSecret []byte) *ResolvedIdentity {
	if s, _ := frame["type"].(string); s != "identity" {
		return nil
	}
	version, ok := identityVersion(frame["version"])
	if !ok {
		return nil
	}
	subject, ok := frame["subject"].(string)
	if !ok || subject == "" {
		return nil
	}
	claims := map[string]any{}
	if raw, ok := frame["claims"].(map[string]any); ok {
		for k, v := range raw {
			claims[k] = v
		}
	}
	fingerprint, _ := frame["fingerprint"].(string)

	if len(expectedSecret) > 0 {
		signature, ok := frame["signature"].(string)
		if !ok || signature == "" {
			return nil
		}
		transport, _ := frame["transport"].(string)
		claimsStr, err := ctrlmsg.CanonicalJSON(claims)
		if err != nil {
			return nil
		}
		canonical := version + ":" + subject + ":" + fingerprint + ":" + transport + ":" + claimsStr
		mac := hmac.New(sha256.New, expectedSecret)
		mac.Write([]byte(canonical))
		expected := hex.EncodeToString(mac.Sum(nil))
		if !hmac.Equal([]byte(signature), []byte(expected)) {
			return nil
		}
	}

	return &ResolvedIdentity{Subject: subject, Claims: claims, Fingerprint: fingerprint}
}

// PresenceFromIdentity builds a UserPresence from a resolved identity,
// mirroring _identity.presence_from_identity. The user_id is always the raw
// subject; name/color/role fall back deterministically to connectionID-derived
// values when the claims don't supply them.
func PresenceFromIdentity(identity *ResolvedIdentity, connectionID string, takenColors map[string]struct{}, role string) UserPresence {
	claims := identity.Claims
	name := firstNonempty(
		strOrNone(claims["display_name"]),
		strOrNone(claims["display"]),
		nameFromSubject(identity.Subject),
	)
	if name == "" {
		name = GenerateName(connectionID)
	}
	color := strOrNone(claims["color"])
	if color == "" {
		color = GenerateColor(connectionID, takenColors)
	}
	resolvedRole := strOrNone(claims["role"])
	if resolvedRole == "" {
		resolvedRole = role
	}
	return UserPresence{
		UserID:   identity.Subject,
		Name:     name,
		Color:    color,
		Role:     resolvedRole,
		Initials: GenerateInitials(name),
	}
}

// IdentityPrincipal adapts a ResolvedIdentity to the duck-typed principal
// shape the DeckMuxPresence service consumes (SubjectID + DisplayName),
// mirroring _identity._IdentityPrincipal. It is returned by value; its
// identifying fields are unexported, giving Go value-copy immutability in
// place of Python's frozen dataclass.
type IdentityPrincipal struct {
	subjectID   string
	displayName string
	Identity    *ResolvedIdentity
}

// SubjectID returns the identity subject.
func (p IdentityPrincipal) SubjectID() string { return p.subjectID }

// DisplayName returns the resolved display name.
func (p IdentityPrincipal) DisplayName() string { return p.displayName }

// IdentityAsPrincipal adapts a ResolvedIdentity to an IdentityPrincipal,
// mirroring _identity.identity_as_principal.
func IdentityAsPrincipal(identity *ResolvedIdentity) IdentityPrincipal {
	claims := identity.Claims
	display := firstNonempty(
		strOrNone(claims["display_name"]),
		strOrNone(claims["display"]),
		nameFromSubject(identity.Subject),
	)
	if display == "" {
		display = identity.Subject
	}
	return IdentityPrincipal{
		subjectID:   identity.Subject,
		displayName: display,
		Identity:    identity,
	}
}

// ---------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------

// identityVersion returns a frame's "version" as Python's f-string prints it in
// the signed text, and whether it is the one understood version, 1. Unknown
// versions are ignored (forward-compat). Python tests membership in {1}, and
// 1 == 1.0 == True there, so all three are accepted and print differently.
func identityVersion(v any) (string, bool) {
	switch n := v.(type) {
	case bool:
		return "True", n
	case int:
		return "1", n == 1
	case int64:
		return "1", n == 1
	case float64:
		return "1.0", n == 1
	case json.Number:
		if n == "1" {
			return "1", true
		}
		f, err := n.Float64()
		return "1.0", err == nil && f == 1
	}
	return "", false
}

// firstNonempty returns the first non-empty string among values.
func firstNonempty(values ...string) string {
	for _, v := range values {
		if v != "" {
			return v
		}
	}
	return ""
}

// strOrNone coerces value to a non-empty stripped string, else "" (the Go
// stand-in for Python's None), mirroring _identity._str_or_none.
func strOrNone(value any) string {
	s, ok := value.(string)
	if !ok {
		return ""
	}
	return strings.TrimSpace(s)
}

// nameFromSubject extracts a display-friendly name from a subject like
// "sre:alice" → "alice", mirroring _identity._name_from_subject. A subject
// with no colon is used verbatim; an empty after-colon tail yields "".
func nameFromSubject(subject string) string {
	if !strings.Contains(subject, ":") {
		return strings.TrimSpace(subject)
	}
	_, tail, _ := strings.Cut(subject, ":")
	return strings.TrimSpace(tail)
}
