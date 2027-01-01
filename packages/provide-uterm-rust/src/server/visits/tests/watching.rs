// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! When a visit is judged, by a judge who says what it is told to.

use super::*;

type Verdict = Result<Option<End>, NoAnswer>;

/// Says what it is told to, and counts how often it was asked.
#[derive(Clone)]
struct Told(Arc<Orders>);

struct Orders {
    verdict: Mutex<Verdict>,
    asked: AtomicUsize,
    good_for_s: Mutex<f64>,
    lost: Mutex<bool>,
    /// How long it thinks.
    takes: Mutex<Duration>,
}

impl Told {
    fn new() -> Self {
        Self(Arc::new(Orders {
            verdict: Mutex::new(Ok(None)),
            asked: AtomicUsize::new(0),
            good_for_s: Mutex::new(f64::INFINITY),
            lost: Mutex::new(false),
            takes: Mutex::new(Duration::ZERO),
        }))
    }

    fn say(&self, verdict: Verdict) {
        *lock(&self.0.verdict) = verdict;
    }

    fn asked(&self) -> usize {
        self.0.asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Judge for Told {
    fn let_in(&self, visit: &Visit) -> bool {
        visit.who().principal.is_some()
    }

    fn lost(&self, _: &Visit) -> bool {
        *lock(&self.0.lost)
    }

    fn cut_off(&self, visit: &Visit) -> bool {
        visit.who().link_token.is_some()
    }

    fn good_for_s(&self, _: &Visit, _: f64) -> f64 {
        *lock(&self.0.good_for_s)
    }

    async fn judge(&self, _: &Visit) -> Verdict {
        self.0.asked.fetch_add(1, Ordering::SeqCst);
        let takes = *lock(&self.0.takes);
        tokio::time::sleep(takes).await;
        lock(&self.0.verdict).clone()
    }
}

/// A clock that tokio's paused one drives.
struct Paused(tokio::time::Instant);

#[async_trait]
impl crate::hub::Clock for Paused {
    fn monotonic(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }

    fn wall(&self) -> f64 {
        NOW + self.monotonic()
    }

    async fn sleep(&self, seconds: f64) {
        tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
    }
}

fn visits(judge: &Told) -> Arc<Visits> {
    let clock = Arc::new(Paused(tokio::time::Instant::now()));
    Visits::with(Box::new(judge.clone()), clock)
}

fn someone(who: &mut Who) {
    who.principal = Some(Arc::new(Principal::new("alice", [])));
}

async fn pass(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

fn over() -> End {
    End::new(Cause::Changed)
}

#[tokio::test(start_paused = true)]
async fn whatever_is_open_is_judged_every_minute() {
    let judge = Told::new();
    let visits = visits(&judge);
    let open = visits.open("s1", Door::Reader);
    // Nobody was let in yet.
    open.settle().await;
    pass(200).await;
    assert_eq!(judge.asked(), 0);
    open.note(someone);
    open.settle().await;
    pass(59).await;
    assert_eq!(judge.asked(), 0);
    pass(2).await;
    assert_eq!(judge.asked(), 1);
    pass(120).await;
    assert_eq!(judge.asked(), 3);
    // Settling it again starts nothing anew.
    open.settle().await;
    judge.say(Ok(Some(over())));
    pass(61).await;
    assert_eq!(open.ended().await.cause, Cause::Changed);
    pass(300).await;
    assert_eq!(judge.asked(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_change_is_judged_at_once_and_of_its_session_alone() {
    let judge = Told::new();
    let visits = visits(&judge);
    let here = visits.open("s1", Door::Reader);
    let there = visits.open("s2", Door::Reader);
    for open in [&here, &there] {
        open.note(someone);
        open.settle().await;
    }
    judge.say(Ok(Some(over())));
    visits.session_changed("s1");
    pass(1).await;
    assert_eq!(here.end().map(|end| end.cause), Some(Cause::Changed));
    assert_eq!((there.end(), judge.asked()), (None, 1));
    // An end stays what it was.
    visits.session_created("s1");
    visits.session_created("s2");
    pass(1).await;
    assert_eq!(judge.asked(), 1);
    assert!(there.end().is_some());
    // Something that opened neither is no reason to ask.
    let third = visits.open("s3", Door::Reader);
    third.note(someone);
    third.settle().await;
    visits.right_withdrawn();
    pass(1).await;
    assert_eq!(judge.asked(), 1);
    *lock(&judge.0.lost) = true;
    visits.right_withdrawn();
    pass(1).await;
    assert_eq!(third.end().map(|end| end.cause), Some(Cause::Changed));
}

#[tokio::test(start_paused = true)]
async fn what_changes_while_somebody_comes_is_judged_before_anything_goes_out() {
    let judge = Told::new();
    let visits = visits(&judge);
    for how in ["changed", "lost", "cut off"] {
        judge.say(Ok(Some(over())));
        let open = visits.open("s1", Door::Reader);
        *lock(&judge.0.lost) = how == "lost";
        if how == "changed" {
            visits.session_changed("s1");
        }
        open.note(someone);
        if how == "cut off" {
            open.note(|who| who.link_token = Some("t".to_owned()));
        }
        open.settle().await;
        assert!(open.end().is_some(), "{how}");
    }
    assert_eq!(judge.asked(), 3);
}

#[tokio::test(start_paused = true)]
async fn it_is_judged_when_something_that_opened_it_expires() {
    let judge = Told::new();
    let visits = visits(&judge);
    *lock(&judge.0.good_for_s) = 7.0;
    let open = visits.open("s1", Door::Lease);
    open.note(someone);
    open.settle().await;
    pass(6).await;
    assert_eq!(judge.asked(), 0);
    judge.say(Ok(Some(End::new(Cause::SignedOut))));
    pass(2).await;
    assert_eq!(open.end().map(|end| end.cause), Some(Cause::SignedOut));
}

#[tokio::test(start_paused = true)]
async fn nobody_who_answers_for_five_minutes_ends_it() {
    let judge = Told::new();
    let visits = visits(&judge);
    let open = visits.open("s1", Door::Terminal);
    open.note(someone);
    open.settle().await;
    judge.say(Err(NoAnswer));
    visits.session_changed("s1");
    pass(299).await;
    assert_eq!(open.end(), None);
    // After 0, 1, 3, 7, 15, 31, 63, 123, 183 and 243 seconds.
    assert_eq!(judge.asked(), 10);
    // One answer, and the patience is as long as ever.
    judge.say(Ok(None));
    pass(2).await;
    judge.say(Err(NoAnswer));
    pass(350).await;
    assert_eq!(open.end(), None);
    pass(20).await;
    assert_eq!(open.end().map(|end| end.cause), Some(Cause::Unanswered));
}

#[tokio::test(start_paused = true)]
async fn a_judgement_that_was_not_waited_for_is_made_up_for() {
    let judge = Told::new();
    *lock(&judge.0.takes) = Duration::from_secs(10);
    let visits = visits(&judge);
    let open = visits.open("s1", Door::Terminal);
    open.note(someone);
    visits.session_changed("s1");
    let hasty = tokio::time::timeout(Duration::from_secs(1), open.settle());
    assert!(hasty.await.is_err());
    judge.say(Ok(Some(over())));
    open.settle().await;
    assert_eq!(open.end().map(|end| end.cause), Some(Cause::Changed));
    assert_eq!(judge.asked(), 2);
}

#[tokio::test(start_paused = true)]
async fn what_is_over_is_forgotten() {
    let judge = Told::new();
    let visits = visits(&judge);
    let (open, agent) = (
        visits.open("s1", Door::Terminal),
        visits.open("s1", Door::Agent),
    );
    open.note(someone);
    open.settle().await;
    assert!(!visits.has_agent("s1"));
    agent.note(|who| who.agent_token = Some("run".to_owned()));
    assert!(visits.has_agent("s1") && !visits.has_agent("s2"));
    drop(agent);
    assert!(!visits.has_agent("s1"));
    drop(open);
    visits.session_changed("s1");
    pass(100).await;
    assert_eq!(judge.asked(), 0);
    assert!(lock(&visits.table).open.is_empty());
    let listener = visits.listener();
    drop(visits);
    // Whoever tells of a session after that tells nobody.
    listener.created("s1");
    listener.changed("s1");
}

#[tokio::test(start_paused = true)]
async fn viewers_are_counted_who_were_there_until_now() {
    let judge = Told::new();
    let visits = visits(&judge);
    let open: Vec<_> = (0..3).map(|_| visits.open("s1", Door::Terminal)).collect();
    for viewer in &open[..2] {
        viewer.note(|who| who.link_token = Some("t".to_owned()));
    }
    assert_eq!(visits.viewers_revoked("elsewhere"), 0);
    assert_eq!(visits.viewers_revoked("s1"), 2);
    assert_eq!(visits.viewers_revoked("s1"), 0);
    let causes = open.iter().map(|open| open.end().map(|end| end.cause));
    let causes: Vec<_> = causes.collect();
    assert_eq!(causes, [Some(Cause::Link), Some(Cause::Link), None]);
}
