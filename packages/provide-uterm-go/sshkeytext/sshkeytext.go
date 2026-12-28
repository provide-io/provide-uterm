//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package sshkeytext reads the line of a public SSH key, and the names people give to
// things. Port of provide.uterm.server.ssh_key_text.
//
// A person pastes the content of id_ed25519.pub. What is taken and what is refused is in
// docs/decisions/ard-ssh-gateway-login.md, and the corpus `sshkeys` holds every port to it. Whether
// the point of an elliptic key is on its curve is not asked: with a point that is not,
// nobody can log in.
package sshkeytext

import (
	"bytes"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"math/big"
	"regexp"
	"slices"
	"strings"
	"unicode/utf8"
)

const (
	// MaxLineBytes is the longest line that is read, in bytes of UTF-8.
	MaxLineBytes = 16 * 1024
	// MinRSABits and MaxRSABits are the sizes an RSA key may have.
	MinRSABits = 3072
	MaxRSABits = 16384
	// MaxNameChars is the longest name of a key, in code points.
	MaxNameChars = 64

	rsa = "ssh-rsa"
	dsa = "ssh-dss"
)

// shape is what follows the type in the key of a type that is taken.
type shape struct {
	curve    string // "" for one that names none
	length   int    // of its point
	hardware bool   // whether the name of an application follows
}

var shapes = map[string]shape{
	"ssh-ed25519":                        {"", 32, false},
	"sk-ssh-ed25519@openssh.com":         {"", 32, true},
	"ecdsa-sha2-nistp256":                {"nistp256", 65, false},
	"ecdsa-sha2-nistp384":                {"nistp384", 97, false},
	"ecdsa-sha2-nistp521":                {"nistp521", 133, false},
	"sk-ecdsa-sha2-nistp256@openssh.com": {"nistp256", 65, true},
}

// Error is why a text is no key to log in with; Reason is its name in the corpus and the
// text is for the person who sent it.
type Error struct{ Reason string }

func (e Error) Error() string { return messages[e.Reason] }

var messages = map[string]string{
	"size": "the public key is longer than 16 KiB",
	"private": "this is a private key, which nobody but its owner may see: make a new key pair," +
		" and add the file that ends in .pub",
	"lines":       "a public key is one line",
	"characters":  "the public key holds control characters",
	"empty":       "the public key is empty",
	"dsa":         "DSA keys are not taken",
	"certificate": "certificates are not taken: add the key itself",
	"options":     "the line starts with options: add the key without them",
	"type": "this is no public key of a type that is taken: ssh-ed25519, ecdsa-sha2-nistp256/384/521," +
		" their sk- forms, and ssh-rsa from 3072 bits",
	"damaged":  "the public key is damaged: copy the whole line of the file that ends in .pub",
	"rsa_size": "an RSA key needs 3072 to 16384 bits",
}

var (
	certificate = regexp.MustCompile(`^.+-cert-v[0-9]+@openssh\.com$`)
	controls    = regexp.MustCompile(`[\x00-\x08\x0a-\x1f\x7f]`)
	// unseen is what can hide or turn around the text beside it: the controls of ASCII
	// and Latin-1, the breaks of lines and paragraphs, and the marks of direction.
	unseen = regexp.MustCompile(`[\x00-\x1f\x7f-\x{9f}\x{200e}\x{200f}\x{2028}-\x{202e}\x{2066}-\x{2069}]`)
)

// PublicKey is a public key without its comment.
type PublicKey struct{ Type, Text, Fingerprint string }

// Parse is the key in line, as in id_ed25519.pub, or an [Error].
func Parse(line string) (PublicKey, error) {
	if len(line) > MaxLineBytes {
		return PublicKey{}, Error{"size"}
	}
	if strings.Contains(line, "PRIVATE KEY-") {
		return PublicKey{}, Error{"private"}
	}
	line = strings.Trim(line, " \t\r\n")
	if strings.ContainsAny(line, "\r\n") {
		return PublicKey{}, Error{"lines"}
	}
	if controls.MatchString(line) {
		return PublicKey{}, Error{"characters"}
	}
	fields := strings.FieldsFunc(line, func(one rune) bool { return one == ' ' || one == '\t' })
	if len(fields) == 0 {
		return PublicKey{}, Error{"empty"}
	}
	if !IsTaken(fields[0]) {
		return PublicKey{}, Error{whyNot(fields)}
	}
	if len(fields) == 1 {
		return PublicKey{}, Error{"damaged"}
	}
	// Another spelling of the same bytes would be the same key under another text.
	blob, err := base64.StdEncoding.Strict().DecodeString(fields[1])
	if err != nil {
		return PublicKey{}, Error{"damaged"}
	}
	if reason := check(fields[0], blob); reason != "" {
		return PublicKey{}, Error{reason}
	}
	return PublicKey{Type: fields[0], Text: fields[0] + " " + fields[1], Fingerprint: Fingerprint(blob)}, nil
}

