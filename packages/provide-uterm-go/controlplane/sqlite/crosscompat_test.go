//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sqlite_test

import (
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/sqlite"
)

// goldenExpected mirrors testdata/golden_py.json (produced by the Python
// backend). Field tags match the Python dataclass field names so the same JSON
// validates both the Python-created fixture and a Go-created DB.
type goldenExpected struct {
	Sessions      []goldenSession      `json:"sessions"`
	SessionTokens []goldenSessionToken `json:"session_tokens"`
	ResumeTokens  []goldenResumeToken  `json:"resume_tokens"`
	Approvals     []goldenApproval     `json:"approvals"`
	Leases        []goldenLease        `json:"leases"`
	SSHKeys       []goldenSSHKey       `json:"ssh_keys"`
	AuditHead     goldenAudit          `json:"audit_head"`
}

type goldenSession struct {
	SessionID      string   `json:"session_id"`
	DisplayName    string   `json:"display_name"`
	ConnectorType  string   `json:"connector_type"`
	Owner          *string  `json:"owner"`
	Visibility     string   `json:"visibility"`
	LifecycleState string   `json:"lifecycle_state"`
	CreatedAt      float64  `json:"created_at"`
	UpdatedAt      float64  `json:"updated_at"`
	DeletedAt      *float64 `json:"deleted_at"`
}

type goldenSessionToken struct {
	SessionID  string   `json:"session_id"`
	TokenKind  string   `json:"token_kind"`
	TokenValue string   `json:"token_value"`
	CreatedAt  float64  `json:"created_at"`
	ExpiresAt  *float64 `json:"expires_at"`
	RevokedAt  *float64 `json:"revoked_at"`
}

type goldenResumeToken struct {
	TokenValue     string   `json:"token_value"`
	SessionID      string   `json:"session_id"`
	Role           string   `json:"role"`
	CreatedAt      float64  `json:"created_at"`
	ExpiresAt      float64  `json:"expires_at"`
	WasHijackOwner bool     `json:"was_hijack_owner"`
	RevokedAt      *float64 `json:"revoked_at"`
	Holder         *string  `json:"holder"`
}

type goldenSSHKey struct {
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
}

type goldenApproval struct {
	ApprovalID  string   `json:"approval_id"`
	SessionID   string   `json:"session_id"`
	Command     string   `json:"command"`
	RequestedBy *string  `json:"requested_by"`
	State       string   `json:"state"`
	CreatedAt   float64  `json:"created_at"`
	ResolvedAt  *float64 `json:"resolved_at"`
	ResolvedBy  *string  `json:"resolved_by"`
}

type goldenLease struct {
	SessionID      string   `json:"session_id"`
	HijackID       string   `json:"hijack_id"`
	Owner          string   `json:"owner"`
	LeaseExpiresAt float64  `json:"lease_expires_at"`
	CreatedAt      float64  `json:"created_at"`
	DeletedAt      *float64 `json:"deleted_at"`
}

type goldenAudit struct {
	Seq        int64  `json:"seq"`
	RecordHash string `json:"record_hash"`
}

func nullStr(p *string) cp.NullString {
	if p == nil {
		return cp.NullStr()
	}
	return cp.Str(*p)
}

func nullFloat(p *float64) cp.NullFloat {
	if p == nil {
		return cp.NullFlt()
	}
	return cp.Float(*p)
}

