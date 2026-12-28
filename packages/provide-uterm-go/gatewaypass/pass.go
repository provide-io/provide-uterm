//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package gatewaypass is the pass that an SSH gateway makes for one request, and what a
// server believes of it. Port of provide.uterm.server.gateway_pass.
//
// A pass is a JWT that opens one door once: it says which gateway asks, which SSH key a
// person has proved to it, and from where. It never says who the person is or what they
// may do. The design is docs/decisions/ard-ssh-gateway-login.md; the corpus `gatewaypass` holds
// every port to the answers given here.
package gatewaypass

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/asn1"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"errors"
	"net/netip"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"
)

const (
	// Scheme is that of the Authorization header that carries a pass.
	Scheme    = "UtermGateway"
	algorithm = "ES256"
	mediaType = "uterm-gateway+jwt"

	// The doors, by the `act` that opens each.
	ActKey      = "key"
	ActSessions = "sessions"
	ActOpen     = "open"

	// KeysPage is where a person registers a key. A gateway names it to whoever it
	// refuses, and it does not know where the server has its other pages.
	KeysPage = "/app/ssh-keys"

	// MaxLifetimeS is the longest time a pass may be good for, MaxSkewS the most any
	// clock may be off by, and LifetimeS what a gateway gives the passes it makes.
	MaxLifetimeS = 60
	MaxSkewS     = 15
	// MaxAheadS is the most a gateway's clock may be ahead. For as long after its start a
	// server takes no pass, so this one is short.
	MaxAheadS = 3
	LifetimeS = 30
	// MaxUsed is how many used passes are remembered at once.
	MaxUsed = 100_000
	// MaxChars is the longest token that is read at all.
	MaxChars = 4096

	// maxSafeInteger is the largest number that every port reads exactly.
	maxSafeInteger = 1<<53 - 1

	coordinateBytes = 32
)

var (
	// At the start of a header, or of another one that a proxy has joined to it.
	schemeIn = regexp.MustCompile(`(?i:(?:^|,)[ \t]*` + Scheme + `(?:[ \t,]|$))`)

	gatewayID = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,62}$`)
	// 32 bytes in base64 without padding: the last character carries four bits.
	fingerprint = regexp.MustCompile(`^SHA256:[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]$`)

	webURL = regexp.MustCompile(`^([Hh][Tt][Tt][Pp][Ss]?)://(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._-]+)(?::([0-9]{1,5}))?` +
		`(?:/[^?#\\\x00-\x20\x{85}\p{Z}]*)?$`)
	portAtEnd = regexp.MustCompile(`:[0-9]+$`)
)

// Pass is what a pass says.
type Pass struct {
	Gateway     string
	Audience    string
	IssuedAt    int64
	ExpiresAt   int64
	ID          string
	Act         string
	Fingerprint string
	Address     string
	SessionID   string // with ActOpen only
}

// IsGatewayID reports whether text may name a gateway.
func IsGatewayID(text string) bool { return gatewayID.MatchString(text) }

// IsFingerprint reports whether text is the SHA-256 fingerprint of a key, as OpenSSH
// writes it.
func IsFingerprint(text string) bool { return fingerprint.MatchString(text) }

// Audience is the origin of address, which is what a pass for that server names: in
// lower case, without the port its scheme has anyway, an IPv6 address in its shortest
// form. What cannot be read, or holds a password, a query or a fragment, is an error
// that does not quote it.
func Audience(address string) (string, error) {
	parts := webURL.FindStringSubmatch(address)
	if parts == nil {
		return "", errors.New("must be an http(s) URL without a user, a query or a fragment")
	}
	scheme, host := strings.ToLower(parts[1]), strings.ToLower(parts[2])
	if inner, is6 := strings.CutPrefix(host, "["); is6 {
		ip, err := netip.ParseAddr(strings.TrimSuffix(inner, "]"))
		if err != nil || !ip.Is6() {
			return "", errors.New("holds an IPv6 address that is none")
		}
		host = "[" + ip.String() + "]"
	}
	usual := map[string]int{"http": 80, "https": 443}[scheme]
	port := usual
	if parts[3] != "" {
		port, _ = strconv.Atoi(parts[3]) // at most five digits
	}
	if port < 1 || port > 65535 {
		return "", errors.New("holds a port that is none")
	}
	if port == usual {
		return scheme + "://" + host, nil
	}
	return scheme + "://" + host + ":" + strconv.Itoa(port), nil
}

// IsSafeOrigin reports whether a pass may travel to origin: over TLS, or not leave this
// machine.
func IsSafeOrigin(origin string) bool {
	scheme, rest, _ := strings.Cut(origin, "://")
	return scheme == "https" || slices.Contains([]string{"localhost", "127.0.0.1", "[::1]"}, portAtEnd.ReplaceAllString(rest, ""))
}

// LoadKey is the public key of a gateway from its PEM. No error quotes it: whatever was
// pasted there may be a private key.
func LoadKey(text string) (*ecdsa.PublicKey, error) {
	block, _ := pem.Decode([]byte(strings.TrimSpace(text)))
	var info struct {
		Algorithm pkix.AlgorithmIdentifier
		Key       asn1.BitString
	}
	if block == nil || block.Type != "PUBLIC KEY" {
		return nil, errors.New("is not a public key in PEM")
	}
	if _, err := asn1.Unmarshal(block.Bytes, &info); err != nil {
		return nil, errors.New("is not a public key in PEM")
	}
	key, _ := x509.ParsePKIXPublicKey(block.Bytes) // which knows not every curve
	if p256, isEC := key.(*ecdsa.PublicKey); isEC && p256.Curve == elliptic.P256() {
		return p256, nil
	}
	return nil, errors.New("is not a P-256 key")
}

// Carries reports whether any of the Authorization headers is meant to be a pass.
func Carries(authorization []string) bool {
	return slices.ContainsFunc(authorization, schemeIn.MatchString)
}

// Order is what a gateway wants a pass for.
type Order struct {
	Gateway, Audience, Act, Fingerprint, Address string
	SessionID                                    string // with ActOpen
	Now                                          time.Time
}

// Make is the value of the Authorization header for one request.
func Make(key *ecdsa.PrivateKey, order Order) string {
	random := make([]byte, 16)
	_, _ = rand.Read(random) // which never fails
	claims := map[string]any{
		"iss": order.Gateway, "aud": order.Audience,
		"iat": order.Now.Unix(), "exp": order.Now.Unix() + LifetimeS,
		"jti": hex.EncodeToString(random),
		"act": order.Act, "fp": order.Fingerprint, "ip": order.Address,
	}
	if order.Act == ActOpen {
		claims["sid"] = order.SessionID
	}
	header, _ := json.Marshal(map[string]string{"alg": algorithm, "typ": mediaType})
	body, _ := json.Marshal(claims) // texts and numbers alone
	signed := base64.RawURLEncoding.EncodeToString(header) + "." + base64.RawURLEncoding.EncodeToString(body)
	digest := sha256.Sum256([]byte(signed))
	r, s, _ := ecdsa.Sign(rand.Reader, key, digest[:]) // which no P-256 key fails at
	signature := make([]byte, 2*coordinateBytes)
	r.FillBytes(signature[:coordinateBytes])
	s.FillBytes(signature[coordinateBytes:])
	return Scheme + " " + signed + "." + base64.RawURLEncoding.EncodeToString(signature)
}
