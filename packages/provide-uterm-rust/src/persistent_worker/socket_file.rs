// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A hard link pins the worker socket's inode until normal exit or recovery.
use rustix::process::{geteuid, test_kill_process, Pid};
use std::fs::{self, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::net::UnixStream;

fn owner_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(
        ".uterm-v1-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    name.into()
}

fn owner_pid(name: &str) -> Option<Pid> {
    let (pid, nonce) = name.split_once('-')?;
    if nonce.len() != 32
        || !nonce
            .bytes()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
        || pid.starts_with('0')
        || !pid.bytes().all(|ch| ch.is_ascii_digit())
    {
        return None;
    }
    Pid::from_raw(pid.parse().ok()?)
}

fn same(path: &Path, original: &Metadata) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.ino() == original.ino() && m.dev() == original.dev())
}

fn remove_same(path: &Path, original: &Metadata) {
    if same(path, original) {
        let _ = fs::remove_file(path);
    }
}

pub(super) struct SocketFile {
    path: PathBuf,
    owner: PathBuf,
    original: Metadata,
}

impl SocketFile {
    pub(super) fn track(path: &Path) -> io::Result<Self> {
        let original = path.symlink_metadata()?;
        if !original.file_type().is_socket() || original.uid() != geteuid().as_raw() {
            return Err(super::invalid("cannot verify worker socket"));
        }
        let file = Self {
            path: path.into(),
            owner: owner_path(path),
            original,
        };
        fs::set_permissions(path, Permissions::from_mode(0o600))?;
        fs::hard_link(path, &file.owner)?;
        Ok(file)
    }

    pub(super) async fn recover(path: &Path) -> io::Result<()> {
        let original = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if !original.file_type().is_socket()
            || original.uid() != geteuid().as_raw()
            || original.mode() & 0o7777 != 0o600
        {
            return Ok(());
        }
        let Some((dir, base)) = path.parent().zip(path.file_name().and_then(|n| n.to_str())) else {
            return Ok(());
        };
        let prefix = format!("{base}.uterm-v1-");
        for item in fs::read_dir(dir)? {
            let item = item?;
            let Some(pid) = item
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(&prefix))
                .and_then(owner_pid)
            else {
                continue;
            };
            let marker = item.path();
            if !same(&marker, &original) || test_kill_process(pid) != Err(rustix::io::Errno::SRCH) {
                continue;
            }
            let probe =
                tokio::time::timeout(Duration::from_millis(150), UnixStream::connect(path)).await;
            if !matches!(probe,Ok(Err(e)) if e.kind()==io::ErrorKind::ConnectionRefused) {
                return Ok(());
            }
            // Rename this exact generation. A second contender cannot claim it.
            let claim = owner_path(path);
            fs::rename(marker, &claim)?;
            if same(&claim, &original) {
                let mut alias = path.as_os_str().to_owned();
                alias.push(".u");
                remove_same(Path::new(&alias), &original);
                remove_same(path, &original);
                remove_same(&claim, &original);
            }
            break;
        }
        Ok(())
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        remove_same(&self.path, &self.original);
        remove_same(&self.owner, &self.original);
    }
}
