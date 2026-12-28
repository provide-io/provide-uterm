// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use rustix::process::{test_kill_process, Pid};
use serde_json::json;
use tokio::io::AsyncReadExt;

use super::pam::FakePam;
use super::*;
use crate::processgroup::tests::{forking, nobody_is_left};
use crate::pty::connector::{read_loop, write_loop};
use crate::pty::input::{WaitingInput, MAX_WAITING_INPUT};
use crate::pty::spawn::disable_echo;

pub(super) fn connector(command: &str, args: &[&str], extra: Value) -> PtyConnector {
    let mut config = object(json!({"command": command, "args": args}));
    config.extend(object(extra));
    PtyConnector::new("sess", "disp", config).unwrap()
}

/// A command that prints and stays until it is stopped. On a busy Mac the
/// output of one that exits at once can be lost (see `spawn`).
async fn printing(argument: &str) -> PtyConnector {
    let connector = connector(
        "/bin/sh",
        &["-c", "/bin/echo \"$0\"; exec cat", argument],
        json!({}),
    );
    connector.start().await.unwrap();
    connector
}

fn shell(script: &str) -> PtyConnector {
    connector("/bin/sh", &["-c", script], json!({}))
}

async fn cat() -> PtyConnector {
    let connector = connector("/bin/cat", &[], json!({}));
    connector.start().await.unwrap();
    connector
}

fn screen(connector: &PtyConnector) -> String {
    connector.snapshot()["screen"].as_str().unwrap().into()
}

pub(super) async fn screen_with(connector: &PtyConnector, text: &str) -> String {
    until(|| Some(screen(connector)).filter(|screen| screen.contains(text))).await
}

fn alive(pid: &str) -> bool {
    test_kill_process(Pid::from_raw(pid.trim().parse().unwrap()).unwrap()).is_ok()
}

/// The pid a script printed as its first line.
async fn printed_pid(connector: &PtyConnector) -> String {
    let screen = screen_with(connector, "\n").await;
    screen.lines().next().unwrap().trim().into()
}

#[tokio::test]
async fn output_is_shown() {
    let connector = printing("hi").await;
    assert_eq!(connector.display_name(), "disp");
    assert!(connector.is_connected());
    screen_with(&connector, "hi").await;
    connector.stop().await;
    assert!(!connector.is_connected());
    connector.stop().await;
}

/// Go stops answering polls the moment the child exits, so what a short
/// command printed last is never sent.
#[tokio::test]
async fn output_outlives_the_child() {
    let connector = shell("sleep 0.2; echo bye");
    connector.start().await.unwrap();
    until(|| (!connector.is_connected()).then_some(())).await;
    let frames = connector.poll_messages();
    assert_eq!(kinds(&frames), ["snapshot 80x24"]);
    assert_eq!(frames[0]["screen"], "bye\r\n");
    assert_eq!(connector.poll_messages().len(), 0);
    connector.stop().await;
}

/// macOS drops it 0.6 s after the end, unless somebody has the terminal open.
#[tokio::test]
async fn the_last_output_waits_for_its_reader() {
    let connector = connector("/bin/echo", &["bye"], json!({}));
    connector.handle_control("flow_pause");
    connector.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(connector.is_connected());
    connector.handle_control("flow_resume");
    until(|| (!connector.is_connected()).then_some(())).await;
    assert_eq!(screen(&connector), "bye\r\n");
    connector.stop().await;
}

/// On macOS a program is not gone before its output is read.
#[tokio::test]
async fn stopping_does_not_wait_for_a_reader() {
    for command in ["echo unread; exec cat", "echo unread"] {
        let connector = shell(command);
        connector.handle_control("flow_pause");
        connector.start().await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let stopping = tokio::time::timeout(Duration::from_secs(3), connector.stop());
        stopping.await.expect("stopped");
    }
}

#[tokio::test]
async fn input_reaches_the_child_and_is_not_echoed() {
    let connector = cat().await;
    assert!(connector.is_connected());
    let frames = connector.handle_input("hello\n");
    assert_eq!(kinds(&frames), ["snapshot 80x24"]);
    // Once, from cat; the terminal does not echo it as well.
    assert_eq!(screen_with(&connector, "hello\r\n").await, "hello\r\n");
    let frames = until(|| Some(connector.poll_messages()).filter(|f| !f.is_empty())).await;
    assert_eq!(kinds(&frames), ["snapshot 80x24"]);
    connector.stop().await;
}

