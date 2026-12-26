// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `ushell`, a small command shell that needs no program, as a session.
//!
//! What is typed never waits for a command: a page that hangs holds up neither
//! other keys nor the end of the session.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::{Connector, ConnectorError, Notice, NoticeWatch, OutputEvent};
use crate::pty::InputMode;
use crate::session::{Cursor, PromptDetection, Snapshot};
use crate::shell::{ConnectorConfig, Frame, UshellConnector, Web};

/// How many messages of keys may wait for the command that runs.
const MAX_WAITING_KEYS: usize = 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whoever is told what the shell shows. Held while frames are taken from the shell
/// and told, which keeps them in their order.
#[derive(Default)]
struct Saying {
    watches: Vec<NoticeWatch>,
    /// Whether the hub has been told of the session, before which it is told nothing
    /// that the shell shows.
    is_linked: bool,
}

impl Saying {
    fn tell(&self, frames: &[Frame]) {
        for frame in frames {
            let text = |key: &str| frame.get(key).and_then(Value::as_str);
            let mode = text("input_mode").and_then(InputMode::from_name);
            let notice = match text("data") {
                Some(data) => Notice::Text(data),
                None => mode.map_or(Notice::Repaint, Notice::Mode),
            };
            for watch in &self.watches {
                watch(notice);
            }
        }
    }
}

struct Shown {
    shell: UshellConnector,
    saying: Mutex<Saying>,
}

impl Shown {
    /// Tells what the shell has to show, whenever there is something.
    async fn poll(&self) {
        loop {
            self.shell.ready().await;
            self.say_what_waits();
        }
    }

    fn say_what_waits(&self) {
        let saying = lock(&self.saying);
        if saying.is_linked && !saying.watches.is_empty() {
            saying.tell(&self.shell.take());
        }
    }
}

/// The tasks of a session that is up. They end with this.
struct Running {
    keys: mpsc::Sender<String>,
    tasks: [AbortHandle; 2],
}

impl Drop for Running {
    fn drop(&mut self) {
        self.tasks.iter().for_each(AbortHandle::abort);
    }
}

/// The session of a `ushell`.
pub(crate) struct Ushell {
    shown: Arc<Shown>,
    running: Mutex<Option<Running>>,
}

/// A shell whose commands reach `web`.
pub(crate) fn ushell(
    session_id: &str,
    display_name: &str,
    web: Web,
    settings: &serde_json::Map<String, Value>,
) -> Result<Ushell, ConnectorError> {
    let config = ConnectorConfig {
        input_mode: super::config::Config::unchecked(settings).input_mode()?,
        display_name: display_name.to_owned(),
        web,
        ..ConnectorConfig::default()
    };
    Ok(Ushell {
        shown: Arc::new(Shown {
            shell: UshellConnector::new(session_id, config),
            saying: Mutex::default(),
        }),
        running: Mutex::default(),
    })
}

#[async_trait]
impl Connector for Ushell {
    async fn start(&self) -> Result<(), ConnectorError> {
        let mut running = lock(&self.running);
        if running.is_some() {
            return Ok(());
        }
        let (keys, mut typed) = mpsc::channel::<String>(MAX_WAITING_KEYS);
        let shown = Arc::clone(&self.shown);
        let typing = tokio::spawn(async move {
            while let Some(keys) = typed.recv().await {
                shown.shell.type_keys(&keys).await;
            }
        });
        let shown = Arc::clone(&self.shown);
        let polling = tokio::spawn(async move { shown.poll().await });
        self.shown.shell.start();
        *running = Some(Running {
            keys,
            tasks: [typing.abort_handle(), polling.abort_handle()],
        });
        Ok(())
    }

    /// Ends the command that runs, too.
    async fn stop(&self) -> Result<(), ConnectorError> {
        lock(&self.running).take();
        self.shown.shell.stop();
        Ok(())
    }

    fn is_connected(&self) -> bool {
        self.shown.shell.is_connected()
    }

    async fn handle_input(&self, data: &str) -> Result<(), ConnectorError> {
        let running = lock(&self.running);
        let sent = running
            .as_ref()
            .map_or(Ok(()), |running| running.keys.try_send(data.to_owned()));
        sent.map_err(|_| ConnectorError::Busy)
    }

    /// The shell is always interactive: of a lease's actions it takes no note.
    fn handle_control(&self, action: &str) {
        lock(&self.shown.saying).tell(&self.shown.shell.handle_control(action));
    }

    /// The hub enforces the mode. Set it before polling the welcome.
    fn set_mode(&self, mode: &str) -> Result<(), ConnectorError> {
        let mode = InputMode::from_name(mode)
            .ok_or_else(|| ConnectorError::InvalidMode(mode.to_owned()))?;
        {
            let mut saying = lock(&self.shown.saying);
            let _ = self.shown.shell.set_mode(mode);
            saying.is_linked = true;
            for watch in &saying.watches {
                watch(Notice::Repaint);
            }
        }
        self.shown.say_what_waits();
        Ok(())
    }

    fn clear(&self) {
        let saying = lock(&self.shown.saying);
        saying.tell(&self.shown.shell.clear());
    }

    fn snapshot(&self) -> Snapshot {
        // Nothing that is still on its way to the hub is in what follows it.
        let _saying = lock(&self.shown.saying);
        let frame = self.shown.shell.snapshot();
        let text = |key: &str| frame[key].as_str().unwrap_or_default().to_owned();
        let number = |value: &Value| value.as_i64().unwrap_or_default();
        let side = |key: &str| u32::try_from(number(&frame[key])).unwrap_or_default();
        Snapshot {
            screen: text("screen"),
            screen_hash: text("screen_hash"),
            cursor: Cursor {
                x: number(&frame["cursor"]["x"]),
                y: number(&frame["cursor"]["y"]),
            },
            cols: side("cols"),
            rows: side("rows"),
            cursor_at_end: true,
            captured_at: frame["ts"].as_f64().unwrap_or_default(),
            prompt_detected: Some(PromptDetection {
                prompt_id: "ushell_prompt".to_owned(),
                ..PromptDetection::default()
            }),
            ..Snapshot::default()
        }
    }

    fn analysis(&self) -> String {
        self.shown.shell.analysis()
    }

    /// None: the hub has what was put out.
    fn events(&self) -> Vec<OutputEvent> {
        Vec::new()
    }

    fn has_screen(&self) -> bool {
        self.is_connected()
    }

    fn add_watch(&self, watch: NoticeWatch) {
        lock(&self.shown.saying).watches.push(watch);
        self.shown.say_what_waits();
    }
}
