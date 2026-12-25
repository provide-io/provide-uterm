// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The logins that opened while the server was down.
//!
//! Before it notifies, `pam_uterm` leaves the event in
//! `uterm-cap-<pid>.login`, next to the capture socket. Only root can have
//! written such a record, and only one whose process still runs counts. The
//! directory has to be root's or the server's own. The records stay: they are
//! not this server's to remove.

use std::fs::File;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use rustix::fs::{open, openat, Dir, Mode, OFlags};
use rustix::io::Errno;

use super::login::StartTicks;
use crate::pty::{parse_event, PamEvent, PamEventKind, PamMode};
use crate::server::{log_info, log_warn};

/// A record is a few hundred bytes.
const MAX_RECORD_BYTES: u64 = 16 * 1024;
/// Who writes the records.
const ROOT: u32 = 0;
/// Write permission for everybody.
const ANYBODY_WRITES: u32 = 0o002;
/// Write permission for anybody but the owner.
const OTHERS_WRITE: u32 = 0o022;

/// The pid in a record's name.
fn pid_of(name: &str) -> Option<i64> {
    let pid = name.strip_prefix("uterm-cap-")?.strip_suffix(".login")?;
    let digits = !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit());
    pid.parse().ok().filter(|_| digits)
}

/// Who may own what is on disk. Another user could have written it.
#[derive(Clone, Copy)]
pub(super) struct Owners {
    /// Root or the server.
    pub(super) directory: [u32; 2],
    pub(super) record: u32,
}

impl Owners {
    /// Those to trust in a server that runs as `server`.
    pub(super) fn of(server: u32) -> Self {
        Self {
            directory: [ROOT, server],
            record: ROOT,
        }
    }
}

/// The capture directory, if it can be trusted. Its group may write, as that is
/// how producers make their files; everybody may not.
fn judged(directory: File, owners: Owners) -> Result<File, &'static str> {
    let metadata = directory.metadata().map_err(|_| "cannot_stat")?;
    if !owners.directory.contains(&metadata.uid()) {
        return Err("wrong_owner");
    }
    if metadata.mode() & ANYBODY_WRITES != 0 {
        return Err("writable");
    }
    Ok(directory)
}

/// The names in an open directory, in order.
fn names_in(directory: &File) -> Vec<String> {
    let entries = Dir::read_from(directory).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.file_name().to_str().ok().map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// The logins recorded in `directory` that are still open.
pub(super) fn scan(path: &Path, owners: Owners, start_ticks: StartTicks) -> Vec<PamEvent> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let opened = match open(path, flags, Mode::empty()) {
        // Nobody has logged in yet.
        Err(Errno::NOENT) => return Vec::new(),
        opened => opened.map(File::from).map_err(|_| "cannot_open"),
    };
    let directory = match opened.and_then(|directory| judged(directory, owners)) {
        Ok(directory) => directory,
        Err(reason) => {
            log_warn(&format!(
                "pam_capture_adopt_skipped dir={} reason={reason}",
                path.display()
            ));
            return Vec::new();
        }
    };
    let mut found = Vec::new();
    for name in names_in(&directory) {
        let Some(pid) = pid_of(&name) else {
            continue;
        };
        let login = read(&directory, &name, owners.record)
            .and_then(|record| login_of(&record, path, pid, start_ticks));
        match login {
            Ok(Some(event)) => found.push(event),
            Ok(None) => log_info(&format!(
                "pam_capture_adopt_skipped pid={pid} reason=login_ended"
            )),
            Err(reason) => log_warn(&format!(
                "pam_capture_adopt_skipped pid={pid} reason={reason}"
            )),
        }
    }
    found
}

/// What the record `name` holds, if `owner` alone can have written it.
fn read(directory: &File, name: &str, owner: u32) -> Result<Vec<u8>, &'static str> {
    // Judged once it is open, so nothing can be swapped in between. A FIFO is
    // not waited for.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = openat(directory, name, flags, Mode::empty()).map_err(|_| "cannot_open")?;
    let file = File::from(file);
    let metadata = file.metadata().map_err(|_| "cannot_stat")?;
    if !metadata.is_file() {
        return Err("not_regular_file");
    }
    if metadata.uid() != owner {
        return Err("wrong_owner");
    }
    if metadata.mode() & OTHERS_WRITE != 0 {
        return Err("writable");
    }
    let mut record = Vec::new();
    let read = file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut record);
    read.map_err(|_| "read_failed")?;
    if record.len() as u64 > MAX_RECORD_BYTES {
        return Err("too_large");
    }
    Ok(record)
}