// readAll loads every record the golden fixtures describe out of a DB via the Go
// engine and returns it as a goldenExpected for comparison.
func readAll(t *testing.T, path string, want goldenExpected) goldenExpected {
	t.Helper()
	ctx := context.Background()
	e := sqlite.New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: path})
	if err := e.Open(ctx); err != nil {
		t.Fatalf("open: %v", err)
	}
	defer func() { _ = e.Close(ctx) }()
	tx, err := e.Begin(ctx)
	if err != nil {
		t.Fatalf("begin: %v", err)
	}

	var got goldenExpected
	for _, s := range want.Sessions {
		rec, err := e.SessionStore(tx).Get(ctx, s.SessionID)
		if err != nil || rec == nil {
			t.Fatalf("session %s: %v", s.SessionID, err)
		}
		got.Sessions = append(got.Sessions, goldenSession{
			SessionID: rec.SessionID, DisplayName: rec.DisplayName, ConnectorType: rec.ConnectorType,
			Owner: ptrStr(rec.Owner), Visibility: rec.Visibility, LifecycleState: rec.LifecycleState,
			CreatedAt: rec.CreatedAt, UpdatedAt: rec.UpdatedAt, DeletedAt: ptrFloat(rec.DeletedAt),
		})
	}
	for _, st := range want.SessionTokens {
		rec, err := e.TokenStore(tx).GetSessionToken(ctx, st.SessionID, st.TokenKind)
		if err != nil || rec == nil {
			t.Fatalf("session token %s/%s: %v", st.SessionID, st.TokenKind, err)
		}
		got.SessionTokens = append(got.SessionTokens, goldenSessionToken{
			SessionID: rec.SessionID, TokenKind: rec.TokenKind, TokenValue: rec.TokenValue,
			CreatedAt: rec.CreatedAt, ExpiresAt: ptrFloat(rec.ExpiresAt), RevokedAt: ptrFloat(rec.RevokedAt),
		})
	}
	for _, rt := range want.ResumeTokens {
		rec, err := e.TokenStore(tx).GetResumeToken(ctx, rt.TokenValue)
		if err != nil || rec == nil {
			t.Fatalf("resume token %s: %v", rt.TokenValue, err)
		}
		got.ResumeTokens = append(got.ResumeTokens, goldenResumeToken{
			TokenValue: rec.TokenValue, SessionID: rec.SessionID, Role: rec.Role, CreatedAt: rec.CreatedAt,
			ExpiresAt: rec.ExpiresAt, WasHijackOwner: rec.WasHijackOwner, RevokedAt: ptrFloat(rec.RevokedAt),
			Holder: ptrStr(rec.Holder),
		})
	}
	for _, a := range want.Approvals {
		rec, err := e.ApprovalStore(tx).GetApproval(ctx, a.ApprovalID)
		if err != nil || rec == nil {
			t.Fatalf("approval %s: %v", a.ApprovalID, err)
		}
		got.Approvals = append(got.Approvals, goldenApproval{
			ApprovalID: rec.ApprovalID, SessionID: rec.SessionID, Command: rec.Command,
			RequestedBy: ptrStr(rec.RequestedBy), State: rec.State, CreatedAt: rec.CreatedAt,
			ResolvedAt: ptrFloat(rec.ResolvedAt), ResolvedBy: ptrStr(rec.ResolvedBy),
		})
	}
	for _, l := range want.Leases {
		rec, err := e.LeaseStore(tx).GetLease(ctx, l.SessionID)
		if err != nil || rec == nil {
			t.Fatalf("lease %s: %v", l.SessionID, err)
		}
		got.Leases = append(got.Leases, goldenLease{
			SessionID: rec.SessionID, HijackID: rec.HijackID, Owner: rec.Owner,
			LeaseExpiresAt: rec.LeaseExpiresAt, CreatedAt: rec.CreatedAt, DeletedAt: ptrFloat(rec.DeletedAt),
		})
	}
	for _, key := range want.SSHKeys {
		rec, err := e.SSHKeyStore(tx).GetSSHKey(ctx, key.Fingerprint)
		if err != nil || rec == nil {
			t.Fatalf("ssh key %s: %v", key.Fingerprint, err)
		}
		got.SSHKeys = append(got.SSHKeys, goldenSSHKey{
			Fingerprint: rec.Fingerprint, PublicKey: rec.PublicKey, KeyType: rec.KeyType, Name: rec.Name,
			SubjectID: rec.SubjectID, TenantID: ptrStr(rec.TenantID), Role: rec.Role, CreatedAt: rec.CreatedAt,
			CreatedBy: rec.CreatedBy, LastSeenAt: rec.LastSeenAt, LastUsedAt: ptrFloat(rec.LastUsedAt),
			ExpiresAt: ptrFloat(rec.ExpiresAt),
		})
	}
	// The audit-head accessor takes the engine tx-lock, so the read transaction
	// must be closed first.
	if err := tx.Rollback(ctx); err != nil {
		t.Fatalf("rollback: %v", err)
	}
	head, err := e.GetAuditHead(ctx)
	if err != nil || head == nil {
		t.Fatalf("audit head: %v", err)
	}
	got.AuditHead = goldenAudit{Seq: head.Seq, RecordHash: head.RecordHash}
	return got
}