// IsTaken reports whether a server takes keys of that type at all.
func IsTaken(keyType string) bool { return shapes[keyType].length > 0 || keyType == rsa }

// Fingerprint is the fingerprint of a key in SSH's own form, as ssh-keygen writes it.
func Fingerprint(blob []byte) string {
	digest := sha256.Sum256(blob)
	return "SHA256:" + base64.RawStdEncoding.EncodeToString(digest[:])
}

// CleanName is text without the spaces around it, if it can name anything.
func CleanName(text string) (string, bool) {
	name := strings.Trim(text, " ")
	return name, IsPlainText(name, MaxNameChars)
}

// IsPlainText reports whether text can name something: not empty, not too long, no
// controls, no space around it.
func IsPlainText(text string, maxChars int) bool {
	return text != "" && utf8.ValidString(text) && utf8.RuneCountInString(text) <= maxChars &&
		text == strings.Trim(text, " ") && !unseen.MatchString(text)
}

// WithoutControls is text without what a terminal would act on or a reader would not see.
func WithoutControls(text string) string { return unseen.ReplaceAllString(text, "") }

// whyNot is why a line whose first field is no type that is taken is refused.
func whyNot(fields []string) string {
	switch {
	case fields[0] == dsa:
		return "dsa"
	case certificate.MatchString(fields[0]):
		return "certificate"
	case slices.ContainsFunc(fields[1:], func(field string) bool {
		return IsTaken(field) || field == dsa || certificate.MatchString(field)
	}):
		return "options"
	}
	return "type"
}

// check is what is wrong with blob as a key of that type, "" for nothing.
func check(keyType string, blob []byte) string {
	parts, whole := stringsIn(blob)
	if !whole || len(parts) == 0 || string(parts[0]) != keyType {
		return "damaged"
	}
	parts = parts[1:]
	if keyType == rsa {
		return checkRSA(parts)
	}
	want := shapes[keyType]
	if want.curve != "" {
		if len(parts) == 0 || string(parts[0]) != want.curve {
			return "damaged"
		}
		parts = parts[1:]
	}
	count := 1
	if want.hardware {
		count = 2
	}
	if len(parts) != count || len(parts[0]) != want.length || want.curve != "" && parts[0][0] != 4 {
		return "damaged"
	}
	return ""
}

// stringsIn are the strings that blob is made of; each has its length before it.
func stringsIn(blob []byte) (parts [][]byte, whole bool) {
	for len(blob) > 0 {
		if len(blob) < 4 {
			return nil, false
		}
		length := uint64(binary.BigEndian.Uint32(blob))
		blob = blob[4:]
		if uint64(len(blob)) < length {
			return nil, false
		}
		parts, blob = append(parts, blob[:length]), blob[length:]
	}
	return parts, true
}

func checkRSA(parts [][]byte) string {
	if len(parts) != 2 {
		return "damaged"
	}
	numbers := [2]*big.Int{}
	for i, part := range parts {
		number := new(big.Int).SetBytes(part)
		// The one spelling of a positive number: a zero before a first bit that is set,
		// and no other. An even one is no part of a key.
		if !bytes.Equal(part, number.FillBytes(make([]byte, number.BitLen()/8+1))) || number.Bit(0) == 0 {
			return "damaged"
		}
		numbers[i] = number
	}
	if exponent := numbers[0]; exponent.BitLen() < 2 || exponent.BitLen() > 24 {
		return "damaged"
	}
	if bits := numbers[1].BitLen(); bits < MinRSABits || bits > MaxRSABits {
		return "rsa_size"
	}
	return ""
}