/// More than the terminal's own buffer, for a program that is busy at first.
/// Nobody waits for it, and what it says meanwhile is shown.
#[tokio::test]
async fn a_large_paste_arrives_whole() {
    let connector = shell(
        "stty raw; echo ready; sleep 0.3; echo busy; sleep 0.3; head -c 100000 | wc -c; exec cat",
    );
    connector.start().await.unwrap();
    screen_with(&connector, "ready").await;
    connector.handle_input(&"x".repeat(99_996));
    connector.handle_input("last");
    screen_with(&connector, "busy").await;
    assert!(connector.is_connected());
    screen_with(&connector, "100000").await;
    connector.handle_input("more");
    screen_with(&connector, "more").await;
    connector.stop().await;
}

/// It is dropped whole: half a paste may be worse than none.
#[tokio::test]
async fn input_that_nobody_reads_is_dropped_in_the_end() {
    let waiting = WaitingInput::default();
    assert!(waiting.push(&vec![b'x'; MAX_WAITING_INPUT - 1]));
    assert!(!waiting.push(b"yy"));
    assert!(waiting.push(b"z"));
    assert!(!waiting.push(b"z"));
    assert!(waiting.push(b""));
    let (mut terminal, mut program) = tokio::io::duplex(1000);
    let mut read = vec![0; MAX_WAITING_INPUT];
    tokio::select! {
        error = waiting.write_to(&mut terminal) => panic!("{error}"),
        read = program.read_exact(&mut read) => assert_eq!(read.unwrap(), MAX_WAITING_INPUT),
    }
    assert!(read.starts_with(b"xx") && read.ends_with(b"xz"));
    waiting.clear();
    assert!(waiting.push(&vec![b'x'; MAX_WAITING_INPUT]));
    waiting.clear();
    // Writes what comes later too, and says when it cannot.
    let typing = async {
        assert!(waiting.push(b"on"));
        let mut read = [0; 2];
        program.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"on");
        drop(program);
        assert!(waiting.push(b"off"));
    };
    let (error, ()) = tokio::join!(soon(waiting.write_to(&mut terminal)), typing);
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
}

/// Arguments are not a command line: a shell would run this one.
#[tokio::test]
async fn arguments_are_passed_as_they_are() {
    let argument = "$(echo pwned); `id` | * \"x";
    let connector = printing(argument).await;
    screen_with(&connector, argument).await;
    connector.stop().await;
}

#[tokio::test]
async fn the_child_sees_its_environment_and_size() {
    let connector = connector(
        "/bin/sh",
        &["-c", "echo \"[$FOO]\"; stty size; tty; echo END; exec cat"],
        json!({"env": {"FOO": "bar baz"}, "cols": 132, "rows": 50}),
    );
    connector.start().await.unwrap();
    let screen = screen_with(&connector, "END").await;
    let lines: Vec<_> = screen.lines().collect();
    assert_eq!(lines[..2], ["[bar baz]", "50 132"]);
    assert!(lines[2].starts_with("/dev/"));
    connector.stop().await;
}

/// Every descriptor of the server's is closed in the child: it has its stdio
/// and no terminal of another session.
#[tokio::test]
async fn descriptors_do_not_leak() {
    let first = cat().await;
    let connector = shell("ls /dev/fd; echo END; exec cat");
    connector.start().await.unwrap();
    let screen = screen_with(&connector, "END").await;
    // `ls` has one more open, on the directory it is listing.
    let open: Vec<u32> = screen.lines().filter_map(|fd| fd.parse().ok()).collect();
    assert!(open.iter().all(|&fd| fd <= 4), "{screen}");
    connector.stop().await;
    first.stop().await;
}

