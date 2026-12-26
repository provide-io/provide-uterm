//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package identity says who somebody is among the people of every tenant. Port of
// provide.uterm.identity, and of what the reference's api_keys module says of a
// tenant's id.
package identity

import (
	"fmt"
	"regexp"
	"strings"
)

// TenantPattern is what the id of a tenant is.
const TenantPattern = `^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$`

var tenantID = regexp.MustCompile(TenantPattern)

// In is the person of that name in that tenant. A name means somebody within a tenant
// alone. No tenant has a slash in it, so the first one ends the tenant, which is empty
// for whoever has none.
func In(tenant *string, subject string) string {
	return Text(tenant) + "/" + subject
}

// Text is the tenant's id, and "" for none.
func Text(tenant *string) string {
	if tenant == nil {
		return ""
	}
	return *tenant
}

// Same reports whether the two are one tenant, or both none.
func Same(one, other *string) bool {
	return (one == nil) == (other == nil) && Text(one) == Text(other)
}

// CanonicalTenant is the id in text without the space around it, or nil if there is
// none or it cannot be one.
func CanonicalTenant(text string) *string {
	id := strings.TrimSpace(text)
	if !tenantID.MatchString(id) {
		return nil
	}
	return &id
}

// ConfiguredTenant is the tenant that a setting names, nil when it names none, and an
// error when no tenant can have that id.
func ConfiguredTenant(text string) (*string, error) {
	tenant := CanonicalTenant(text)
	if tenant == nil && strings.TrimSpace(text) != "" {
		return nil, fmt.Errorf("tenant_id must match %s, got: %q", TenantPattern, text)
	}
	return tenant, nil
}
