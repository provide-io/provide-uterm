// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Goes through the scenarios captured from the Python manager: each is one
//! manager, with real processes for workers, and a list of steps.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use axum::http::header::HOST;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::json;

use super::children::{is_alive, wait_for};
use super::sockets::{open, Opened};
use super::*;
use crate::manager::{create_manager_app, ManagerApp};

/// Fields that hold a time, which differs from one run to the next.
const TIMES: [&str; 7] = [
    "last_update_time",
    "started_at",
    "stopped_at",
    "completed_at",
    "queued_at",
    "updated_at",
    "error_timestamp",
];
/// How the fleet as a whole is, by `GET /swarm/status`.
const COUNTS: [&str; 7] = [
    "total_agents",
    "running",
    "completed",
    "errors",
    "stopped",
    "desired_agents",
    "swarm_paused",
];
/// How often the manager looks whether an agent has ended that is to restart is
/// not up to the test, so it waits that much longer than the corpus says.
const RESTART_POLL: Duration = Duration::from_millis(600);

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn object(value: &Value) -> &Object {
    value.as_object().unwrap()
}

struct Kind(String);

impl WorkerRegistryEntry for Kind {
    fn worker_module(&self) -> &str {
        &self.0
    }

    fn configure_worker_env(&self, _: &mut BTreeMap<String, String>, _: &AgentStatus, _: &Object) {}
}

/// What a kind of worker does: run until it is ended, or end at once.
fn worker(corpus: &Value, kind: &str) -> Vec<String> {
    let argv = match corpus["workers"][kind].as_i64() {
        None => ["sleep", "600"].map(str::to_owned).to_vec(),
        Some(code) => vec!["sh".to_owned(), "-c".to_owned(), format!("exit {code}")],
    };
    argv
}

struct Run<'a> {
    corpus: &'a Value,
    scenario: &'a Value,
    directory: PathBuf,
    app: Option<ManagerApp>,
    pids: Mutex<BTreeSet<i32>>,
}

impl<'a> Run<'a> {
    fn new(corpus: &'a Value, scenario: &'a Value, place: &TempDir) -> Self {
        let directory = place.path().canonicalize().unwrap();
        let configs = directory.join("configs");
        std::fs::create_dir(&configs).unwrap();
        for (name, config) in object(&corpus["configs"]) {
            std::fs::write(configs.join(name), text(config)).unwrap();
        }
        std::fs::write(directory.join("outside.yaml"), "worker_type: idle\n").unwrap();
        for (name, target) in object(&corpus["links"]) {
            std::os::unix::fs::symlink(text(target), configs.join(name)).unwrap();
        }
        let mut run = Self {
            corpus,
            scenario,
            directory,
            app: None,
            pids: Mutex::default(),
        };
        if let Some(state) = scenario.get("state") {
            std::fs::write(run.file("state.json"), run.placed(state).to_string()).unwrap();
        }
        run.start();
        run
    }

    fn file(&self, name: &str) -> String {
        self.directory.join(name).display().to_string()
    }

    fn start(&mut self) {
        let config = &self.scenario["config"];
        let defaults = ManagerConfig::default();
        let origins = config["cors_origins"].as_array();
        let config = ManagerConfig {
            state_file: self.file("state.json"),
            log_dir: self.file("logs"),
            timeseries_dir: self.file("metrics"),
            spawn_config_dir: self.file("configs"),
            max_agents: config["max_agents"]
                .as_u64()
                .map_or(defaults.max_agents, |max| usize::try_from(max).unwrap()),
            cors_origins: origins.map_or(defaults.cors_origins, |origins| {
                origins
                    .iter()
                    .map(|origin| text(origin).to_owned())
                    .collect()
            }),
            ..ManagerConfig::default()
        };
        let kinds = object(&self.corpus["workers"]).keys();
        let workers: BTreeMap<String, Vec<String>> = kinds
            .map(|kind| (kind.clone(), worker(self.corpus, kind)))
            .collect();
        let env = object(&self.scenario["env"]).iter();
        let env: Vec<(&str, &str)> = env
            .map(|(name, value)| (name.as_str(), text(value)))
            .collect();
        let options = ManagerOptions {
            environment: environment(&env),
            worker_registry: workers
                .keys()
                .map(|kind| (kind.clone(), Arc::new(Kind(kind.clone())) as _))
                .collect(),
            spawn_command: Arc::new(move |kind, _, _| workers[kind].clone()),
            ..ManagerOptions::default()
        };
        self.app = Some(create_manager_app(config, options).unwrap());
    }

    fn app(&self) -> &ManagerApp {
        self.app.as_ref().unwrap()
    }

    /// `value` with the directory in it.
    fn placed(&self, value: &Value) -> Value {
        let text = value
            .to_string()
            .replace("{configs}", &self.file("configs"));
        serde_json::from_str(&text).unwrap()
    }

