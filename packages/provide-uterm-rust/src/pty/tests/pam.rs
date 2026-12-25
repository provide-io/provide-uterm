// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::*;

/// A backend with scripted answers that counts the sessions it closed.
#[derive(Clone, Default)]
pub(super) struct FakePam {
    pub(super) deny: bool,
    pub(super) acct_error: Option<String>,
    pub(super) open_error: Option<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) opened: Arc<AtomicUsize>,
    pub(super) closed: Arc<AtomicUsize>,
}

impl PamBackend for FakePam {
    fn authenticate(&self, _: &str, _: &str, _: &str) -> Result<Box<dyn PamHandle>, PamError> {
        if self.deny {
            return Err(PamError::Authentication("denied".into()));
        }
        Ok(Box::new(self.clone()))
    }
}

impl PamHandle for FakePam {
    fn acct_mgmt(&mut self) -> Result<(), String> {
        self.acct_error.clone().map_or(Ok(()), Err)
    }

    fn open_session(&mut self) -> Result<BTreeMap<String, String>, String> {
        self.open_error.clone().map_or(Ok(()), Err)?;
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(self.env.clone())
    }

    fn close_session(&mut self) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

fn session(pam: &FakePam) -> PamSession {
    PamSession::new(DEFAULT_PAM_SERVICE, Arc::new(pam.clone())).unwrap()
}

#[test]
fn the_default_backend_refuses_everyone() {
    let mut pam = PamSession::new(DEFAULT_PAM_SERVICE, Arc::new(StubPamBackend)).unwrap();
    assert_err(pam.authenticate("alice", "pw"), "libpam not available");
}

#[test]
fn names_and_passwords_are_validated() {
    let bad_service = PamSession::new("bad service", Arc::new(StubPamBackend));
    assert_err(bad_service, "invalid character");
    let mut pam = session(&FakePam::default());
    assert_err(
        pam.authenticate("alice", "pw\0"),
        "password contains null byte",
    );
    assert_err(pam.authenticate("bad user", "pw"), "invalid character");
}

#[test]
fn a_login_runs_through() {
    let fake = FakePam {
        env: [("LANG".into(), "C".into())].into(),
        ..FakePam::default()
    };
    let mut pam = session(&fake);
    pam.authenticate("alice", "pw").unwrap();
    pam.acct_mgmt().unwrap();
    pam.open_session().unwrap();
    assert_eq!(pam.env()["LANG"], "C");
    pam.close_session();
    pam.close_session();
    drop(pam);
    assert_eq!(fake.closed.load(Ordering::SeqCst), 1);
}

#[test]
fn dropping_a_session_closes_it() {
    let fake = FakePam::default();
    let mut pam = session(&fake);
    pam.authenticate("alice", "pw").unwrap();
    pam.open_session().unwrap();
    drop(pam);
    assert_eq!(fake.closed.load(Ordering::SeqCst), 1);
    // One never opened has nothing to close.
    let mut pam = session(&fake);
    pam.authenticate("alice", "pw").unwrap();
    drop(pam);
    assert_eq!(fake.closed.load(Ordering::SeqCst), 1);
}

#[test]
fn steps_need_authentication_first() {
    let mut pam = session(&FakePam::default());
    assert_err(pam.acct_mgmt(), "authenticate() must be called first");
    assert_err(pam.open_session(), "authenticate() must be called first");
    pam.close_session();
}

#[test]
fn each_step_can_refuse() {
    let mut pam = session(&FakePam {
        deny: true,
        ..FakePam::default()
    });
    assert_err(pam.authenticate("alice", "pw"), "denied");

    let mut pam = session(&FakePam {
        acct_error: Some("expired".into()),
        open_error: Some("no session".into()),
        ..FakePam::default()
    });
    pam.authenticate("alice", "pw").unwrap();
    assert_err(pam.acct_mgmt(), "pam_acct_mgmt failed: expired");
    assert_err(pam.open_session(), "pam_open_session failed: no session");
}

#[test]
fn an_environment_no_child_could_have_is_refused_and_the_session_closed() {
    let fake = FakePam {
        env: [("A=B".into(), "C".into())].into(),
        ..FakePam::default()
    };
    let mut pam = session(&fake);
    pam.authenticate("alice", "pw").unwrap();
    assert_err(pam.open_session(), "must not contain '='");
    assert!(pam.env().is_empty());
    drop(pam);
    assert_eq!(fake.closed.load(Ordering::SeqCst), 1);
}