#[tokio::test]
async fn snapshots() {
    let connector = connector("/bin/echo", &[], json!({"cols": 132, "rows": 50}));
    let mut snapshot = connector.snapshot();
    assert!(snapshot.remove("ts").unwrap().as_f64().unwrap() > 0.0);
    let want = json!({
        "type": "snapshot", "screen": "", "cursor": {"row": 0, "col": 0}, "cols": 132, "rows": 50,
        "screen_hash": "d41d8cd98f00b204e9800998ecf8427e", "cursor_at_end": true, // pragma: allowlist secret
        "has_trailing_space": false, "prompt_detected": null,
    });
    assert_eq!(Value::Object(snapshot), want);
}

#[tokio::test]
async fn modes() {
    let connector = connector("/bin/cat", &[], json!({}));
    let frames = connector.set_mode("hijack").unwrap();
    assert_eq!(kinds(&frames), ["worker_hello", "snapshot 80x24"]);
    assert_eq!(frames[0]["input_mode"], "hijack");
    assert_eq!(connector.input_mode(), InputMode::Hijack);
    let refused = connector.set_mode("superuser");
    assert_err(
        refused,
        "invalid mode 'superuser': must be one of ['hijack', 'open']",
    );
}

#[test]
fn backpressure_holds_messages_back() {
    let connector = connector("/bin/cat", &[], json!({}));
    connector.shared().attach();
    assert_eq!(connector.handle_control("flow_pause").len(), 0);
    connector.shared().feed(b"data");
    assert_eq!(connector.poll_messages().len(), 0);
    assert_eq!(connector.handle_control("flow_resume").len(), 0);
    assert_eq!(connector.poll_messages().len(), 1);
    assert_eq!(
        kinds(&connector.handle_control("bogus")),
        ["snapshot 80x24"]
    );
    connector.clear();
    assert_eq!(screen(&connector), "");
}

/// It holds back the child, as in the reference: nothing is read until it ends.
#[tokio::test]
async fn backpressure_stops_the_reading() {
    let connector = shell("read x; echo first; read x; echo second; read x");
    connector.start().await.unwrap();
    connector.handle_input("\n");
    screen_with(&connector, "first").await;
    connector.handle_control("flow_pause");
    connector.handle_input("\n");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Whoever holds the hijack does not let go of it.
    connector.handle_control("resume");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!screen(&connector).contains("second"));
    connector.handle_control("flow_resume");
    screen_with(&connector, "second").await;
    connector.stop().await;
}

/// The hub lets only who holds the hijack type then. Sessions of logins begin
/// in that mode.
#[tokio::test]
async fn a_hijacked_program_is_typed_to_and_answers() {
    let connector = cat().await;
    let frames = connector.handle_control("pause");
    assert_eq!(kinds(&frames), ["snapshot 80x24"]);
    assert_eq!(connector.handle_input("typed\n").len(), 1);
    assert_eq!(screen_with(&connector, "typed").await, "typed\r\n");
    assert_eq!(connector.poll_messages().len(), 1);
    connector.stop().await;
}

#[tokio::test]
async fn input_after_the_child_has_gone_is_harmless() {
    let connector = connector("/bin/echo", &[], json!({}));
    assert_eq!(connector.handle_input("early").len(), 1);
    connector.start().await.unwrap();
    until(|| (!connector.is_connected()).then_some(())).await;
    // The reader has not noticed yet: the write itself must fail.
    connector.shared().attach();
    connector.handle_input("late");
    connector.stop().await;
}

#[test]
fn analysis() {
    let connector = connector("/bin/sh", &[], json!({}));
    connector.shared().attach();
    connector.shared().feed(b"hello");
    assert_eq!(
        connector.analysis(),
        "PTYConnector command='/bin/sh' connected=True paused=False inject=False \
         cols=80 rows=24 buffer_len=5"
    );
}

#[tokio::test(start_paused = true)]
async fn a_paused_reader_gets_its_drain_interval_on_resume() {
    let connector = shell("unused");
    connector.shared().attach();
    connector.handle_control("flow_pause");
    let (mut program, reader) = tokio::io::duplex(64);
    program.write_all(b"last words").await.unwrap();
    let reading = tokio::spawn(read_loop(
        Arc::clone(connector.shared()),
        reader,
        None,
        std::future::ready(()),
    ));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(connector.is_connected());
    assert_eq!(screen(&connector).len(), 0);
    connector.handle_control("flow_resume");
    let resumed = tokio::time::Instant::now();
    reading.await.unwrap();
    assert_eq!(resumed.elapsed().as_secs(), 2);
    assert_eq!(screen(&connector), "last words");
    assert!(!connector.is_connected());
}

