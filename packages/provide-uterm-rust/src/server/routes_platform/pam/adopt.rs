// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The logins that opened while the server was down.
//!
//! Before it notifies, `pam_uterm` leaves the event in
//! `uterm-cap-<pid>.login`, next to the capture socket. Only root can have
//! written such a record, and only one whose process still runs counts. The
//! records stay: they are not this server's to remove.

use std::fs::OpenOptions;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use super::login::StartTicks;
use crate::pty::{parse_event, PamEvent, PamEventKind, PamMode};
use crate::server::{log_info, log_warn};

/// A record is a few hundred bytes.
const MAX_RECORD_BYTES: u64 = 16 * 1024;
/// Who writes the records.
pub(super) const ROOT: u32 = 0;
/// Write permission for anybody but the owner.
const OTHERS_WRITE: u32 = 0o022;

/// The pid in a record's name.
fn pid_of(name: &str) -> Option<i64> {
    let pid = name.strip_prefix("uterm-cap-")?.strip_suffix(".login")?;
    let digits = !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit());
    pid.parse().ok().filter(|_| digits)
}

/// The logins recorded in `directory` that are still open.
pub(super) fn scan(directory: &Path, owner: u32, start_ticks: StartTicks) -> Vec<PamEvent> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        // Nobody has logged in yet.
        return Vec::new();
    };
    let mut names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
    names.sort();
    let mut found = Vec::new();
    for name in names {
        let Some(pid) = name.to_str().and_then(pid_of) else {
            continue;
        };
        match read(directory, pid, owner, start_ticks) {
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

/// The login of one record, or `None` when it has ended.
fn read(
    directory: &Path,
    pid: i64,
    owner: u32,
    start_ticks: StartTicks,
) -> Result<Option<PamEvent>, &'static str> {
    // Judged once it is open, so nothing can be swapped in between.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(format!("uterm-cap-{pid}.login")));
    let file = file.map_err(|_| "cannot_open")?;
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
    let event = parse_event(&record).ok_or("bad_json")?;
    if event.event != PamEventKind::Open || event.mode != PamMode::Capture {
        return Err("wrong_event");
    }
    let socket = directory.join(format!("uterm-cap-{pid}.sock"));
    let same_socket = event.capture_socket.as_deref().map(Path::new) == Some(&socket);
    // The reference checks the name's pid only and takes the event's for the
    // session.
    if !same_socket || event.pid != pid {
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

        let found = scan(path, me, STARTED);
        assert_eq!(found.iter().map(|event| event.pid).collect::<Vec<_>>(), [1]);
        assert!(scan(path, me.wrapping_add(1), STARTED).is_empty());
        assert!(scan(&path.join("missing"), me, STARTED).is_empty());
    }
}