func ptrStr(n cp.NullString) *string {
	if !n.Valid {
		return nil
	}
	v := n.String
	return &v
}

func ptrFloat(n cp.NullFloat) *float64 {
	if !n.Valid {
		return nil
	}
	v := n.Float64
	return &v
}

// TestCrossCompatPythonToGo reads the committed Python-created golden DB with the
// Go engine and asserts it round-trips to the committed expected JSON. This runs
// in CI with no Python dependency.
func TestCrossCompatPythonToGo(t *testing.T) {
	t.Parallel()
	want := loadGolden(t)
	// Copy the committed fixture to a temp file first: the Go engine opens file
	// DBs in WAL mode (creating -wal/-shm sidecars), which must not touch the
	// checked-in fixture and would otherwise contend for its lock.
	dbCopy := filepath.Join(t.TempDir(), "golden_py.sqlite")
	src, err := os.ReadFile("testdata/golden_py.sqlite")
	if err != nil {
		t.Fatalf("read fixture: %v", err)
	}
	if err := os.WriteFile(dbCopy, src, 0o600); err != nil {
		t.Fatalf("copy fixture: %v", err)
	}
	got := readAll(t, dbCopy, want)
	assertGoldenEqual(t, want, got)
}

// TestCrossCompatGoToPython builds a DB with the Go engine that matches the
// golden expectations, then validates it via the Python sqlite engine. It skips
// when Python/uv is unavailable so CI without Python still passes.
func TestCrossCompatGoToPython(t *testing.T) {
	want := loadGolden(t)
	repoRoot := findRepoRoot(t)
	if _, err := exec.LookPath("uv"); err != nil {
		t.Skip("uv not available; skipping live Go->Python cross-compat check")
	}
	validator := filepath.Join(repoRoot, "packages", "provide-uterm-go", "controlplane", "sqlite",
		"testdata", "validate_cross.py")
	if _, err := os.Stat(validator); err != nil {
		t.Skipf("validator script missing: %v", err)
	}

	dbPath := filepath.Join(t.TempDir(), "go_created.db")
	buildGoDB(t, dbPath, want)

	expectedJSON, err := filepath.Abs("testdata/golden_py.json")
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("uv", "run", "python", validator, dbPath, expectedJSON)
	cmd.Dir = repoRoot
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("python validation of Go-created DB failed: %v\n%s", err, out)
	}
	if string(out) == "" || !contains(string(out), "CROSS_COMPAT_OK") {
		t.Fatalf("unexpected validator output: %s", out)
	}
}

