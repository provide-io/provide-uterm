// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::AsyncReadExt as _;

use super::children::{command, is_alive, script, wait_for, FakeProcess};
use super::*;
use crate::manager::handle::ManagedProcess;
use crate::manager::process::{
    default_spawn_command, parse_agent_index, parse_worker_config, SpawnError, STOP_TIMEOUT,
    WORKER_LOG_MAX_BYTES,
};
use crate::manager::{derive_agent_token, AgentSpawnPolicyGate};
use crate::manager::{BoxFuture, GroupSignal, ProcessHandle, WaitTimeout};

struct Deny;

impl AgentSpawnPolicyGate for Deny {
    fn intercept_spawn<'a>(&'a self, _: &'a str, _: &'a str, _: &'a Object) -> BoxFuture<'a, bool> {
        Box::pin(std::future::ready(false))
    }
}

async fn spawn_error(fixture: &Fixture, config: &str) -> String {
    let result = fixture.spawn_agent(config, "agent_001").await;
    result.unwrap_err().to_string()
}

#[tokio::test]
async fn spawns_and_kills_a_real_process() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.state, "running");
    assert_eq!(agent.config.as_deref(), Some(config.as_str()));
    assert!(agent.started_at.is_some());
    let pid = fixture.process("agent_001").pid();
    assert_eq!(agent.pid, Some(i64::from(pid)));
    assert!(
        is_alive(pid) && is_alive(-pid),
        "it must lead its own group"
    );

    fixture.kill_agent("agent_001").await;
    assert_eq!(fixture.state("agent_001"), "stopped");
    assert!(fixture.agent("agent_001").unwrap().stopped_at.is_some());
    assert!(!fixture.has_process("agent_001"));
    assert!(!is_alive(pid), "the child must be reaped, not a zombie");
}

#[tokio::test]
async fn refuses_a_full_fleet() {
    let fixture = Fixture::with(|config, _| config.max_agents = 0);
    let config = fixture.config("agent.yaml");
    assert_eq!(
        spawn_error(&fixture, &config).await,
        "Max agents (0) reached"
    );
}

/// Go refuses this: it counts the agent being started against itself.
#[tokio::test]
async fn a_registered_agent_can_start_in_a_full_fleet() {
    let fixture = Fixture::with(|config, options| {
        config.max_agents = 1;
        options.spawn_command = command(&["sleep", "30"]);
    });
    let config = fixture.config("agent.yaml");
    fixture.insert(AgentStatus::queued("agent_001", &config));
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let refused = fixture.spawn_agent(&config, "agent_002").await;
    assert!(matches!(refused, Err(SpawnError::MaxAgents(1))));
}

#[tokio::test]
async fn refuses_a_missing_config() {
    let fixture = Fixture::sleeping();
    let error = spawn_error(&fixture, "/does/not/exist.yaml").await;
    assert_eq!(error, "Config not found: /does/not/exist.yaml");
    assert!(
        lock(&fixture.fleet).spawning.is_empty(),
        "the place is freed"
    );
}

#[tokio::test]
async fn refuses_what_the_policy_rejects() {
    let fixture = Fixture::with(|_, options| options.policy_gate = Arc::new(Deny));
    let config = fixture.config("agent.yaml");
    let error = spawn_error(&fixture, &config).await;
    assert_eq!(error, "Spawn rejected by policy for agent agent_001");
}

#[tokio::test]
async fn refuses_an_unknown_worker_type() {
    let fixture = Fixture::with(|_, options| options.worker_registry.clear());
    let config = fixture.config("agent.yaml");
    let error = spawn_error(&fixture, &config).await;
    assert_eq!(
        error,
        format!("Unknown worker_type 'default' in {config}. Registered: []")
    );
}

#[tokio::test]
async fn refuses_ids_that_cannot_name_a_log_file() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    let long = "a".repeat(129);
    for id in ["", "../escape", "a/b", "a b", "a\0", long.as_str()] {
        let refused = fixture.spawn_agent(&config, id).await;
        assert!(matches!(refused, Err(SpawnError::InvalidAgentId)), "{id:?}");
    }
    assert!(!fixture.dir.path().join("escape.log").exists());
}