/// A terminal that takes nothing any more and never ends either.
#[tokio::test(start_paused = true)]
async fn an_end_that_does_not_come_after_a_failed_write_is_given_up() {
    let connector = connector("/bin/cat", &[], json!({}));
    connector.shared().attach();
    let (mut program, reader) = tokio::io::duplex(64);
    program.write_all(b"last words").await.unwrap();
    let (tap, mut tapped) = tokio::sync::mpsc::channel(4);
    let reading = read_loop(
        Arc::clone(connector.shared()),
        reader,
        Some(tap),
        std::future::pending(),
    );
    let (terminal, gone) = tokio::io::duplex(64);
    drop(gone);
    let writing = write_loop(Arc::clone(connector.shared()), terminal);
    connector.handle_input("x");
    let started = tokio::time::Instant::now();
    tokio::join!(reading, writing);
    assert_eq!(started.elapsed().as_secs(), 2);
    assert!(!connector.is_connected());
    assert_eq!(tapped.recv().await.unwrap(), b"last words");
    assert!(tapped.recv().await.is_none());
    // A start after that reads as if nothing had been.
    connector.start().await.unwrap();
    connector.handle_control("flow_pause");
    connector.handle_input("held\n");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!screen(&connector).contains("held"));
    connector.stop().await;
}

#[tokio::test]
async fn the_reader_stops_at_the_end_of_file() {
    let connector = connector("/bin/cat", &[], json!({}));
    connector.shared().attach();
    let (mut writer, reader) = tokio::io::duplex(64);
    let reading = tokio::spawn(read_loop(
        Arc::clone(connector.shared()),
        reader,
        None,
        std::future::pending(),
    ));
    writer.write_all(b"hello").await.unwrap();
    drop(writer);
    soon(reading).await.unwrap();
    assert!(!connector.is_connected());
    assert_eq!(screen(&connector), "hello");
}

#[test]
fn the_buffer_is_capped_in_characters() {
    let connector = connector("/bin/cat", &[], json!({}));
    connector
        .shared()
        .feed("é".repeat(BUFFER_CAP - 4).as_bytes());
    connector.shared().feed(&[b'b'; 10]);
    assert_eq!(connector.shared().buffer_len(), BUFFER_CAP);
    let screen = screen(&connector);
    assert_eq!(screen.chars().count(), BUFFER_CAP);
    assert!(screen.starts_with('é') && screen.ends_with("bbbbbbbbbb"));
}

#[tokio::test]
async fn starting_twice_is_refused_and_starting_again_is_not() {
    let connector = cat().await;
    assert_err(connector.start().await, "already started");
    connector.stop().await;
    connector.start().await.unwrap();
    connector.handle_input("again\n");
    screen_with(&connector, "again").await;
    connector.stop().await;
}

#[tokio::test]
async fn a_background_writer_cannot_keep_an_exited_program_connected() {
    let case: Value =
        serde_json::from_str(&std::fs::read_to_string("../../spec/pty_shutdown.json").unwrap())
            .unwrap();
    let writer = &case["background_writer"];
    let connector = shell(writer["script"].as_str().unwrap());
    connector.start().await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while connector.is_connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let output = screen(&connector);
    connector.stop().await;
    ended.expect("terminal stayed open after the program exited");
    assert!(output.contains(writer["output"].as_str().unwrap()));
}

/// A cleanup handler can still write to its terminal before saving.
#[tokio::test]
async fn a_hangup_does_not_interrupt_the_childs_cleanup() {
    let dir = short_dir();
    let file = socket_in(&dir, "saved");
    let case: Value =
        serde_json::from_str(&std::fs::read_to_string("../../spec/pty_shutdown.json").unwrap())
            .unwrap();
    let connector = connector(
        "/bin/sh",
        &["-c", case["script"].as_str().unwrap(), &file],
        json!({}),
    );
    connector.start().await.unwrap();
    screen_with(&connector, case["ready"].as_str().unwrap()).await;
    connector.stop().await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), case["saved"]);
}

