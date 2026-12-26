//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sqlite

import (
	"context"
	"database/sql"
	"errors"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
)

// sshKeyStore is the SQLite SSHKeyStore. Port of
// control.plane.sqlite.ssh_key_store.SqliteSshKeyStore.
type sshKeyStore struct{ conn *sql.Conn }

const selectSSHKeys = `SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role, ` +
	`created_at, created_by, last_seen_at, last_used_at, expires_at FROM cp_ssh_keys`

const oldestFirst = ` ORDER BY created_at, fingerprint`

func (s *sshKeyStore) changed(ctx context.Context, query string, args ...any) (bool, error) {
	result, err := s.conn.ExecContext(ctx, query, args...)
	if err != nil {
		return false, err
	}
	rows, err := result.RowsAffected()
	return rows > 0, err
}

func (s *sshKeyStore) AddSSHKey(ctx context.Context, rec cp.SSHKeyRecord) (bool, error) {
	return s.changed(ctx, `
            INSERT INTO cp_ssh_keys(
                fingerprint, public_key, key_type, name, subject_id, tenant_id, role,
                created_at, created_by, last_seen_at, last_used_at, expires_at)
            VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(fingerprint) DO NOTHING
            `,
		rec.Fingerprint, rec.PublicKey, rec.KeyType, rec.Name, rec.SubjectID, rec.TenantID, rec.Role,
		rec.CreatedAt, rec.CreatedBy, rec.LastSeenAt, rec.LastUsedAt, rec.ExpiresAt)
}

func (s *sshKeyStore) UpdateSSHKey(ctx context.Context, rec cp.SSHKeyRecord) (bool, error) {
	return s.changed(ctx,
		"UPDATE cp_ssh_keys SET role = ?, last_seen_at = ?, last_used_at = ? WHERE fingerprint = ?",
		rec.Role, rec.LastSeenAt, rec.LastUsedAt, rec.Fingerprint)
}

func scanSSHKey(row interface{ Scan(...any) error }) (rec cp.SSHKeyRecord, err error) {
	err = row.Scan(&rec.Fingerprint, &rec.PublicKey, &rec.KeyType, &rec.Name, &rec.SubjectID, &rec.TenantID,
		&rec.Role, &rec.CreatedAt, &rec.CreatedBy, &rec.LastSeenAt, &rec.LastUsedAt, &rec.ExpiresAt)
	return rec, err
}

func (s *sshKeyStore) GetSSHKey(ctx context.Context, fingerprint string) (*cp.SSHKeyRecord, error) {
	rec, err := scanSSHKey(s.conn.QueryRowContext(ctx, selectSSHKeys+" WHERE fingerprint = ?", fingerprint))
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	return &rec, nil
}

func (s *sshKeyStore) ListSSHKeys(
	ctx context.Context, tenantID cp.NullString, subjectID string,
) ([]cp.SSHKeyRecord, error) {
	return s.list(ctx, selectSSHKeys+" WHERE tenant_id IS ? AND (? = '' OR subject_id = ?)"+oldestFirst,
		tenantID, subjectID, subjectID)
}

func (s *sshKeyStore) ListEverySSHKey(ctx context.Context) ([]cp.SSHKeyRecord, error) {
	return s.list(ctx, selectSSHKeys+oldestFirst)
}

func (s *sshKeyStore) list(ctx context.Context, query string, args ...any) ([]cp.SSHKeyRecord, error) {
	rows, err := s.conn.QueryContext(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	found := []cp.SSHKeyRecord{}
	for rows.Next() {
		rec, err := scanSSHKey(rows)
		if err != nil {
			return nil, err
		}
		found = append(found, rec)
	}
	return found, rows.Err()
}

func (s *sshKeyStore) CountSSHKeys(ctx context.Context) (count int, err error) {
	err = s.conn.QueryRowContext(ctx, "SELECT COUNT(*) FROM cp_ssh_keys").Scan(&count)
	return count, err
}

func (s *sshKeyStore) DeleteSSHKey(ctx context.Context, fingerprint string) (bool, error) {
	return s.changed(ctx, "DELETE FROM cp_ssh_keys WHERE fingerprint = ?", fingerprint)
}
