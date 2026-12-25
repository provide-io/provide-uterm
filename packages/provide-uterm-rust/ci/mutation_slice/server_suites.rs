// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The integration suites that drive the server's worker and hijack routes and
//! its authentication, built into the unit-test binary of the server's part of
//! the mutation gate. A new one belongs in this list.

#[path = "../../tests/server_admin_approvals.rs"]
mod server_admin_approvals;
#[path = "../../tests/server_hijack_gui.rs"]
mod server_hijack_gui;
#[path = "../../tests/server_hijack_policy.rs"]
mod server_hijack_policy;
#[path = "../../tests/server_hijack_rest.rs"]
mod server_hijack_rest;
#[path = "../../tests/server_http.rs"]
mod server_http;
#[path = "../../tests/server_lifecycle.rs"]
mod server_lifecycle;
#[path = "../../tests/server_tunnel_ws.rs"]
mod server_tunnel_ws;
#[path = "../../tests/server_ws.rs"]
mod server_ws;
#[path = "../../tests/server_ws_browser.rs"]
mod server_ws_browser;
#[path = "../../tests/server_ws_e2e.rs"]
mod server_ws_e2e;
#[path = "../../tests/server_ws_fragments.rs"]
mod server_ws_fragments;
#[path = "../../tests/server_ws_resume.rs"]
mod server_ws_resume;
#[path = "../../tests/server_ws_worker.rs"]
mod server_ws_worker;