// buildGoDB creates a DB with the Go engine populated to match want.
func buildGoDB(t *testing.T, path string, want goldenExpected) {
	t.Helper()
	ctx := context.Background()
	e := sqlite.New(cp.Config{Backend: cp.BackendSQLite, DatabaseURL: path})
	e.SetClock(func() float64 { return 0 })
	if err := e.Migrate(ctx); err != nil {
		t.Fatal(err)
	}
	tx, _ := e.Begin(ctx)
	for _, s := range want.Sessions {
		_ = e.SessionStore(tx).Upsert(ctx, cp.SessionRecord{
			SessionID: s.SessionID, DisplayName: s.DisplayName, ConnectorType: s.ConnectorType,
			Owner: nullStr(s.Owner), Visibility: s.Visibility, LifecycleState: s.LifecycleState,
			CreatedAt: s.CreatedAt, UpdatedAt: s.UpdatedAt, DeletedAt: nullFloat(s.DeletedAt),
		})
	}
	for _, st := range want.SessionTokens {
		_ = e.TokenStore(tx).PutSessionToken(ctx, cp.SessionTokenRecord{
			SessionID: st.SessionID, TokenKind: st.TokenKind, TokenValue: st.TokenValue,
			CreatedAt: st.CreatedAt, ExpiresAt: nullFloat(st.ExpiresAt), RevokedAt: nullFloat(st.RevokedAt),
		})
	}
	for _, rt := range want.ResumeTokens {
		_ = e.TokenStore(tx).CreateResumeToken(ctx, cp.ResumeTokenRecord{
			TokenValue: rt.TokenValue, SessionID: rt.SessionID, Role: rt.Role, CreatedAt: rt.CreatedAt,
			ExpiresAt: rt.ExpiresAt, WasHijackOwner: rt.WasHijackOwner, RevokedAt: nullFloat(rt.RevokedAt),
			Holder: nullStr(rt.Holder),
		})
	}
	for _, a := range want.Approvals {
		_ = e.ApprovalStore(tx).PutApproval(ctx, cp.ApprovalRecord{
			ApprovalID: a.ApprovalID, SessionID: a.SessionID, Command: a.Command, RequestedBy: nullStr(a.RequestedBy),
			State: a.State, CreatedAt: a.CreatedAt, ResolvedAt: nullFloat(a.ResolvedAt), ResolvedBy: nullStr(a.ResolvedBy),
		})
	}
	for _, l := range want.Leases {
		_ = e.LeaseStore(tx).PutLease(ctx, cp.LeaseRecord{
			SessionID: l.SessionID, HijackID: l.HijackID, Owner: l.Owner,
			LeaseExpiresAt: l.LeaseExpiresAt, CreatedAt: l.CreatedAt, DeletedAt: nullFloat(l.DeletedAt),
		})
	}
	for _, key := range want.SSHKeys {
		_, _ = e.SSHKeyStore(tx).AddSSHKey(ctx, cp.SSHKeyRecord{
			Fingerprint: key.Fingerprint, PublicKey: key.PublicKey, KeyType: key.KeyType, Name: key.Name,
			SubjectID: key.SubjectID, TenantID: nullStr(key.TenantID), Role: key.Role, CreatedAt: key.CreatedAt,
			CreatedBy: key.CreatedBy, LastSeenAt: key.LastSeenAt, LastUsedAt: nullFloat(key.LastUsedAt),
			ExpiresAt: nullFloat(key.ExpiresAt),
		})
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}
	if err := e.SetAuditHead(ctx, want.AuditHead.Seq, want.AuditHead.RecordHash); err != nil {
		t.Fatal(err)
	}
	_ = e.Close(ctx)
}

func loadGolden(t *testing.T) goldenExpected {
	t.Helper()
	data, err := os.ReadFile("testdata/golden_py.json")
	if err != nil {
		t.Fatalf("read golden json: %v", err)
	}
	var want goldenExpected
	if err := json.Unmarshal(data, &want); err != nil {
		t.Fatalf("unmarshal golden json: %v", err)
	}
	return want
}

func assertGoldenEqual(t *testing.T, want, got goldenExpected) {
	t.Helper()
	wj, _ := json.Marshal(want)
	gj, _ := json.Marshal(got)
	if string(wj) != string(gj) {
		t.Fatalf("cross-compat mismatch:\n want %s\n  got %s", wj, gj)
	}
}

func findRepoRoot(t *testing.T) string {
	t.Helper()
	dir, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	for {
		if _, err := os.Stat(filepath.Join(dir, ".git")); err == nil {
			return dir
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			t.Skip("repo root not found; skipping live cross-compat check")
		}
		dir = parent
	}
}

func contains(s, sub string) bool {
	for i := 0; i+len(sub) <= len(s); i++ {
		if s[i:i+len(sub)] == sub {
			return true
		}
	}
	return false
}
