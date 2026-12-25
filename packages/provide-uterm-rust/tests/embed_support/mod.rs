// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the embed tests share.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use provide_uterm::embed::*;

pub(crate) const SOON: Duration = Duration::from_secs(10);

pub(crate) async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, future).await.expect("in time")
}

pub(crate) async fn connected(options: SessionOptions) -> (Session, Arc<MemoryUpstream>) {
    let session = Hub::new().create_session(options).unwrap();
    let upstream = Arc::new(MemoryUpstream::new());
    session.connect_upstream(upstream.clone()).await.unwrap();
    (session, upstream)
}

pub(crate) async fn attach(session: &Session, id: &str) -> ClientHandle {
    session
        .attach_client(ClientMetadata::new(id))
        .await
        .unwrap()
}

pub(crate) async fn next(client: &ClientHandle) -> Vec<u8> {
    soon(client.receive()).await.unwrap()
}
