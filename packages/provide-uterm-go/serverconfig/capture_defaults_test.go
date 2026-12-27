//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
)

func TestCaptureAndRetentionDefaults(t *testing.T) {
	cfg := DefaultServerConfig()
	pam := cfg.Pam
	if pam.Mode != defaults.PamMode || pam.AutoSessionCommand != defaults.PamAutoSessionCommand ||
		pam.CaptureSocketMode != defaults.OwnerOnlyCaptureSocketMode || pam.CaptureOwner != defaults.PamCaptureOwner ||
		pam.CaptureOwnerHookTimeoutS != defaults.PamCaptureOwnerHookTimeoutS {
		t.Error("PAM defaults differ from package defaults")
	}
	if cfg.SessionPersistence.PreviousKeepDays != defaults.PreviousKeepDays ||
		cfg.SessionPersistence.PreviousScrollbackLines != defaults.PreviousScrollbackLines {
		t.Error("retention defaults differ from package defaults")
	}
}
