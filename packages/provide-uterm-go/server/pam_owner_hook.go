//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"errors"
	"math"
	"net"
	"net/http"
	"regexp"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// The capture-owner hook: with pam.capture_owner = "hook" the server asks an
// operator's endpoint who owns a login. The answer arrives with no administrator
// behind it, so it is held to more than an administrator's own update is. Any
// failure leaves the session without an owner, for an administrator to give it
// one, and is not retried. Port of pam_owner_hook.

// ownerPattern is an owner that the hook may name.
var ownerPattern = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._:@-]{0,127}$`)

// shareSubjectPrefix starts the subject of a share viewer; an owner of that
// shape would give owner rights to a share token.
const shareSubjectPrefix = "share:"

// publicKeyLine is a key in SSH_AUTH_INFO_0: publickey, its type, its blob.
var publicKeyLine = regexp.MustCompile(`^publickey ([A-Za-z0-9@.-]{1,64}) ([A-Za-z0-9+/]+={0,2})$`)

// maxKeyBlob bounds the base64 of a key's blob, its padding not counted.
const maxKeyBlob = 4096

// maxLoginKeys bounds how many of a login's keys the hook is told of.
const maxLoginKeys = 4

type sshKey struct {
	KeyType     string `json:"key_type"`
	Fingerprint string `json:"fingerprint"`
}

type ownerQuestion struct {
	Version   int        `json:"version"`
	Action    string     `json:"action"`
	Nonce     string     `json:"nonce"`
	SessionID string     `json:"session_id"`
	Login     ownerLogin `json:"login"`
	SSHKeys   []sshKey   `json:"ssh_keys"`
	Adopted   bool       `json:"adopted"`
}

type ownerLogin struct {
	Username   string  `json:"username"`
	TTY        *string `json:"tty"`
	PID        int     `json:"pid"`
	StartTicks *int64  `json:"start_ticks"`
}

// nonZero is a pointer to value, nil for the zero value.
func nonZero[T comparable](value T) *T {
	var zero T
	if value == zero {
		return nil
	}
	return &value
}

// captureOwnerHook is the hook that cfg names, nil when it names none.
func captureOwnerHook(cfg serverconfig.PamConfig, guard *EgressGuard) *serverauth.SignedWebhook {
	url, secret := cfg.CaptureOwnerHookURL, cfg.CaptureOwnerHookSecret              // pragma: allowlist secret
	if cfg.CaptureOwner != "hook" || url == nil || secret == nil || *secret == "" { // pragma: allowlist secret
		return nil
	}
	hook := serverauth.NewSignedWebhook(*url, *secret, cfg.CaptureOwnerHookTimeoutS, guard.Guard)
	clock := hook.Now
	hook.Now = func() float64 { return math.Floor(clock()) }
	return hook
}

// fingerprintSSHKeys fingerprints a login's public keys as OpenSSH does. A line
// that is no key, or whose blob is of another type than it says, is dropped.
func fingerprintSSHKeys(lines []string) []sshKey {
	keys := []sshKey{}
	for _, line := range lines[:min(len(lines), maxLoginKeys)] {
		match := publicKeyLine.FindStringSubmatch(line)
		if match == nil || len(strings.TrimRight(match[2], "=")) > maxKeyBlob {
			continue
		}
		blob, err := base64.StdEncoding.DecodeString(match[2])
		if err != nil || blobKeyType(blob) != match[1] {
			continue
		}
		digest := sha256.Sum256(blob)
		keys = append(keys, sshKey{KeyType: match[1], Fingerprint: "SHA256:" + base64.RawStdEncoding.EncodeToString(digest[:])})
	}
	return keys
}

// blobKeyType is the key type that a public-key blob starts with, after four
// bytes of its length; empty for a blob that ends before it does.
func blobKeyType(blob []byte) string {
	const prefix = 4
	if len(blob) < prefix {
		return ""
	}
	length := uint64(binary.BigEndian.Uint32(blob))
	if length > uint64(len(blob)-prefix) {
		return ""
	}
	return string(blob[prefix : prefix+length])
}

// errOwnerHook is why the hook has named no owner: one word for the log, which
// quotes nothing of the answer.
type errOwnerHook string

func (e errOwnerHook) Error() string { return string(e) }

// askOwner asks the hook who owns the login, and returns what of the session it
// decides: owner, visibility, both or neither.
func (p *PamIntegration) askOwner(ctx context.Context, ev pty.PamEvent, sessionID string, adopted bool) (map[string]any, error) {
	if p.owner == nil {
		return nil, errOwnerHook("not_configured")
	}
	random := make([]byte, 16)
	_, _ = rand.Read(random)
	nonce := base64.RawURLEncoding.EncodeToString(random)
	// Of plain fields, so this cannot fail.
	body, _ := json.Marshal(ownerQuestion{
		Version: 1, Action: "capture_owner", Nonce: nonce, SessionID: sessionID,
		Login:   ownerLogin{Username: ev.Username, TTY: nonZero(ev.TTY), PID: ev.PID, StartTicks: nonZero(ev.StartTicks)},
		SSHKeys: fingerprintSSHKeys(ev.SSHAuthInfo),
		Adopted: adopted,
	})
	answer, err := p.owner.PostOnce(ctx, body, nonce)
	var blocked *EgressBlockedError
	var network net.Error
	switch {
	case errors.As(err, &blocked):
		return nil, errOwnerHook("egress_blocked")
	case errors.As(err, &network) && network.Timeout():
		return nil, errOwnerHook("timeout")
	case err != nil:
		return nil, errOwnerHook("connection_refused")
	case answer.Status != http.StatusOK:
		return nil, errOwnerHook("status_" + strconv.Itoa(answer.Status))
	case !answer.Signed:
		return nil, errOwnerHook("signature_invalid")
	}
	return readOwnerAnswer(answer.Body, nonce)
}

// readOwnerAnswer validates what the hook said to the request that nonce marks.
func readOwnerAnswer(body []byte, nonce string) (map[string]any, error) {
	var decoded any
	if boundedjson.Unmarshal(body, &decoded) != nil {
		return nil, errOwnerHook("body_unparseable")
	}
	data, isObject := decoded.(map[string]any)
	if !isObject {
		return nil, errOwnerHook("body_not_object")
	}
	if data["nonce"] != nonce {
		return nil, errOwnerHook("nonce_mismatch")
	}
	owner, named := data["owner"].(string)
	if !named && data["owner"] != nil {
		return nil, errOwnerHook("owner_not_string")
	}
	visibility, chosen := data["visibility"].(string)
	if !chosen && data["visibility"] != nil {
		return nil, errOwnerHook("visibility_not_string")
	}
	decided := map[string]any{}
	if named {
		switch {
		case strings.HasPrefix(owner, shareSubjectPrefix):
			return nil, errOwnerHook("owner_share_prefix")
		case !ownerPattern.MatchString(owner):
			return nil, errOwnerHook("owner_pattern")
		}
		decided["owner"] = owner
	}
	if chosen {
		switch visibility {
		case "private", "operator":
			decided["visibility"] = visibility
		case "public":
			// It is asked who owns a login, not to show it to everybody.
			return nil, errOwnerHook("visibility_public")
		default:
			return nil, errOwnerHook("visibility_invalid")
		}
	}
	return decided, nil
}

// resolveOwner gives a capture session the owner and visibility that the hook
// answers with. Port of _resolve_owner_via_hook.
func (p *PamIntegration) resolveOwner(ctx context.Context, ev pty.PamEvent, sessionID string, adopted bool) {
	count := func(name string) {
		if p.OnMetric != nil {
			p.OnMetric(name, 1)
		}
	}
	decided, err := p.askOwner(ctx, ev, sessionID, adopted)
	if err != nil {
		p.logger.Warn("pam_capture_owner_hook_failed", "session_id", sessionID, "reason", err.Error())
		count("pam_capture_owner_hook_failed_total")
		return
	}
	if len(decided) == 0 {
		return // The login has no owner, says the hook.
	}
	if _, err := p.registry.UpdateSession(ctx, sessionID, decided); err != nil {
		// The login may have ended while the hook was asked.
		p.logger.Warn("pam_capture_owner_hook_patch_failed", "session_id", sessionID, "error", err)
		count("pam_capture_owner_hook_failed_total")
		return
	}
	p.logger.Info("pam_capture_owner_hook_resolved", "session_id", sessionID, "owner", decided["owner"])
	count("pam_capture_owner_hook_success_total")
}
