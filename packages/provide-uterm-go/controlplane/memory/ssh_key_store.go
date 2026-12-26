//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package memory

import (
	"cmp"
	"context"
	"slices"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
)

// sshKeyStore is the in-memory SSHKeyStore. Port of
// control.plane.memory.ssh_key_store.MemorySshKeyStore.
type sshKeyStore struct{ state *State }

func (s *sshKeyStore) AddSSHKey(_ context.Context, rec cp.SSHKeyRecord) (bool, error) {
	if _, taken := s.state.SSHKeys[rec.Fingerprint]; taken {
		return false, nil
	}
	s.state.SSHKeys[rec.Fingerprint] = rec
	return true, nil
}

func (s *sshKeyStore) UpdateSSHKey(_ context.Context, rec cp.SSHKeyRecord) (bool, error) {
	stored, ok := s.state.SSHKeys[rec.Fingerprint]
	if !ok {
		return false, nil
	}
	stored.Role, stored.LastSeenAt, stored.LastUsedAt = rec.Role, rec.LastSeenAt, rec.LastUsedAt
	s.state.SSHKeys[rec.Fingerprint] = stored
	return true, nil
}

func (s *sshKeyStore) GetSSHKey(_ context.Context, fingerprint string) (*cp.SSHKeyRecord, error) {
	rec, ok := s.state.SSHKeys[fingerprint]
	if !ok {
		return nil, nil
	}
	return &rec, nil
}

func (s *sshKeyStore) ListSSHKeys(
	_ context.Context, tenantID cp.NullString, subjectID string,
) ([]cp.SSHKeyRecord, error) {
	return s.those(func(rec cp.SSHKeyRecord) bool {
		return rec.TenantID == tenantID && (subjectID == "" || rec.SubjectID == subjectID)
	}), nil
}

func (s *sshKeyStore) ListEverySSHKey(context.Context) ([]cp.SSHKeyRecord, error) {
	return s.those(func(cp.SSHKeyRecord) bool { return true }), nil
}

func (s *sshKeyStore) those(wanted func(cp.SSHKeyRecord) bool) []cp.SSHKeyRecord {
	found := []cp.SSHKeyRecord{}
	for _, rec := range s.state.SSHKeys {
		if wanted(rec) {
			found = append(found, rec)
		}
	}
	slices.SortFunc(found, func(one, other cp.SSHKeyRecord) int {
		return cmp.Or(cmp.Compare(one.CreatedAt, other.CreatedAt), cmp.Compare(one.Fingerprint, other.Fingerprint))
	})
	return found
}

func (s *sshKeyStore) CountSSHKeys(context.Context) (int, error) { return len(s.state.SSHKeys), nil }

func (s *sshKeyStore) DeleteSSHKey(_ context.Context, fingerprint string) (bool, error) {
	_, was := s.state.SSHKeys[fingerprint]
	delete(s.state.SSHKeys, fingerprint)
	return was, nil
}
