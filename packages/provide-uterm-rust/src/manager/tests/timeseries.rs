// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;

use super::*;
use crate::manager::timeseries::{read_tail_bytes, RETENTION_S};
use crate::manager::{Clock, SwarmStatus, TimeseriesManager, TimeseriesPlugin};

fn status() -> SwarmStatus {
    SwarmStatus {
        total_agents: 2,
        running: 1,
        completed: 1,
        ..SwarmStatus::default()
    }
}

fn at(time: f64) -> Clock {
    Arc::new(move || time)
}

fn recorder(dir: &TempDir) -> TimeseriesManager {
    TimeseriesManager::new(dir.path().to_str().unwrap(), 1, None, at(1000.0))
}

fn reasons(rows: &[Object]) -> Vec<&str> {
    rows.iter().map(|r| r["reason"].as_str().unwrap()).collect()
}

#[test]
fn samples_are_written_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let series = recorder(&dir);
    assert!(series.read_tail(5).is_empty(), "there is no file yet");
    for reason in ["startup", "a", "b"] {
        series.write_sample(&status(), reason);
    }
    let rows = series.read_tail(10);
    assert_eq!(
        Value::Object(rows[0].clone()),
        json!({"ts": 1000.0, "reason": "startup", "total_agents": 2, "running": 1,
               "completed": 1, "errors": 0, "stopped": 0, "uptime_seconds": 0.0})
    );
    // Go returns one row fewer than asked for.
    assert_eq!(reasons(&series.recent(2)), ["a", "b"]);
    assert_eq!(reasons(&series.recent(0)), ["b"]);
    assert_eq!(reasons(&series.recent(i64::MIN)), ["b"]);
    assert_eq!(series.recent(6000).len(), 3);
    let info = Value::Object(series.info());
    let path = series.path().display().to_string();
    assert_eq!(
        info,
        json!({"path": path, "interval_seconds": 1, "samples": 0})
    );
}

#[test]
fn lines_that_are_not_rows_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let series = recorder(&dir);
    fs::write(series.path(), "").unwrap();
    assert_eq!(series.read_tail(5).len(), 0);
    let text = b"not-json\nnull\n[1]\n\xff\n\n{\"reason\":\"ok\"}\n{\"reason\":\"torn";
    fs::write(series.path(), text).unwrap();
    assert_eq!(reasons(&series.read_tail(10)), ["ok"]);
}

#[test]
fn a_long_file_is_read_from_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let series = recorder(&dir);
    let line = |i: usize| format!("{{\"reason\":\"{i}\",\"pad\":\"{}\"}}\n", "é".repeat(200));
    fs::write(series.path(), (0..2000).map(line).collect::<String>()).unwrap();
    let rows = series.read_tail(1500);
    assert_eq!(rows.len(), 1500);
    assert_eq!(
        (&rows[0]["reason"], &rows[1499]["reason"]),
        (&json!("500"), &json!("1999"))
    );
}

/// A file whose `seeks`-th seek fails, or whose every read does.
struct Failing {
    seeks: usize,
    read: bool,
}

impl Seek for Failing {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        self.seeks = self.seeks.checked_sub(1).ok_or(io::ErrorKind::Other)?;
        Ok(100)
    }
}

impl Read for Failing {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        if self.read {
            Err(io::ErrorKind::Other.into())
        } else {
            Ok(0)
        }
    }
}

#[test]
fn read_failures_are_reported() {
    for (seeks, read, ok) in [
        (0, false, false),
        (1, false, false),
        (9, true, false),
        (9, false, true),
    ] {
        let result = read_tail_bytes(&mut Failing { seeks, read }, 5);
        assert_eq!(result.is_ok(), ok);
    }
}