/// Overwriting the handle would leave the first process running unsupervised.
#[tokio::test]
async fn refuses_a_second_process_for_an_agent() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let error = spawn_error(&fixture, &config).await;
    assert_eq!(error, "Agent agent_001 is already running");
}

#[tokio::test]
async fn starts_nothing_once_closing() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let pid = fixture.process("agent_001").pid();
    fixture.shutdown().await;
    assert!(!is_alive(pid));
    assert_eq!(
        spawn_error(&fixture, &config).await,
        "Manager is shutting down"
    );
}

#[test]
fn default_command_runs_a_python_module() {
    let argv = default_spawn_command("mymod", "/cfg.toml", "agent_007");
    let expected = "python3 -m mymod --config /cfg.toml --agent-id agent_007";
    assert_eq!(argv.join(" "), expected);
}

#[tokio::test]
async fn reports_commands_that_cannot_run() {
    let fixture = Fixture::running(command(&[]));
    let config = fixture.config("agent.yaml");
    let error = spawn_error(&fixture, &config).await;
    assert_eq!(error, "Failed to spawn agent: empty spawn command");
    assert!(fixture.agent("agent_001").is_none());

    let fixture = Fixture::running(command(&["/no/such/binary"]));
    let config = fixture.config("agent.yaml");
    let error = spawn_error(&fixture, &config).await;
    assert!(error.starts_with("Failed to spawn agent: "), "{error}");
}