/// The login of the record of `pid`, or `None` when it has ended.
fn login_of(
    record: &[u8],
    directory: &Path,
    pid: i64,
    start_ticks: StartTicks,
) -> Result<Option<PamEvent>, &'static str> {
    let event = parse_event(record).ok_or("bad_json")?;
    if event.event != PamEventKind::Open || event.mode != PamMode::Capture {
        return Err("wrong_event");
    }
    let socket = directory.join(format!("uterm-cap-{pid}.sock"));
    let same_socket = event.capture_socket.as_deref().map(Path::new) == Some(&socket);
    if event.pid != pid {
        return Err("pid_mismatch");
    }
    if !same_socket {
        return Err("socket_mismatch");
    }
    let running = event.start_ticks.is_some() && start_ticks(pid) == event.start_ticks;
    Ok(running.then_some(event))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    use serde_json::{json, Value};

    use super::*;

    const STARTED: StartTicks = |pid| (pid < 100).then_some(pid * 10);

    fn record(directory: &Path, pid: i64, changes: &Value) {
        let mut record = json!({
            "event": "open", "mode": "capture", "username": "ada", "tty": "pts/1",
            "pid": pid, "start_ticks": pid * 10,
            "capture_socket": directory.join(format!("uterm-cap-{pid}.sock")),
        });
        for (key, value) in changes.as_object().unwrap() {
            record[key] = value.clone();
        }
        let path = directory.join(format!("uterm-cap-{pid}.login"));
        fs::write(&path, record.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn only_sound_records_of_running_logins_are_taken() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let me = fs::metadata(path).unwrap().uid();
        record(path, 1, &json!({}));
        record(path, 2, &json!({"event": "close"}));
        record(path, 3, &json!({"mode": "notify"}));
        record(path, 4, &json!({"capture_socket": "/tmp/uterm-cap-4.sock"}));
        record(path, 5, &json!({"start_ticks": 7}));
        record(path, 6, &json!({"start_ticks": null}));
        record(path, 7, &json!({"pid": 1}));
        record(path, 8, &json!({"filler": "x".repeat(20_000)}));
        record(path, 9, &json!({}));
        let writable = fs::Permissions::from_mode(0o664);
        fs::set_permissions(path.join("uterm-cap-9.login"), writable).unwrap();
        fs::write(path.join("uterm-cap-10.login"), "{").unwrap();
        symlink(
            path.join("uterm-cap-1.login"),
            path.join("uterm-cap-11.login"),
        )
        .unwrap();
        fs::create_dir(path.join("uterm-cap-12.login")).unwrap();
        // Ended.
        record(path, 100, &json!({}));
        fs::write(path.join("uterm-cap-x.login"), "").unwrap();
        fs::write(path.join("uterm-cap-+1.login"), "").unwrap();

        let mine = Owners {
            directory: [me, me],
            record: me,
        };
        let found = scan(path, mine, STARTED);
        assert_eq!(found.iter().map(|event| event.pid).collect::<Vec<_>>(), [1]);
        assert!(scan(&path.join("missing"), mine, STARTED).is_empty());
        assert!(scan(&path.join("uterm-cap-1.login"), mine, STARTED).is_empty());
    }

    /// The reference's rows. Every file here is this user's, so the owners to
    /// trust are what changes.
    #[test]
    fn a_record_is_believed_when_root_alone_can_have_written_it() {
        const RUNNING: StartTicks = |_| Some(1);
        let corpus = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_platform_golden.json"
        );
        let corpus: Value = serde_json::from_str(&fs::read_to_string(corpus).unwrap()).unwrap();
        let rows = corpus["login_records"].as_array().unwrap();
        assert_eq!(rows.len(), 17);
        let trusted = Owners::of(1000);
        for row in rows {
            let parent = tempfile::tempdir().unwrap();
            let directory = parent.path().join("capture");
            fs::create_dir(&directory).unwrap();
            let me = fs::metadata(&directory).unwrap().uid();
            let mode = |of: &Value| {
                let mode = u32::from_str_radix(of["mode"].as_str().unwrap(), 8).unwrap();
                fs::Permissions::from_mode(mode)
            };
            let owned_by = |uid: &Value, trusted: &[u32]| {
                let uid = u32::try_from(uid.as_u64().unwrap()).unwrap();
                if trusted.contains(&uid) {
                    me
                } else {
                    me.wrapping_add(1)
                }
            };
            let (of, name) = (&row["record"], "uterm-cap-4242.login");
            let mut text = json!({
                "event": "open", "mode": "capture", "username": "ada", "tty": "pts/1",
                "pid": of["pid"], "start_ticks": 1,
                "capture_socket": directory.join("uterm-cap-4242.sock"),
            })
            .to_string();
            let size = usize::try_from(of["size"].as_u64().unwrap()).unwrap();
            text.push_str(&" ".repeat(size.saturating_sub(text.len())));
            let path = directory.join(name);
            match of["kind"].as_str().unwrap() {
                "file" => fs::write(&path, text).unwrap(),
                "symlink" => {
                    fs::write(directory.join("elsewhere"), text).unwrap();
                    symlink(directory.join("elsewhere"), &path).unwrap();
                }
                "directory" => fs::create_dir(&path).unwrap(),
                "fifo" => {
                    let made = std::process::Command::new("mkfifo").arg(&path).status();
                    assert!(made.unwrap().success());
                }
                other => panic!("no {other}"),
            }
            fs::set_permissions(&path, mode(of)).unwrap();
            fs::set_permissions(&directory, mode(&row["directory"])).unwrap();
            let owners = Owners {
                directory: [owned_by(&row["directory"]["uid"], &trusted.directory); 2],
                record: owned_by(&of["uid"], &[trusted.record]),
            };
            let adopted = !scan(&directory, owners, RUNNING).is_empty();
            assert_eq!(json!(adopted), row["adopted"], "{}", row["name"]);
        }
    }
}
