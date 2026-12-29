// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What each tool does: port of the reference's `server_tools_*` modules.

use serde_json::{json, Map, Value};

use super::args::{Args, ArgumentError};
use super::auth::Authorization;
use super::patterns::{compile_optional, UserPattern};
use super::tools::{Tool, ToolSpec};
use super::validators::{check_ids, check_session_create, clean_snapshot, fold, Object};
use crate::client::{
    AcquireOptions, BoxFuture, ClientError, EventsOptions, HijackClient, HttpRequest, HttpResponse,
    HttpTransport, QuickConnectOptions, SendOptions, TransportError, WatchOptions,
};
use crate::pycompat::{loads, str_value, truthy};
use crate::sanitizer::prepare_keystrokes;

/// Most bytes of input one `hijack_send` forwards; the rest is dropped.
pub const MAX_KEYSTROKE_BYTES: usize = 4096;

/// What the handlers work with.
pub(super) struct Toolbox {
    pub(super) client: HijackClient,
    pub(super) auth: Authorization,
    pub(super) allow_private_hosts: bool,
}

/// What to do about keys that were taken but not typed.
fn held(status: &str) -> Option<&'static str> {
    match status {
        "approval_required" => Some(
            "Not typed: the command waits for approval. Do not send it again; it is typed \
             when it is approved, and no other keys are taken until that is decided.",
        ),
        "buffered" => Some(
            "Not typed yet: the server keeps the keys until the line is complete. Send the \
             rest of it, ending with a carriage return.",
        ),
        _ => None,
    }
}

/// The reference client's `(ok, body)`.
struct Reply(bool, Value);

impl From<Result<Value, ClientError>> for Reply {
    fn from(result: Result<Value, ClientError>) -> Self {
        match result {
            Ok(body) => Self(true, body),
            Err(error) => Self(false, error.body()),
        }
    }
}

impl From<Result<Object, ClientError>> for Reply {
    fn from(result: Result<Object, ClientError>) -> Self {
        result.map(Value::Object).into()
    }
}

impl From<Reply> for Object {
    fn from(Reply(ok, body): Reply) -> Self {
        fold(ok, body)
    }
}

/// Puts a JSON body that is no object under `data`.
///
/// The reference hands such a body on and folds it under `data` in the end.
/// The client here answers objects, and could not tell the text `"fine"` from
/// a body that is not JSON.
pub(super) struct ObjectBodies<T>(pub(super) T);

impl<T: HttpTransport> HttpTransport for ObjectBodies<T> {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async move {
            let mut response = self.0.execute(request).await?;
            let is_other_json = !response.body.trim_ascii_start().starts_with(b"{")
                && std::str::from_utf8(&response.body).is_ok_and(|text| loads(text).is_ok());
            if is_other_json {
                response.body = [b"{\"data\":", response.body.as_slice(), b"}"].concat();
            }
            Ok(response)
        })
    }
}

impl Toolbox {
    /// Runs one tool. A refusal is an answer; only arguments that do not fit
    /// the schema are an error.
    pub(super) async fn call(
        &self,
        spec: &ToolSpec,
        identity: Option<&str>,
        given: Map<String, Value>,
    ) -> Result<Object, ArgumentError> {
        let args = Args::parse(spec.name, spec.params, given)?;
        if let Err(denial) = self.auth.check(spec.name, spec.role, identity) {
            return Ok(denial);
        }
        Ok(self
            .dispatch(spec.tool, &args)
            .await
            .unwrap_or_else(|rejection| rejection))
    }

    /// Checks the ids a tool takes, then runs it. `Err` is a refusal.
    async fn dispatch(&self, tool: Tool, args: &Args) -> Result<Object, Object> {
        let ids: Vec<(&str, &str)> = ["worker_id", "hijack_id", "session_id", "group_id"]
            .into_iter()
            .filter_map(|kind| Some((kind, args.opt_text(kind)?)))
            .collect();
        check_ids(&ids)?;
        match tool {
            Tool::HijackRead => Ok(self.hijack_read(args).await),
            Tool::HijackSend => self.hijack_send(args).await,
            Tool::SessionRead => Ok(self.session_read(args).await),
            Tool::SessionCreate => self.session_create(args).await,
            Tool::SessionWatch => self.session_watch(args).await,
            Tool::SessionSubscribe => self.session_subscribe(args).await,
            Tool::FanoutGroupCreate => self.fanout_group_create(args).await,
            Tool::GuiHijackBegin
            | Tool::GuiHijackRelease
            | Tool::GuiScreenshot
            | Tool::GuiClick
            | Tool::GuiType
            | Tool::GuiKey
            | Tool::GuiDrag => Ok(self.gui(tool, args).await.into()),
            _ => Ok(self.forward(tool, args).await.into()),
        }
    }

