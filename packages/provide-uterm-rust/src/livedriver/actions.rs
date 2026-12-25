// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The actions that go through the client library, so that what is tested is
//! what a consumer would use.

use crate::client::{AcquireOptions, ClientError, HijackClient, SendOptions};

use super::scenario::Step;

/// Performs `step` with `client`, and returns what the library says of it.
///
/// # Errors
///
/// When it cannot be performed: nobody knows the action, or it lacks an
/// argument.
pub(super) async fn perform(
    client: &HijackClient,
    step: &Step,
) -> Result<Result<(), ClientError>, String> {
    let session = || step.required("session_id", step.session_id.as_ref());
    let worker = || step.required("worker_id", step.worker_id.as_ref());
    let lease = || {
        Ok::<_, String>((
            worker()?,
            step.required("hijack_id", step.hijack_id.as_ref())?,
        ))
    };
    let answer = match step.action.as_str() {
        "health" => client.health().await.map(drop),
        "list_sessions" => client.list_sessions().await.map(drop),
        "get_session" => client.get_session(session()?).await.map(drop),
        "session_snapshot" => client.session_snapshot(session()?).await.map(drop),
        "session_events" => {
            let events = client.session_events(session()?, Some(step.limit()));
            events.await.map(drop)
        }
        "set_input_mode" => {
            let session = session()?;
            let mode = step.required("input_mode", step.input_mode.as_ref())?;
            client.set_session_mode(session, mode).await.map(drop)
        }
        "hijack_acquire" => {
            let options = AcquireOptions {
                owner: step.owner().to_owned(),
                lease_s: step.lease_s(),
            };
            client.acquire(worker()?, &options).await.map(drop)
        }
        "hijack_heartbeat" => {
            let (worker, lease) = lease()?;
            let beat = client.heartbeat(worker, lease, Some(step.lease_s()));
            beat.await.map(drop)
        }
        "hijack_send" => {
            let (worker, lease) = lease()?;
            let keys = step.keys.as_deref().unwrap_or_default();
            let options = SendOptions::default();
            client.send(worker, lease, keys, &options).await.map(drop)
        }
        "hijack_step" => {
            let (worker, lease) = lease()?;
            client.step(worker, lease).await.map(drop)
        }
        "hijack_snapshot" => {
            let (worker, lease) = lease()?;
            client.snapshot(worker, lease, None).await.map(drop)
        }
        "hijack_release" => {
            let (worker, lease) = lease()?;
            client.release(worker, lease).await.map(drop)
        }
        action => return Err(format!("unknown action {action:?}")),
    };
    Ok(answer)
}