    /// `value` without what differs from one run to the next.
    fn masked(&self, value: &Value, name: &str) -> Value {
        let is_set = value.as_f64().is_some_and(|number| number != 0.0);
        match value {
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| (key.clone(), self.masked(value, key)))
                .collect(),
            Value::Array(items) => items.iter().map(|item| self.masked(item, "")).collect(),
            Value::String(text) => text.replace(&self.file("configs"), "{configs}").into(),
            Value::Number(pid) if name == "pid" && is_set => {
                let pid = i32::try_from(pid.as_i64().unwrap()).unwrap();
                lock(&self.pids).insert(pid);
                "<pid>".into()
            }
            _ if TIMES.contains(&name) && is_set => "<time>".into(),
            _ => value.clone(),
        }
    }

    async fn ask(&self, step: &Value) -> (u16, Value) {
        let mut target = text(&step["path"]).to_owned();
        if let Some(query) = step.get("query") {
            let query = self.placed(query);
            let pairs = object(&query).iter().map(|(name, value)| {
                format!(
                    "{name}={}",
                    utf8_percent_encode(text(value), NON_ALPHANUMERIC)
                )
            });
            target = format!("{target}?{}", pairs.collect::<Vec<_>>().join("&"));
        }
        let body = step.get("body").map(|body| self.placed(body).to_string());
        let mut request = request(text(&step["method"]), &target, &body.unwrap_or_default());
        let headers = request.headers_mut();
        headers.insert(HOST, text(&self.corpus["host"]).parse().unwrap());
        for (name, value) in step["headers"].as_object().into_iter().flatten() {
            let name: axum::http::HeaderName = name.parse().unwrap();
            headers.insert(name, text(value).parse().unwrap());
        }
        let (status, _, body) = respond(self.app().router.clone(), request).await;
        (
            status.as_u16(),
            self.masked(&serde_json::from_str(&body).unwrap(), ""),
        )
    }

    /// Goes through a step and returns what it finds, as the corpus has it.
    async fn go(&mut self, step: &Value) -> Value {
        let manager = Arc::clone(&self.app().manager);
        match text(&step["do"]) {
            "ask" => {
                let (status, answer) = self.ask(step).await;
                json!({"status": status, "answer": answer})
            }
            "socket" => {
                let headers = step["headers"].as_object();
                let header = |name: &str| headers.and_then(|headers| headers.get(name)).map(text);
                let host = header("host").unwrap_or(text(&self.corpus["host"]));
                let router = self.app().router.clone();
                match open(router, text(&step["path"]), host, header("origin")).await {
                    Opened::Refused(status) => json!({"status": status}),
                    Opened::Closed(code) => json!({"closed": code}),
                    Opened::Open => json!({"open": true}),
                }
            }
            "fleet" => {
                let status = Value::Object(manager.swarm_status().to_map());
                let counts: Object = COUNTS
                    .iter()
                    .map(|name| ((*name).to_owned(), status[*name].clone()))
                    .collect();
                let agents: Object = object(&step["agents"])
                    .iter()
                    .map(|(id, told)| {
                        let of_id = |agent: &&Value| agent["agent_id"] == **id;
                        let agent = status["agents"].as_array().unwrap().iter().find(of_id);
                        let agent = self.masked(agent.unwrap_or(&Value::Null), "");
                        let told = object(told).keys();
                        let told = told.map(|name| (name.clone(), agent[name].clone()));
                        (id.clone(), told.collect::<Object>().into())
                    })
                    .collect();
                json!({"fleet": counts, "agents": agents})
            }
            "rounds" => {
                for _ in 0..step["count"].as_u64().unwrap() {
                    manager.supervise().await;
                }
                json!({})
            }
            "until" => {
                let is_there = || {
                    let fleet = lock(&manager.fleet);
                    let agent = fleet.agents.get(text(&step["agent"]));
                    agent.is_some_and(|agent| step["state"] == agent.state)
                };
                if step["watched"] == true {
                    while !is_there() {
                        manager.supervise().await;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
                wait_for(&step.to_string(), is_there).await;
                json!({})
            }
            "wait" => {
                let seconds = Duration::from_secs_f64(step["seconds"].as_f64().unwrap());
                tokio::time::sleep(seconds + RESTART_POLL).await;
                json!({})
            }
            "forget_queue" => {
                let fleet = lock(&manager.fleet);
                let ids = fleet.agents.keys().map(|id| (id.clone(), 0.0));
                *lock(&manager.supervisor.queued_since) = ids.collect();
                json!({})
            }
            "stop" => {
                for process in lock(&manager.fleet).processes.values() {
                    lock(&self.pids).insert(process.pid());
                }
                manager.shutdown().await;
                let state = std::fs::read_to_string(self.file("state.json")).unwrap();
                let state: Value = serde_json::from_str(&state).unwrap();
                let states = object(&state["agents"]).iter();
                let states = states.map(|(id, agent)| (id.clone(), agent["state"].clone()));
                let running = lock(&self.pids)
                    .iter()
                    .filter(|pid| is_alive(**pid))
                    .count();
                json!({"still_running": running, "saved": {
                    "desired_agents": state["desired_agents"],
                    "swarm_paused": state["swarm_paused"],
                    "bust_respawn": state["bust_respawn"],
                    "states": states.collect::<Object>(),
                }})
            }
            "start" => {
                self.start();
                json!({})
            }
            other => panic!("unknown step {other:?}"),
        }
    }
}

#[tokio::test]
async fn every_scenario_goes_as_with_the_reference() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/manager_golden.json"
    );
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let scenarios = corpus["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 20);
    let mut wrong = Vec::new();
    for scenario in scenarios {
        let place = tempfile::tempdir().unwrap();
        let mut run = Run::new(&corpus, scenario, &place);
        for step in scenario["steps"].as_array().unwrap() {
            let found = run.go(step).await;
            let differs = object(&found)
                .iter()
                .any(|(key, value)| step[key] != *value);
            if differs {
                wrong.push(format!("{}: {step}\nfound {found}", scenario["name"]));
            }
        }
        run.app().manager.shutdown().await;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
