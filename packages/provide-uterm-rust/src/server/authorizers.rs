// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server's rules, as the fan-out controller asks for them.

use std::sync::Arc;

use async_trait::async_trait;

use super::registry::SessionRegistry;
use crate::fanout::FanOutAuthorizer;
use crate::serverauth::{AuthorizationService, Principal};

/// Fan-out callers and members, judged like any other access.
pub(super) struct FanOutAccess {
    pub(super) authz: Arc<AuthorizationService>,
    pub(super) registry: Arc<dyn SessionRegistry>,
}

#[async_trait]
impl FanOutAuthorizer for FanOutAccess {
    async fn is_global_admin(&self, principal: &Principal) -> bool {
        // An authorization webhook need not know about session-scoped admins.
        principal.admin_session_scope.is_none() && self.authz.is_admin(principal).await
    }

    async fn can_type_in(&self, principal: &Principal, worker_id: &str) -> bool {
        let Some(session) = self.registry.definition(worker_id).await else {
            return false;
        };
        // A group types, which whoever may only watch does not.
        self.authz.belongs(principal, &session).await
            && self.authz.can_read_session(principal, &session).await
    }
}