#[test]
fn an_oversized_file_is_rotated() {
    let dir = tempfile::tempdir().unwrap();
    let series = recorder(&dir).with_max_bytes(1);
    for reason in ["a", "b", "c"] {
        series.write_sample(&status(), reason);
    }
    assert!(!series.path().exists());
    // No two archives share a name, so none is lost.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn a_failed_write_is_retried_with_a_fresh_file() {
    let dir = tempfile::tempdir().unwrap();
    let series = recorder(&dir);
    fs::create_dir(series.path()).unwrap();
    series.write_sample(&status(), "lost");
    fs::remove_dir(series.path()).unwrap();
    series.write_sample(&status(), "kept");
    assert_eq!(reasons(&series.read_tail(5)), ["kept"]);

    let file = dir.path().join("file");
    fs::write(&file, "").unwrap();
    let nowhere = file.join("nested").display().to_string();
    TimeseriesManager::new(&nowhere, 1, None, at(5.0)).write_sample(&status(), "lost");
}

fn write_aged(path: &Path, modified: f64) {
    fs::write(path, "{}\n").unwrap();
    let when = std::time::UNIX_EPOCH + Duration::from_secs_f64(modified);
    let file = fs::File::options().append(true).open(path).unwrap();
    file.set_modified(when).unwrap();
}

#[test]
fn only_old_sample_files_are_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_000_000.0;
    let path = |name: &str| dir.path().join(name);
    let old = path("swarm_timeseries_ancient.jsonl");
    write_aged(&old, now - RETENTION_S - 60.0);
    let kept = [
        path("swarm_timeseries_fresh.jsonl"),
        path("other.jsonl"),
        path("swarm_timeseries_x.txt"),
    ];
    write_aged(&kept[0], now - 10.0);
    write_aged(&kept[1], 0.0);
    write_aged(&kept[2], 0.0);
    let dangling = path("swarm_timeseries_dangling.jsonl");
    #[cfg(unix)]
    std::os::unix::fs::symlink(path("missing"), &dangling).unwrap();

    let series = TimeseriesManager::new(dir.path().to_str().unwrap(), 1, None, at(now));
    assert!(!old.exists());
    assert!(kept.iter().all(|p| p.exists()));
    assert_eq!(dangling.symlink_metadata().is_ok(), cfg!(unix));
    write_aged(series.path(), 0.0);
    series.cleanup_old(1.0);
    assert!(series.path().exists(), "the live file is never deleted");
}

struct Plugin;

impl TimeseriesPlugin for Plugin {
    fn build_row(&self, status: &SwarmStatus, reason: &str) -> Object {
        let row = json!({"reason": reason, "n": status.total_agents, "bad": f64::NAN});
        row.as_object().unwrap().clone()
    }

    fn summary(&self, timeseries: &TimeseriesManager, window_minutes: i64) -> Object {
        let rows = timeseries.recent(100).len();
        let summary = json!({"window_minutes": window_minutes, "rows": rows});
        summary.as_object().unwrap().clone()
    }
}

#[test]
fn a_plugin_shapes_rows_and_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let series = TimeseriesManager::new(path, 0, Some(Arc::new(Plugin)), at(5.0));
    assert_eq!(series.interval_s(), 1);
    series.write_sample(&status(), "startup");
    let row = Value::Object(series.read_tail(10).remove(0));
    assert_eq!(row, json!({"reason": "startup", "n": 2, "bad": null}));
    let summary = Value::Object(series.summary(30));
    assert_eq!(summary, json!({"window_minutes": 30, "rows": 1}));
}

#[tokio::test(start_paused = true)]
async fn the_loop_samples_at_startup_and_every_interval() {
    let dir = tempfile::tempdir().unwrap();
    let series = Arc::new(recorder(&dir));
    let (stop, stopped) = watch::channel(false);
    let running = {
        let series = Arc::clone(&series);
        tokio::spawn(async move { series.run(status, stopped).await })
    };
    tokio::time::sleep(Duration::from_millis(2500)).await;
    stop.send(true).unwrap();
    running.await.unwrap();
    assert_eq!(series.samples(), 3);
    assert_eq!(
        reasons(&series.read_tail(10)),
        ["startup", "interval", "interval"]
    );
}