/// The hangup comes first, so a child can put its affairs in order.
#[tokio::test]
async fn a_child_may_act_on_the_hangup() {
    let dir = short_dir();
    let file = socket_in(&dir, "saved");
    let connector = connector(
        "/bin/sh",
        &[
            "-c",
            "trap 'echo saved > \"$0\"; exit' HUP; echo ready; while :; do sleep 0.05; done",
            &file,
        ],
        json!({}),
    );
    connector.start().await.unwrap();
    screen_with(&connector, "ready").await;
    connector.stop().await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "saved\n");
}

#[tokio::test]
async fn a_child_that_ignores_the_hangup_is_killed() {
    let mut connector = shell("trap '' HUP; echo $$; exec sleep 30 </dev/null");
    connector.stop_grace = Duration::from_millis(60);
    connector.start().await.unwrap();
    let pid = printed_pid(&connector).await;
    assert!(alive(&pid));
    soon(connector.stop()).await;
    // Reaped as well as dead: a zombie still answers.
    assert!(!alive(&pid));
    assert!(!connector.is_connected());
}

#[tokio::test]
async fn dropping_a_connector_kills_and_reaps_the_child() {
    let connector = shell("trap '' HUP; echo $$; exec sleep 30");
    connector.start().await.unwrap();
    let pid = printed_pid(&connector).await;
    drop(connector);
    until(|| (!alive(&pid)).then_some(())).await;
}

/// Asked to stop, and when nobody is left to ask.
#[tokio::test]
async fn whoever_is_forked_during_the_kill_is_killed_too() {
    for round in 0..6 {
        let connector = shell(&format!("echo $$; {}", forking()));
        connector.start().await.unwrap();
        let screen = screen_with(&connector, "up").await;
        let group = screen.lines().next().unwrap().trim().parse().unwrap();
        if round % 2 == 0 {
            soon(connector.stop()).await;
        }
        drop(connector);
        nobody_is_left(group).await;
    }
}

/// `stop` is not held up by a write the child will never read.
#[tokio::test]
async fn a_blocked_write_does_not_block_stopping() {
    let connector = shell("stty raw; echo ready; exec sleep 30");
    connector.start().await.unwrap();
    screen_with(&connector, "ready").await;
    connector.handle_input(&"x".repeat(MAX_WAITING_INPUT));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(connector.is_connected());
    soon(connector.stop()).await;
}

#[tokio::test]
async fn a_command_that_does_not_exist() {
    let dir = short_dir();
    let connector = connector(&socket_in(&dir, "missing-binary"), &[], json!({}));
    assert_err(connector.start().await, "cannot run");
    assert!(!connector.is_connected());
}

#[tokio::test]
async fn an_unknown_user_stops_the_start() {
    let connector = connector(
        "/bin/echo",
        &[],
        json!({"run_as": "__no_such_user_xyzzy__"}),
    );
    assert_err(connector.start().await, "no such OS user");
    assert!(!connector.is_connected());
}

/// Not run with the server's group while the caller believes otherwise.
#[tokio::test]
async fn a_group_without_a_user_is_refused() {
    let connector = connector("/bin/echo", &[], json!({"run_as_gid": 1000}));
    assert_err(connector.start().await, "run_as_gid requires 'run_as'");
}