    /// The tools that are one request, its arguments passed through.
    async fn forward(&self, tool: Tool, args: &Args) -> Reply {
        let client = &self.client;
        let session = args.text("session_id");
        let worker = args.text("worker_id");
        let hijack = args.text("hijack_id");
        match tool {
            Tool::HijackBegin => self.acquire(args).await,
            Tool::HijackHeartbeat => client
                .heartbeat(worker, hijack, Some(args.count("lease_s")))
                .await
                .into(),
            Tool::HijackStep => client.step(worker, hijack).await.into(),
            Tool::HijackRelease => client.release(worker, hijack).await.into(),
            Tool::SessionSetMode => client
                .set_session_mode(session, args.text("mode"))
                .await
                .into(),
            Tool::WorkerInputMode => client
                .set_input_mode(worker, args.text("mode"))
                .await
                .into(),
            Tool::WorkerDisconnect => client.disconnect_worker(worker).await.into(),
            Tool::SessionList => client.list_sessions().await.into(),
            Tool::SessionStatus => client.get_session(session).await.into(),
            Tool::SessionConnect => client.connect_session(session).await.into(),
            Tool::SessionDisconnect => client.disconnect_session(session).await.into(),
            Tool::FanoutSend => {
                let path = format!("/api/fanout/groups/{}/send", args.text("group_id"));
                let body = json!({
                    "data": args.text("data"),
                    "quiesce_ms": args.integer("quiesce_ms"),
                    "max_response_ms": args.integer("max_response_ms"),
                });
                self.post(&path, body).await
            }
            Tool::SessionAnnotate => {
                let body = json!({
                    "label": args.text("label"),
                    "description": args.text("description"),
                    "severity": args.text("severity"),
                });
                self.post(&format!("/api/sessions/{session}/annotate"), body)
                    .await
            }
            // `dispatch` sends every other tool elsewhere; the harmless
            // request is the fallback.
            _ => client.health().await.into(),
        }
    }

    async fn gui(&self, tool: Tool, args: &Args) -> Reply {
        let client = &self.client;
        let (worker, hijack) = (args.text("worker_id"), args.text("hijack_id"));
        let point = |x: &str, y: &str| (args.integer(x), args.integer(y));
        match tool {
            Tool::GuiHijackBegin => self.acquire(args).await,
            Tool::GuiHijackRelease => client.release(worker, hijack).await.into(),
            Tool::GuiClick => client
                .gui_click(worker, hijack, point("x", "y"), args.text("button"))
                .await
                .into(),
            Tool::GuiType => client
                .gui_type(worker, hijack, args.text("text"))
                .await
                .into(),
            Tool::GuiKey => client
                .gui_key(worker, hijack, args.text("key_name"))
                .await
                .into(),
            Tool::GuiDrag => {
                let (start, end) = (point("start_x", "start_y"), point("end_x", "end_y"));
                client.gui_drag(worker, hijack, start, end).await.into()
            }
            _ => client.gui_screenshot(worker, hijack).await.into(),
        }
    }

    async fn acquire(&self, args: &Args) -> Reply {
        let options = AcquireOptions {
            owner: args.text("owner").to_owned(),
            lease_s: args.count("lease_s"),
        };
        self.client
            .acquire(args.text("worker_id"), &options)
            .await
            .into()
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        let body = match body {
            Value::Object(body) => Some(body),
            _ => None,
        };
        self.client.post(path, body).await.into()
    }

    async fn hijack_read(&self, args: &Args) -> Object {
        let (worker, hijack) = (args.text("worker_id"), args.text("hijack_id"));
        if args.text("mode") == "events" {
            let options = EventsOptions {
                after_seq: u64::try_from(args.integer("after_seq")).unwrap_or_default(),
                limit: args.count("limit"),
            };
            return Reply::from(self.client.events(worker, hijack, &options).await).into();
        }
        let wait = Some(args.count("wait_ms"));
        let Reply(ok, body) = self.client.snapshot(worker, hijack, wait).await.into();
        let mut result = fold(ok, body);
        if let Some(snapshot) = result.get_mut("snapshot").filter(|raw| ok && truthy(raw)) {
            *snapshot = shape(snapshot.take(), args);
        }
        result
    }

    async fn session_read(&self, args: &Args) -> Object {
        let reply = self.client.session_snapshot(args.text("session_id")).await;
        let Reply(ok, body) = reply.into();
        // `ObjectBodies` put what is no object, null included, under `data`.
        let wrapped = |body: &Object| body.len() == 1 && body.contains_key("data");
        let is_snapshot = ok && !body.as_object().is_some_and(wrapped);
        fold(ok, if is_snapshot { shape(body, args) } else { body })
    }