/// Arguments reach the worker as they are; no shell reads them.
#[tokio::test]
async fn arguments_are_not_interpreted() {
    let fixture = Fixture::with(|_, options| {
        options.spawn_command =
            Arc::new(|_, config, id| ["printf", "%s|%s", config, id].map(str::to_owned).to_vec());
    });
    let config = fixture.config("$(touch pwned); `id`.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let process = fixture.process("agent_001");
    process.wait_exit(STOP_TIMEOUT).await.unwrap();
    let log = fs::read_to_string(fixture.log_dir().join("agent_001.log")).unwrap();
    assert_eq!(log, format!("{config}|agent_001"));
}

#[test]
fn allocates_ids_past_every_known_one() {
    let fixture = Fixture::new();
    assert_eq!(fixture.allocate_agent_id(), "agent_000");
    fixture.note_agent_id("agent_010");
    assert_eq!(fixture.allocate_agent_id(), "agent_011");
    fixture.note_agent_id("not-a-number");
    fixture.add("agent_020", "running");
    assert_eq!(fixture.sync_next_agent_index(), 21);
    assert_eq!(fixture.allocate_agent_id(), "agent_021");
}

#[test]
fn ids_with_absurd_indexes_do_not_move_the_allocator() {
    let huge = i64::MAX.to_string();
    for id in [
        "not-a-number",
        "agent_",
        "agent_-1",
        "agent_+1",
        "agent_99999999999999999999999",
        &format!("agent_{huge}"),
        &format!("agent_{}", u64::MAX),
    ] {
        assert_eq!(parse_agent_index(id), None, "{id}");
    }
    let fixture = Fixture::new();
    fixture.add(&format!("agent_{huge}"), "running");
    assert_eq!(fixture.allocate_agent_id(), "agent_000");
}

fn worker_env(fixture: &Fixture) -> BTreeMap<String, String> {
    fixture.build_worker_env(None, None, &Object::new(), "agent_001")
}

#[test]
fn workers_get_their_own_token_and_never_the_secret() {
    let secret = "fleet-secret"; // pragma: allowlist secret
    for var in ["", "CUSTOM_WORKER_TOKEN"] {
        let name = if var.is_empty() {
            "UTERM_MANAGER_WORKER_TOKEN"
        } else {
            var
        };
        let fixture = Fixture::with(|config, options| {
            var.clone_into(&mut config.auth_worker_token_env_var);
            options.environment = environment(&[
                (name, secret),
                ("UTERM_MANAGER_API_TOKEN", "operator"),
                ("UTERM_X", "1"),
                ("AWS_SECRET_ACCESS_KEY", "unrelated"),
            ]);
        });
        let env = worker_env(&fixture);
        let expected = derive_agent_token(secret, "agent_001");
        assert_eq!(env["UTERM_MANAGER_API_TOKEN"], expected);
        assert_eq!(env["UTERM_X"], "1");
        assert!(env.contains_key("PATH"));
        assert!(!env.contains_key(name) && !env.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert!(!env.values().any(|v| v == secret));
    }
}

#[test]
fn workers_are_told_how_to_name_themselves() {
    let fixture = Fixture::new();
    assert_eq!(worker_env(&fixture)["UTERM_NAME_STYLE"], "random");
    assert!(!worker_env(&fixture).contains_key("UTERM_NAME_BASE"));
    "crew".clone_into(&mut lock(&fixture.supervisor.naming).base);
    assert_eq!(worker_env(&fixture)["UTERM_NAME_BASE"], "crew");
}

#[tokio::test]
async fn a_worker_sees_the_environment_built_for_it() {
    let fixture = Fixture::with(|_, options| {
        options.spawn_command =
            script(r#"printf '%s %s %s' "$WORKER_AGENT" "$WORKER_CONFIG" "$SECRET""#);
        options.environment = environment(&[("SECRET", "leak")]);
    });
    let config = fixture.config_with("agent.yaml", "worker_type: default\nnested: {a: [1]}\n");
    fixture.insert(AgentStatus::queued("agent_001", &config));
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let process = fixture.process("agent_001");
    process.wait_exit(STOP_TIMEOUT).await.unwrap();
    let log = fs::read_to_string(fixture.log_dir().join("agent_001.log")).unwrap();
    let raw = json!({"worker_type": "default", "nested": {"a": [1]}});
    assert_eq!(log, format!("agent_001 {raw} "));
}

#[test]
fn a_sole_worker_type_serves_as_the_default() {
    let entry = || Arc::new(Worker) as Arc<dyn WorkerRegistryEntry>;
    let fixture = Fixture::with(|_, options| {
        options.worker_registry = BTreeMap::from([("special".to_owned(), entry())]);
    });
    assert!(fixture.registry_entry("special", "c.yaml").is_ok());
    assert!(fixture.registry_entry("default", "c.yaml").is_ok());
    assert!(fixture.registry_entry("other", "c.yaml").is_err());

    let fixture = Fixture::with(|_, options| {
        options.worker_registry = ["a", "b"].map(|name| (name.to_owned(), entry())).into();
    });
    let error = fixture.registry_entry("zzz", "/cfg").err().unwrap();
    assert_eq!(
        error.to_string(),
        "Unknown worker_type 'zzz' in /cfg. Registered: ['a', 'b']"
    );
}

#[test]
fn worker_type_is_read_from_yaml_and_json() {
    let kind = |text: &str| parse_worker_config(text).unwrap().0;
    assert_eq!(kind("worker_type: custom\nfoo: bar\n"), "custom");
    assert_eq!(
        kind("# worker_type: no\nworker_type: 'custom' # yes\n"),
        "custom"
    );
    // Go's line scan takes the nested key for the document's own.
    assert_eq!(kind("child:\n  worker_type: nested\n"), "default");
    assert_eq!(kind(r#"{"worker_type": "json"}"#), "json");
    for text in [
        r#"{"worker_type": ""}"#,
        "worker_type:\n",
        "- a\n- b\n",
        "",
        "{}",
    ] {
        assert_eq!(kind(text), "default", "{text:?}");
    }
    assert!(parse_worker_config("a: [unclosed").is_err());
}

/// The parser quotes the document in its errors, which may hold credentials.
#[tokio::test]
async fn an_unreadable_config_runs_as_the_default_type_without_logging_it() {
    let fixture = Fixture::running(command(&["true"]));
    let data = fs::read_to_string("../../spec/manager_diagnostics.json").unwrap();
    let row: serde_json::Value = serde_json::from_str(&data).unwrap();
    let marker = row["marker"].as_str().unwrap();
    let config = fixture.config_with(&format!("{marker}.yaml"), "password: [hunter2");
    crate::manager::log::capture::take();
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let log = crate::manager::log::capture::take();
    assert!(log.contains("worker_type_read_failed"), "{log}");
    assert!(!log.contains(marker), "{log}");
    assert!(!log.contains("hunter2"), "{log}");

    let config = fixture.config_with("big.yaml", &format!("a: {}", "b".repeat(1024 * 1024)));
    fixture.spawn_agent(&config, "agent_002").await.unwrap();
    let log = crate::manager::log::capture::take();
    assert!(log.contains("worker_type_read_failed") && !log.contains("big.yaml"));
}

fn argv(program: &str) -> Vec<String> {
    vec![program.to_owned()]
}

#[tokio::test]
async fn reports_logs_that_cannot_be_opened() {
    let fixture = Fixture::with(|config, _| {
        let blocker = config.log_dir.clone();
        fs::write(&blocker, "").unwrap();
        config.log_dir = format!("{blocker}/logs");
    });
    let spawned = fixture.spawn_process("agent_001", &argv("true"), &BTreeMap::new());
    assert!(spawned.is_err(), "the log dir cannot be created");

    let fixture = Fixture::new();
    fs::create_dir_all(fixture.log_dir().join("agent_001.log")).unwrap();
    let spawned = fixture.spawn_process("agent_001", &argv("true"), &BTreeMap::new());
    assert!(spawned.is_err(), "the log file is a directory");
}

#[tokio::test]
async fn rotates_an_oversized_log() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.log_dir()).unwrap();
    let log = fixture.log_dir().join("agent_001.log");
    let file = fs::File::create(&log).unwrap();
    file.set_len(WORKER_LOG_MAX_BYTES + 1).unwrap();
    let env = worker_env(&fixture);
    let process = fixture.spawn_process("agent_001", &argv("true"), &env);
    process.unwrap().wait_exit(STOP_TIMEOUT).await.unwrap();
    let previous = fs::metadata(fixture.log_dir().join("agent_001.log.prev")).unwrap();
    assert_eq!(previous.len(), WORKER_LOG_MAX_BYTES + 1);
    assert_eq!(fs::metadata(&log).unwrap().len(), 0);
}

#[test]
fn logs_go_to_a_default_directory() {
    let fixture = Fixture::with(|config, _| config.log_dir.clear());
    assert_eq!(fixture.log_dir(), Path::new("logs/workers"));
}

#[tokio::test]
async fn escalates_to_sigkill() {
    let fixture = Fixture::new();
    let process = FakeProcess {
        timeouts: Mutex::new(1),
        ..FakeProcess::default()
    };
    fixture
        .stop_process("agent_001", &process, Duration::ZERO)
        .await;
    let sent = lock(&process.signals).clone();
    assert_eq!(sent, [GroupSignal::Terminate, GroupSignal::Kill]);

    let exited = FakeProcess {
        exit: Some(0),
        ..FakeProcess::default()
    };
    fixture
        .stop_process("agent_001", &exited, Duration::ZERO)
        .await;
    assert!(lock(&exited.signals).is_empty(), "its pid may be reused");
}

#[tokio::test]
async fn kills_a_process_that_ignores_sigterm() {
    let fixture = Fixture::running(script(
        r#"trap "" TERM; echo ready; sleep 30 & wait; sleep 30"#,
    ));
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let log = fixture.log_dir().join("agent_001.log");
    wait_for("the trap", || {
        fs::read_to_string(&log).is_ok_and(|l| !l.is_empty())
    })
    .await;
    let process = fixture.process("agent_001");
    let short = Duration::from_millis(50);
    assert_eq!(
        process.wait_exit(Duration::from_millis(1)).await,
        Err(WaitTimeout)
    );
    fixture.stop_process("agent_001", &*process, short).await;
    assert_eq!(process.poll(), Some(-1));
    let pid = process.pid();
    wait_for("the whole group to die", || !is_alive(-pid)).await;
}

/// A leader that exits on `SIGTERM` may leave children that ignore it.
#[tokio::test]
async fn kills_what_a_stopped_leader_leaves_behind() {
    let fixture = Fixture::running(script(
        r#"(trap "" TERM; echo ready; sleep 30; sleep 30) & wait"#,
    ));
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let log = fixture.log_dir().join("agent_001.log");
    wait_for("the trap", || {
        fs::read_to_string(&log).is_ok_and(|l| !l.is_empty())
    })
    .await;
    let pid = fixture.process("agent_001").pid();
    fixture.kill_agent("agent_001").await;
    wait_for("the whole group to die", || !is_alive(-pid)).await;
}

#[tokio::test]
async fn dropping_a_handle_kills_the_group() {
    // Both sleeps hold the other end, which closes when the last of them is
    // gone. When the system gets round to reaping them is not looked at.
    let (held, watched) = std::os::unix::net::UnixStream::pair().unwrap();
    watched.set_nonblocking(true).unwrap();
    let mut watched = tokio::net::UnixStream::from_std(watched).unwrap();
    let mut command = tokio::process::Command::new("sh");
    command.args(["-c", "sleep 600 & echo up; sleep 600"]);
    command.stdout(std::os::fd::OwnedFd::from(held));
    let process = ManagedProcess::spawn(command).unwrap();
    let group = process.pid();
    let mut said = [0; 3];
    watched.read_exact(&mut said).await.unwrap();
    assert_eq!(&said, b"up\n");
    drop(process);
    // Only a group left alone is still there after this long.
    let over = tokio::time::timeout(Duration::from_secs(300), watched.read(&mut said));
    let alive = || is_alive(-group);
    let end = over.await;
    let end = end.unwrap_or_else(|_| panic!("left running; has the group members: {}", alive()));
    assert_eq!(end.unwrap(), 0, "the group said more: {said:?}");
}

/// A kill does not reach the child of a process that is forking just then. One
/// that joins the group between the kill and the end of its leader is no
/// different. The runtime has one thread, so nothing is reaped until the wait.
#[tokio::test]
async fn whoever_joins_a_group_as_it_is_killed_is_killed_too() {
    let mut command = tokio::process::Command::new("sleep");
    command.arg("600");
    let process = ManagedProcess::spawn(command).unwrap();
    let group = process.pid();
    drop(process);
    let mut late = tokio::process::Command::new("sleep");
    late.arg("600").process_group(group).kill_on_drop(true);
    let mut late = late.spawn().unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(300), late.wait());
    let status = ended.await.expect("the late process was left alone");
    let signal = std::os::unix::process::ExitStatusExt::signal(&status.unwrap());
    assert_eq!(signal, Some(9));
}

/// Any worker can report any pid; the manager must not act on it.
#[tokio::test]
async fn never_signals_a_pid_it_was_told() {
    let mut command = tokio::process::Command::new("sleep");
    command.arg("30");
    let bystander = ManagedProcess::spawn(command).unwrap();
    let fixture = Fixture::new();
    let body = json!({"state": "running", "pid": bystander.pid()}).to_string();
    fixture.post("/agent/agent_001/status", &body).await;
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.pid, Some(i64::from(bystander.pid())));

    fixture.kill_agent("agent_001").await;
    assert_eq!(fixture.state("agent_001"), "stopped");
    fixture.kill_excess(1, &[agent]).await;
    assert!(fixture.agent("agent_001").is_none());
    assert_eq!(bystander.poll(), None, "the bystander must survive");
}

/// Each anchor repeats the last one nine times over.
#[test]
fn a_config_cannot_expand_without_bound() {
    let mut text = "a0: &a0 [x, x, x, x, x, x, x, x, x]\n".to_owned();
    for level in 1..12 {
        let aliases = vec![format!("*a{}", level - 1); 9].join(", ");
        text.push_str(&["a", &level.to_string(), ": &a", &level.to_string()].concat());
        text.push_str(&[" [", &aliases, "]\n"].concat());
    }
    assert!(parse_worker_config(&text).is_err());
    assert!(parse_worker_config(&"[".repeat(100_000)).is_err());
}

/// Agents and processes count alike towards the next id.
#[test]
fn allocation_vectors() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/managerprocess_golden.json"
    );
    let golden: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    for case in golden["allocations"].as_array().unwrap() {
        let fixture = Fixture::new();
        for id in case["agents"].as_array().unwrap() {
            fixture.add(id.as_str().unwrap(), "running");
        }
        for id in case["processes"].as_array().unwrap() {
            let process = Arc::new(FakeProcess::default());
            let id = id.as_str().unwrap().to_owned();
            lock(&fixture.fleet).processes.insert(id, process);
        }
        assert_eq!(
            Some(fixture.sync_next_agent_index()),
            case["next_index"].as_u64()
        );
        for id in case["allocated"].as_array().unwrap() {
            assert_eq!(fixture.allocate_agent_id(), id.as_str().unwrap(), "{case}");
        }
    }
}
