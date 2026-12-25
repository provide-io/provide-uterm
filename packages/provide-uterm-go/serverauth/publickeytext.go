//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/base64"
	"regexp"
	"slices"
	"strings"
	"unicode"
)

// Telling a public key from a shared secret. Both are configured as text in the
// same setting, and a public key taken for an HMAC secret lets anybody who has
// read it sign. Port of public_key_text.py.

// markedKey is a PEM or SSH2 header anywhere, or an OpenSSH public key.
var markedKey = regexp.MustCompile(
	`----[- ]BEGIN |^[\s\v\x1c-\x1f\x85\p{Z}]*(ssh-(rsa|dss|ed25519)|ecdsa-sha2-nistp\d+|sk-(ssh|ecdsa)-\S+)[\s\v\x1c-\x1f\x85\p{Z}]`)

// The DER tags that public keys and certificates are made of.
const (
	derInteger   = 0x02
	derBitString = 0x03
	derOID       = 0x06
	derSequence  = 0x30
)

// isPublicKeyText reports whether text is, or holds, a key anybody may know.
func isPublicKeyText(text string) bool {
	return markedKey.MatchString(text) || isPublicDER(fromBase64(text))
}

// isSpace is what Python strips and splits at.
func isSpace(r rune) bool { return unicode.IsSpace(r) || 0x1c <= r && r <= 0x1f }

func strip(text string) string { return strings.TrimFunc(text, isSpace) }

// isBlank reports whether a secret is missing. Whitespace is none: anybody can
// guess it.
func isBlank(secret *string) bool { return strip(value(secret)) == "" }

var urlSafe = strings.NewReplacer("-", "+", "_", "/")

// fromBase64 returns what text spells in either base64 alphabet, padded or not,
// and nothing if it spells nothing.
func fromBase64(text string) []byte {
	digits := strings.TrimRight(strings.Join(strings.FieldsFunc(text, isSpace), ""), "=")
	data, err := base64.RawStdEncoding.DecodeString(urlSafe.Replace(digits))
	if err != nil {
		return nil
	}
	return data
}

type derElement struct {
	tag     byte
	content []byte
}

// derElements returns the DER elements data consists of, and none unless they
// fill it.
func derElements(data []byte) []derElement {
	var found []derElement
	for len(data) > 0 {
		if len(data) < 2 {
			return nil
		}
		tag, size, start := data[0], int(data[1]), 2
		if size >= 0x80 {
			start += size - 0x80
			if start > len(data) {
				return nil
			}
			size = 0
			for _, digit := range data[2:start] {
				if size = size<<8 | int(digit); size > len(data) {
					return nil
				}
			}
		}
		if size > len(data)-start {
			return nil
		}
		found = append(found, derElement{tag, data[start : start+size]})
		data = data[start+size:]
	}
	return found
}

func derTags(elements []derElement) []byte {
	tags := make([]byte, len(elements))
	for i, element := range elements {
		tags[i] = element.tag
	}
	return tags
}

// isPublicDER reports whether data is a SubjectPublicKeyInfo, a PKCS #1 public
// key or a certificate.
func isPublicDER(data []byte) bool {
	outer := derElements(data)
	if !slices.Equal(derTags(outer), []byte{derSequence}) {
		return false
	}
	parts := derElements(outer[0].content)
	tags := derTags(parts)
	if slices.Equal(tags, []byte{derInteger, derInteger}) {
		return true
	}
	if !slices.Equal(tags, []byte{derSequence, derBitString}) &&
		!slices.Equal(tags, []byte{derSequence, derSequence, derBitString}) {
		return false
	}
	// The algorithm stands before the bits, and starts with its name.
	algorithm := derTags(derElements(parts[len(parts)-2].content))
	return len(algorithm) > 0 && algorithm[0] == derOID
}
