// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Helpers for the Unix-only tests, most of which run child processes.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::process::SpawnCommand;
use super::super::{lock, BoxFuture, GroupSignal, ProcessHandle, WaitTimeout};
use super::{send, AgentStatus, Fixture, Value};

pub(super) fn command(argv: &[&str]) -> SpawnCommand {
    let argv: Vec<String> = argv.iter().map(|&a| a.to_owned()).collect();
    Arc::new(move |_, _, _| argv.clone())
}

/// A worker running a shell script of the test's own.
pub(super) fn script(script: &str) -> SpawnCommand {
    command(&["sh", "-c", script])
}

impl Fixture {
    /// Writes a worker config into the sandbox.
    pub(super) fn config(&self, name: &str) -> String {
        self.config_with(name, r#"{"worker_type": "default"}"#)
    }

    pub(super) fn config_with(&self, name: &str, text: &str) -> String {
        let path = self.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    pub(super) fn add(&self, id: &str, state: &str) {
        self.insert(AgentStatus {
            state: state.to_owned(),
            ..AgentStatus::new(id)
        });
    }

    pub(super) fn edit(&self, id: &str, f: impl FnOnce(&mut AgentStatus)) {
        f(lock(&self.fleet).agents.get_mut(id).unwrap());
    }

    pub(super) fn agent(&self, id: &str) -> Option<AgentStatus> {
        lock(&self.fleet).agents.get(id).cloned()
    }

    /// An agent's state, or `""` if it is not registered.
    pub(super) fn state(&self, id: &str) -> String {
        self.agent(id).map(|a| a.state).unwrap_or_default()
    }

    pub(super) fn has_process(&self, id: &str) -> bool {
        lock(&self.fleet).processes.contains_key(id)
    }

    pub(super) fn set_desired_raw(&self, count: usize) {
        lock(&self.fleet).desired_agents = count;
    }

    pub(super) async fn delete(&self, target: &str) -> (u16, Value) {
        send(self.router(), "DELETE", target, "").await
    }

    pub(super) fn process(&self, id: &str) -> Arc<dyn ProcessHandle> {
        Arc::clone(&lock(&self.fleet).processes[id])
    }

    /// Waits for every launch in the background that was asked for so far.
    pub(super) async fn wait_for_launches(&self) {
        let mut launches = std::mem::take(&mut *lock(&self.supervisor.launches));
        while launches.join_next().await.is_some() {}
    }

    /// Workers that would outlive the test.
    pub(super) fn sleeping() -> Self {
        Self::running(command(&["sleep", "30"]))
    }

    pub(super) fn running(spawn_command: SpawnCommand) -> Self {
        Self::with(|_, options| options.spawn_command = spawn_command)
    }
}

/// Polls `condition` until it holds, failing after ten seconds.
pub(super) async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Whether a process still exists, or anybody lives in a process group (a
/// negative id).
pub(super) fn is_alive(pid: i32) -> bool {
    use rustix::process::{test_kill_process, Pid};

    if pid < 0 {
        return crate::processgroup::is_alive(-pid);
    }
    test_kill_process(Pid::from_raw(pid).unwrap()).is_ok()
}

/// A scripted process: `exit` is its exit code, `timeouts` how many waits
/// time out before one succeeds.
#[derive(Default)]
pub(super) struct FakeProcess {
    pub(super) exit: Option<i32>,
    pub(super) timeouts: Mutex<usize>,
    pub(super) signals: Mutex<Vec<GroupSignal>>,
}

impl ProcessHandle for FakeProcess {
    fn pid(&self) -> i32 {
        4242
    }

    fn poll(&self) -> Option<i32> {
        self.exit
    }

    fn wait_exit(&self, _: Duration) -> BoxFuture<'_, Result<(), WaitTimeout>> {
        let mut timeouts = lock(&self.timeouts);
        let result = if *timeouts > 0 {
            *timeouts -= 1;
            Err(WaitTimeout)
        } else {
            Ok(())
        };
        Box::pin(std::future::ready(result))
    }

    fn signal_group(&self, signal: GroupSignal) -> std::io::Result<()> {
        lock(&self.signals).push(signal);
        Ok(())
    }
}