#[tokio::test]
async fn injection_sets_up_a_capture_socket_and_removes_it() {
    let dir = short_dir();
    let mut connector = connector(
        "/bin/sh",
        &["-c", "ls -ld \"$UTERM_CAPTURE_SOCKET\"; echo END; exec cat"],
        json!({"inject": true}),
    );
    connector.temp_root = Some(dir.path().into());
    connector.start().await.unwrap();
    let screen = screen_with(&connector, "END").await;
    assert!(screen.starts_with("srw-------"), "{screen}");
    let made: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    let made = made.into_iter().next().unwrap().unwrap();
    let mode = std::os::unix::fs::PermissionsExt::mode(&made.metadata().unwrap().permissions());
    assert_eq!(mode & 0o777, 0o700);
    connector.stop().await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    // Dropped rather than stopped, it cleans up as well.
    connector.start().await.unwrap();
    drop(connector);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn capture_that_cannot_be_set_up_stops_the_start() {
    let dir = short_dir();
    let start = |root: PathBuf| async move {
        let mut connector = connector("/bin/echo", &[], json!({"inject": true}));
        connector.temp_root = Some(root);
        connector.start().await
    };
    let missing = start(dir.path().join("missing")).await;
    assert_err(missing, "create capture directory");
    let long = dir.path().join("d".repeat(120));
    std::fs::create_dir(&long).unwrap();
    assert_err(start(long.clone()).await, "bind socket");
    assert_eq!(std::fs::read_dir(&long).unwrap().count(), 0);
}

/// Logs in as a user who does not exist, so that a start which gets through
/// PAM ends at the user lookup.
fn login(pam: &FakePam) -> PtyConnector {
    let user = json!({"username": "uterm-no-such-user", "password": "pw"}); // pragma: allowlist secret
    let mut connector = connector("/bin/sh", &[], user).with_pam_backend(Arc::new(pam.clone()));
    connector.is_root = || true;
    connector
}

#[tokio::test]
async fn a_login_takes_root_and_a_backend() {
    let mut connector = login(&FakePam::default());
    connector.is_root = || false;
    let refused = connector.start().await;
    assert_err(refused, "requires the server to run as root");
    let stub = login(&FakePam::default()).with_pam_backend(Arc::new(StubPamBackend));
    assert_err(stub.start().await, "libpam not available");
}

#[tokio::test]
async fn a_login_refused_at_any_step_stops_the_start() {
    let pam = FakePam::default();
    for (pam, want) in [
        (
            FakePam {
                deny: true,
                ..pam.clone()
            },
            "denied",
        ),
        (
            FakePam {
                acct_error: Some("expired".into()),
                ..pam.clone()
            },
            "expired",
        ),
        (
            FakePam {
                open_error: Some("no session".into()),
                ..pam.clone()
            },
            "no session",
        ),
        // Past PAM; and the session it opened is closed again.
        (pam.clone(), "no such OS user: 'uterm-no-such-user'"),
    ] {
        assert_err(login(&pam).start().await, want);
        let opened = pam.opened.load(Ordering::SeqCst);
        assert_eq!(pam.closed.load(Ordering::SeqCst), opened);
    }
    assert_eq!(pam.opened.load(Ordering::SeqCst), 1);
}

/// With no password there is no login, but the user is still who it runs as.
#[tokio::test]
async fn a_username_alone_is_resolved_without_pam() {
    let map = UidMap::new(
        [("app".into(), "__no_such_user_xyzzy__".into())].into(),
        false,
    );
    let connector = connector("/bin/sh", &[], json!({"username": "app"})).with_uid_map(map);
    assert_err(connector.start().await, "no such OS user");
}

#[test]
fn only_a_terminal_can_stop_echoing() {
    let (reader, _writer) = std::io::pipe().unwrap();
    assert!(disable_echo(&reader).is_err());
}

/// Whoever may type in the session can print it all.
#[tokio::test]
async fn the_servers_own_environment_stays_with_the_server() {
    // Cargo sets this one for every test, as an operator sets a secret.
    const OF_THE_SERVER: &str = "CARGO_MANIFEST_DIR";
    assert!(std::env::var_os(OF_THE_SERVER).is_some());
    // Names only, so that a failure prints nobody's secrets.
    let script = "env | sed 's/=.*//'; echo over";
    let connector = PtyConnector::new(
        "s",
        "d",
        object(json!({"command": "/bin/sh", "args": ["-c", script], "env": {"MINE": "1"}})),
    )
    .unwrap();
    connector.start().await.unwrap();
    let screen = screen_with(&connector, "over").await;
    let names: Vec<_> = screen.lines().collect();
    assert!(!names.contains(&OF_THE_SERVER));
    assert!(names.contains(&"PATH") && names.contains(&"MINE"));
    connector.stop().await;
}