    async fn hijack_send(&self, args: &Args) -> Result<Object, Object> {
        let expect_regex = args.opt_text("expect_regex");
        compile_optional(expect_regex)?;
        let options = SendOptions {
            expect_prompt_id: args.opt_text("expect_prompt_id").map(str::to_owned),
            expect_regex: expect_regex.map(str::to_owned),
            timeout_ms: args.count("timeout_ms"),
            poll_interval_ms: args.count("poll_interval_ms"),
        };
        let keys = prepare_keystrokes(args.text("keys"), MAX_KEYSTROKE_BYTES);
        let (worker, hijack) = (args.text("worker_id"), args.text("hijack_id"));
        let sent = self.client.send(worker, hijack, &keys, &options).await;
        let not_typed = sent.is_err();
        let mut result = Object::from(Reply::from(sent));
        let status = result.get("status").and_then(Value::as_str);
        if let Some(message) = status.and_then(held).filter(|_| not_typed) {
            result.insert("message".to_owned(), message.into());
        }
        Ok(result)
    }

    async fn session_create(&self, args: &Args) -> Result<Object, Object> {
        let connector_type = args.text("connector_type");
        let (host, url) = (args.opt_text("host"), args.opt_text("url"));
        let port = args.opt_integer("port");
        check_session_create(connector_type, url, port, host, self.allow_private_hosts)?;
        let text = |name| args.opt_text(name).map(Value::from);
        let config = [
            ("host", text("host")),
            ("port", port.map(Value::from)),
            ("url", text("url")),
            ("username", text("username")),
            ("password", text("password")),
            ("input_mode", text("input_mode")),
        ];
        let options = QuickConnectOptions {
            display_name: args.opt_text("display_name").map(str::to_owned),
            config: config
                .into_iter()
                .filter_map(|(name, value)| Some((name.to_owned(), value?)))
                .collect(),
        };
        Ok(Reply::from(self.client.quick_connect(connector_type, &options).await).into())
    }

    async fn watch(&self, args: &Args, timeout_ms: u32) -> Reply {
        let options = WatchOptions {
            event_types: args.opt_text("event_types").map(str::to_owned),
            pattern: args.opt_text("pattern").map(str::to_owned),
            timeout_ms,
            max_events: args.count("max_events"),
        };
        self.client
            .watch_session_events(args.text("session_id"), &options)
            .await
            .into()
    }

    async fn session_watch(&self, args: &Args) -> Result<Object, Object> {
        compile_optional(args.opt_text("pattern"))?;
        Ok(self.watch(args, args.millis("timeout_s")).await.into())
    }

    async fn session_subscribe(&self, args: &Args) -> Result<Object, Object> {
        let pattern = compile_optional(args.opt_text("pattern"))?;
        let Reply(ok, body) = self.watch(args, args.millis("duration_s")).await;
        // Without an event bus the server returns events it did not filter,
        // so the pattern is matched again here.
        let matched = ok && pattern.is_some_and(|pattern| any_screen_matches(&body, &pattern));
        let mut result = fold(ok, body);
        result.insert("matched_pattern".to_owned(), matched.into());
        Ok(result)
    }

    async fn fanout_group_create(&self, args: &Args) -> Result<Object, Object> {
        let sessions = args.texts("session_ids");
        let ids: Vec<_> = sessions
            .iter()
            .map(|id| ("session_id", id.as_str()))
            .collect();
        check_ids(&ids)?;
        let body = json!({
            "name": args.text("name"),
            "worker_ids": sessions,
            "mode": args.text("mode"),
        });
        Ok(self.post("/api/fanout/groups", body).await.into())
    }
}

/// A snapshot as the arguments ask for it. What is no object is no snapshot.
fn shape(snapshot: Value, args: &Args) -> Value {
    match snapshot {
        Value::Object(raw) => {
            let tail_lines = args.opt_integer("tail_lines");
            clean_snapshot(raw, args.text("output"), tail_lines).into()
        }
        other => other,
    }
}

/// Reports whether the screen of any event in `body` matches.
fn any_screen_matches(body: &Value, pattern: &UserPattern) -> bool {
    let events = body.get("events").and_then(Value::as_array);
    events
        .into_iter()
        .flatten()
        .filter(|event| event.is_object())
        .any(|event| pattern.is_match(&event_screen(event)))
}

/// An event's screen text as the reference reads it.
fn event_screen(event: &Value) -> String {
    match event.get("data").filter(|data| truthy(data)) {
        Some(Value::Object(data)) => data.get("screen").map(str_value).unwrap_or_default(),
        _ => String::new(),
    }
}
