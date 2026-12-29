// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where the commands' requests to the web may go.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use reqwest::Client;
use url::Url;

/// What the commands of a shell reach of the web: by default whatever this
/// machine does. A server that keeps them off internal addresses hands in
/// [`ushell_web`](crate::server::ushell_web) of its settings.
#[derive(Clone, Default)]
pub struct Web {
    guard: Option<Arc<dyn Guard>>,
}

impl fmt::Debug for Web {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Web");
        shown.field("guarded", &self.is_guarded()).finish()
    }
}

/// Checks a request before it is made.
#[async_trait]
pub(crate) trait Guard: Send + Sync {
    /// A client that goes to the addresses of `url` that were checked and to no
    /// others, or why there is none. Asked again for every redirect.
    async fn client_for(&self, url: &Url) -> Result<Client, String>;
}

impl Web {
    pub(crate) fn guarded(guard: Arc<dyn Guard>) -> Self {
        Self { guard: Some(guard) }
    }

    /// Whether some addresses are refused.
    #[must_use]
    pub fn is_guarded(&self) -> bool {
        self.guard.is_some()
    }

    pub(super) fn guard(&self) -> Option<&dyn Guard> {
        self.guard.as_deref()
    }
}
