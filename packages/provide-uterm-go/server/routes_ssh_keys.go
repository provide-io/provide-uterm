//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"net/http"
	"slices"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaylogin"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
)

// maxSubjectChars is the longest name an admin may give a key to.
const maxSubjectChars = 256

// sshKeyShown is a key as the routes show it.
type sshKeyShown struct {
	Fingerprint string   `json:"fingerprint"`
	PublicKey   string   `json:"public_key"`
	KeyType     string   `json:"key_type"`
	Name        string   `json:"name"`
	SubjectID   string   `json:"subject_id"`
	TenantID    *string  `json:"tenant_id"`
	Role        string   `json:"role"`
	CreatedAt   float64  `json:"created_at"`
	CreatedBy   string   `json:"created_by"`
	LastSeenAt  float64  `json:"last_seen_at"`
	LastUsedAt  *float64 `json:"last_used_at"`
	ExpiresAt   *float64 `json:"expires_at"`
	// Refused is why it opens nothing now, null if it does.
	Refused *string `json:"refused"`
}

func (s *Server) shownKey(record *cp.SSHKeyRecord) sshKeyShown {
	shown := sshKeyShown{
		Fingerprint: record.Fingerprint, PublicKey: record.PublicKey, KeyType: record.KeyType, Name: record.Name,
		SubjectID: record.SubjectID, TenantID: textOrNil(record.TenantID), Role: record.Role,
		CreatedAt: record.CreatedAt, CreatedBy: record.CreatedBy, LastSeenAt: record.LastSeenAt,
		LastUsedAt: numberOrNil(record.LastUsedAt), ExpiresAt: numberOrNil(record.ExpiresAt),
	}
	if why := s.logins.Keys.WhyRefused(record); why != "" {
		shown.Refused = &why
	}
	return shown
}

func textOrNil(text cp.NullString) *string {
	if !text.Valid {
		return nil
	}
	return &text.String
}

func numberOrNil(number cp.NullFloat) *float64 {
	if !number.Valid {
		return nil
	}
	return &number.Float64
}

// auditKey records what the caller of r did with an SSH key.
func (s *Server) auditKey(r *http.Request, action string, record *cp.SSHKeyRecord, detail map[string]any) {
	detail["fingerprint"], detail["subject"] = record.Fingerprint, record.SubjectID
	detail["tenant_id"], detail["name"] = nullable(textOrNil(record.TenantID)), record.Name
	s.audit(r, action, "", nil, detail)
}

// keysFailed answers for keys that could not be read or written.
func (s *Server) keysFailed(w http.ResponseWriter, err error) {
	s.logger.Error("ssh_keys_failed", "error", err)
	detailError(w, http.StatusInternalServerError, "Internal Server Error")
}

// handleListSSHKeys lists the caller's own keys or, for an admin who asks, those of their
// tenant: all, if they have none.
func (s *Server) handleListSSHKeys(w http.ResponseWriter, r *http.Request) {
	caller, all := principalOf(r), false
	if given := r.URL.Query()["all"]; len(given) > 0 {
		var err error
		if all, err = serverconfig.LaxBool(given[len(given)-1]); err != nil {
			detailError(w, http.StatusUnprocessableEntity, "all: "+err.Error())
			return
		}
	}
	if all && !s.deps.Authz.IsAdmin(caller) {
		detailError(w, http.StatusForbidden, "admin role required")
		return
	}
	records, err := s.logins.Keys.ListFor(r.Context(), caller, all)
	if err != nil {
		s.keysFailed(w, err)
		return
	}
	shown := make([]sshKeyShown, len(records))
	for i := range records {
		shown[i] = s.shownKey(&records[i])
	}
	writeJSON(w, http.StatusOK, shown)
}

