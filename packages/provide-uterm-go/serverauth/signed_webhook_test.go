//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

// A nonce marks the request that has one.
func TestARequestCarriesItsNonce(t *testing.T) {
	var header http.Header
	endpoint := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) { header = r.Header }))
	defer endpoint.Close()
	hook := NewSignedWebhook(endpoint.URL, "", 1, nil)
	if _, err := hook.PostOnce(context.Background(), nil, "once"); err != nil || header.Get("X-Uterm-Nonce") != "once" {
		t.Errorf("%v, %v", header, err)
	}
	if _, err := hook.Post(context.Background(), nil); err != nil || header.Values("X-Uterm-Nonce") != nil {
		t.Errorf("without one: %v, %v", header, err)
	}
}
