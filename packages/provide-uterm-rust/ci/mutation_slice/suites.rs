// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The integration suites of the perimeter's modules, built into the unit-test
//! binary. A new suite for one of them belongs in this list.

#[path = "../../tests/audit_chain_limits.rs"]
mod audit_chain_limits;
#[path = "../../tests/auth_golden.rs"]
mod auth_golden;
#[path = "../../tests/auth_properties.rs"]
mod auth_properties;
#[path = "../../tests/controlchannel_golden.rs"]
mod controlchannel_golden;
#[path = "../../tests/deckmux_golden.rs"]
mod deckmux_golden;
#[cfg(not(mutation_core))]
#[path = "../../tests/fanout_approvals.rs"]
mod fanout_approvals;
#[path = "../../tests/frames_golden.rs"]
mod frames_golden;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_announcements.rs"]
mod hub_announcements;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_approvals.rs"]
mod hub_approvals;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_connection.rs"]
mod hub_connection;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_consoles.rs"]
mod hub_consoles;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_lease.rs"]
mod hub_lease;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_owned_input.rs"]
mod hub_owned_input;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_props.rs"]
mod hub_props;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_router.rs"]
mod hub_router;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_services.rs"]
mod hub_services;
#[cfg(not(mutation_core))]
#[path = "../../tests/hub_state.rs"]
mod hub_state;
#[path = "../../tests/policy_golden.rs"]
mod policy_golden;
#[path = "../../tests/redaction_golden.rs"]
mod redaction_golden;
#[path = "../../tests/redaction_properties.rs"]
mod redaction_properties;
#[path = "../../tests/sanitizer_golden.rs"]
mod sanitizer_golden;
#[path = "../../tests/sanitizer_properties.rs"]
mod sanitizer_properties;
#[cfg(not(mutation_core))]
#[path = "../../tests/serverauth_golden.rs"]
mod serverauth_golden;