// handleAddSSHKey registers a key: the caller's own or, if they are an admin, somebody
// else's.
func (s *Server) handleAddSSHKey(w http.ResponseWriter, r *http.Request) {
	caller := principalOf(r)
	raw, _ := io.ReadAll(r.Body) // the length of which is judged by now
	r.Body = io.NopCloser(bytes.NewReader(raw))
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	withoutBrokenTexts(body, raw)
	if !gatewaylogin.IsOrdinarySignIn(caller) || hasAPIKey(r) {
		detailError(w, http.StatusForbidden, "sign in yourself to add an SSH key")
		return
	}
	given, unknown := false, false
	for name := range body {
		given = given || slices.Contains([]string{"subject", "role", "expires_in_s"}, name)
		unknown = unknown || !slices.Contains([]string{"public_key", "name", "subject", "role", "expires_in_s"}, name)
	}
	if given && !s.deps.Authz.IsAdmin(caller) {
		detailError(w, http.StatusForbidden, "admin role required")
		return
	}
	if unknown {
		detailError(w, http.StatusUnprocessableEntity, "only public_key, name, subject, role and expires_in_s are taken")
		return
	}
	key, name, err := namedKey(body)
	var owner gatewaylogin.Owner
	if err == nil && given {
		owner, err = keyOwner(body)
	}
	if err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	var record cp.SSHKeyRecord
	if given {
		record, err = s.logins.Keys.AddFor(r.Context(), caller, key, name, owner)
	} else {
		record, err = s.logins.Keys.AddOwn(r.Context(), caller, key, name)
	}
	var tooMany gatewaylogin.TooManyKeysError
	switch {
	case errors.Is(err, gatewaylogin.ErrKeyTaken) || errors.As(err, &tooMany):
		detailError(w, http.StatusConflict, err.Error())
		return
	case err != nil:
		s.keysFailed(w, err)
		return
	}
	shown := s.shownKey(&record)
	s.auditKey(r, "ssh_key.add", &record, map[string]any{"role": record.Role, "expires_at": shown.ExpiresAt})
	writeJSON(w, http.StatusOK, shown)
}

// withoutBrokenTexts takes a text out of body, read from raw, that holds half of a
// surrogate pair. The reader of JSON has put another character into its place.
func withoutBrokenTexts(body map[string]any, raw []byte) {
	if !controlchannel.HasLoneSurrogate(string(raw)) {
		return
	}
	var members map[string]json.RawMessage
	_ = json.Unmarshal(raw, &members) // which was an object
	for name, member := range members {
		if controlchannel.HasLoneSurrogate(string(member)) {
			body[name] = nil
		}
	}
}

func namedKey(body map[string]any) (key sshkeytext.PublicKey, name string, err error) {
	line, isText := body["public_key"].(string)
	if !isText {
		return key, "", errors.New("public_key must be the line of a public key")
	}
	if key, err = sshkeytext.Parse(line); err != nil {
		return key, "", err
	}
	given, _ := body["name"].(string)
	name, ok := sshkeytext.CleanName(given)
	if !ok {
		return key, "", fmt.Errorf("name must be 1 to %d visible characters", sshkeytext.MaxNameChars)
	}
	return key, name, nil
}

// keyOwner is whom an admin gives a key to, what it may do and for how long: all of it
// has to be said.
func keyOwner(body map[string]any) (owner gatewaylogin.Owner, err error) {
	owner.SubjectID, _ = body["subject"].(string)
	if !sshkeytext.IsPlainText(owner.SubjectID, maxSubjectChars) || gatewaylogin.IsNobodys(owner.SubjectID) {
		return owner, errors.New("subject must name the person or the program")
	}
	owner.Role, _ = body["role"].(string)
	if !slices.Contains(gatewaylogin.Roles, owner.Role) {
		return owner, errors.New("role must be viewer, operator or admin")
	}
	seconds, _ := body["expires_in_s"].(float64)
	if seconds < gatewaylogin.MinKeyLifetimeS || seconds > gatewaylogin.MaxKeyLifetimeS || seconds != math.Trunc(seconds) {
		return owner, fmt.Errorf("expires_in_s must be a whole number from %d to %d",
			gatewaylogin.MinKeyLifetimeS, gatewaylogin.MaxKeyLifetimeS)
	}
	owner.ExpiresInS = int(seconds)
	return owner, nil
}

// handleRemoveSSHKey removes a key, and ends what was opened with it.
func (s *Server) handleRemoveSSHKey(w http.ResponseWriter, r *http.Request) {
	caller, fingerprint := principalOf(r), r.PathValue("fingerprint")
	asAdmin := s.deps.Authz.IsAdmin(caller)
	if !asAdmin && !gatewaylogin.IsOrdinarySignIn(caller) {
		detailError(w, http.StatusForbidden, "sign in yourself to remove an SSH key")
		return
	}
	record, err := s.logins.Keys.Remove(r.Context(), fingerprint, caller, asAdmin)
	if err != nil {
		s.keysFailed(w, err)
		return
	}
	if record == nil {
		detailError(w, http.StatusNotFound, "unknown SSH key")
		return
	}
	s.auditKey(r, "ssh_key.remove", record, map[string]any{})
	if err := s.logins.Recheck(r.Context()); err != nil {
		s.keysFailed(w, err)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "fingerprint": fingerprint})
}

func (s *Server) handleSSHKeysPage(w http.ResponseWriter, r *http.Request) {
	s.setPageCookies(w, r, principalOf(r).Name(), "operator", isSecureRequest(r))
	writePage(w, s.ui.sshKeysPageHTML(s.cfg.Server.Title, s.cfg.UI.AssetsPath, s.cfg.UI.PagesPrefix()))
}
