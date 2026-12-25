// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `client` role: the steps of a scenario, against a running server.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, Url};

use super::actions;
use super::reference::{resolve, Seen};
use super::result::{RunStatus, ScenarioResult, StepFields, StepResult, CAPABILITIES};
use super::scenario::{Scenario, Step};
use crate::client::{
    HijackClient, HttpRequest, HttpResponse, HttpTransport, ReqwestTransport, TransportError,
    DEFAULT_RESPONSE_BYTES,
};
use crate::serverconfig::Secret;

/// What a step with `auth: bad` presents: no server issues it.
pub const BAD_TOKEN: &str = "uterm-live-driver-not-a-real-token"; // pragma: allowlist secret

/// How long one plain request may take. The scenario's own time is usually
/// shorter.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The server to run against, as its driver has announced it.
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Its origin.
    pub base_url: String,
    /// The token to present; empty for none.
    pub token: Secret,
}

/// Remembers the last answer that came through it. The library folds the
/// status into its own idea of failure, and a 401, a 403 and a 404 would look
/// the same from above.
struct Recorder {
    inner: ReqwestTransport,
    last: Mutex<Option<HttpResponse>>,
}

impl Recorder {
    fn put(&self, response: Option<HttpResponse>) -> Option<HttpResponse> {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *last, response)
    }
}

impl HttpTransport for Recorder {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async move {
            let response = self.inner.execute(request).await?;
            self.put(Some(response.clone()));
            Ok(response)
        })
    }
}

struct Runner<'a> {
    base_url: &'a str,
    token: &'a str,
    recorder: Arc<Recorder>,
}

impl Runner<'_> {
    /// What the step presents.
    fn credential(&self, step: &Step) -> Result<Option<&str>, String> {
        match step.auth.as_deref().unwrap_or_default() {
            // `Bearer ` with nothing after it would be a third thing to present.
            "" | "token" => Ok(Some(self.token).filter(|token| !token.is_empty())),
            "none" => Ok(None),
            "bad" => Ok(Some(BAD_TOKEN)),
            other => Err(format!("unknown auth mode {other:?}")),
        }
    }

    /// Does a step once. `Err` when that is not possible at all.
    async fn perform(&self, step: &Step) -> Result<StepFields, String> {
        self.put_away();
        let credential = self.credential(step)?;
        match step.action.as_str() {
            "http_get" => self.request(Method::GET, step, credential).await,
            "http_post" => self.request(Method::POST, step, credential).await,
            _ => self.call(step, credential).await,
        }
    }

    fn put_away(&self) {
        self.recorder.put(None);
    }

    /// A call of the client library. It says whether that went well; the
    /// status and the body are what came back underneath.
    async fn call(&self, step: &Step, credential: Option<&str>) -> Result<StepFields, String> {
        let mut builder =
            HijackClient::builder(self.base_url).transport(Arc::clone(&self.recorder));
        if let Some(token) = credential {
            builder = builder.bearer_token(token);
        }
        let client = builder.build().map_err(|error| error.to_string())?;
        let answer = actions::perform(&client, step).await?;
        Ok(match (self.recorder.put(None), answer) {
            (Some(seen), answer) => StepFields::answered(seen.status, answer.is_ok(), &seen.body),
            (None, Err(error)) => StepFields::failed(error.to_string()),
            (None, Ok(())) => StepFields::failed("no response was received"),
        })
    }

    /// A plain request, for what no method of the library reaches.
    async fn request(
        &self,
        method: Method,
        step: &Step,
        credential: Option<&str>,
    ) -> Result<StepFields, String> {
        let path = step.required("path", step.path.as_ref())?;
        let url = Url::parse(&format!("{}{path}", self.base_url))
            .map_err(|error| format!("action {} cannot request {path:?}: {error}", step.action))?;
        let json = HeaderValue::from_static("application/json");
        let mut headers = HeaderMap::from_iter([(ACCEPT, json.clone())]);
        let body = step.body.as_ref().filter(|_| method == Method::POST);
        if body.is_some() {
            headers.insert(CONTENT_TYPE, json);
        }
        if let Some(token) = credential {
            let (name, value) = bearer(token)?;
            headers.insert(name, value);
        }
        let request = HttpRequest {
            method,
            url,
            headers,
            body: body.map(|body| body.to_string().into_bytes()),
            timeout: REQUEST_TIMEOUT,
            max_response_bytes: DEFAULT_RESPONSE_BYTES,
        };
        Ok(match self.recorder.inner.execute(request).await {
            Ok(HttpResponse { status, body }) => {
                StepFields::answered(status, (200..300).contains(&status), &body)
            }
            Err(error) => StepFields::failed(error.to_string()),
        })
    }
}

fn bearer(token: &str) -> Result<(HeaderName, HeaderValue), String> {
    let mut value = HeaderValue::try_from(format!("Bearer {token}"))
        .map_err(|_| "the token cannot be sent in a header".to_owned())?;
    value.set_sensitive(true);
    Ok((AUTHORIZATION, value))
}

/// Performs every step of `scenario` and reports what was observed. A step
/// that is refused, or gets no answer, is an observation and the run goes on;
/// one that cannot be performed ends it.
pub async fn run_scenario(scenario: &Scenario, options: &ClientOptions) -> ScenarioResult {
    let mut result = ScenarioResult::completed(scenario.id.as_str());
    let missing = scenario.missing(&CAPABILITIES);
    if !missing.is_empty() {
        let why = format!("missing capabilities: {}", missing.join(", "));
        return result.ended(RunStatus::Unsupported, why);
    }
    let inner = match ReqwestTransport::new() {
        Ok(inner) => inner,
        Err(error) => return result.ended(RunStatus::Error, error.to_string()),
    };
    let runner = Runner {
        base_url: options.base_url.trim_end_matches('/'),
        token: options.token.expose(),
        recorder: Arc::new(Recorder {
            inner,
            last: Mutex::default(),
        }),
    };
    let failed = |step: &str, why: &str| format!("step {step}: {why}");
    let begun = tokio::time::Instant::now();
    let mut seen = Seen::new();
    for step in &scenario.steps {
        let mut step = step.clone();
        if let Err(why) = resolve(&mut step, &seen) {
            return result.ended(RunStatus::Error, failed(&step.id, &why));
        }
        for id in step.observation_ids() {
            let left = scenario.timeout().saturating_sub(begun.elapsed());
            let done = tokio::time::timeout(left, runner.perform(&step)).await;
            let done =
                done.unwrap_or_else(|_| Ok(StepFields::failed("the scenario's time was up")));
            let (fields, fatal) = match done {
                Ok(fields) => (fields, None),
                Err(why) => (StepFields::failed(why.as_str()), Some(why)),
            };
            seen.insert(id.clone(), fields.clone());
            result.steps.push(StepResult {
                id: id.clone(),
                fields,
            });
            if let Some(why) = fatal {
                return result.ended(RunStatus::Error, failed(&id, &why));
            }
        }
    }
    result
}
