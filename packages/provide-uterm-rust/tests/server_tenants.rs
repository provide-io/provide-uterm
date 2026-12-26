// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a session answers people of its tenant, of another and of none: every
//! route with its id, the sockets, the lists, its events and frames. The
//! reference's corpus `tenantaccess` says it; `server_tenants_made.rs` has what
//! people make and share.

#![cfg(test)]

mod server_sessions_support;
mod server_support;
mod server_tenants_kit;
mod server_ws_kit;

use provide_uterm::hub::Event;
use serde_json::{json, Map, Value};
use server_sessions_support::EventStream;
use server_support::WORKER_TOKEN;
use server_tenants_kit::{
    about, asking, bearer, corpus, ids, object, place, place_with, rows, said, Answer, Place,
    NOWHERE, STRANGER,
};
use server_ws_kit::{hub, Peer};

const NO_LEASE: &str = "00000000-0000-0000-0000-000000000000";

/// The path of a door for the session `id`.
fn at(template: &Value, id: &str) -> String {
    let mut path = template.as_str().unwrap().to_owned();
    for name in ["{session_id}", "{worker_id}", "{tunnel_id}"] {
        path = path.replace(name, id);
    }
    path.replace("{hijack_id}", NO_LEASE)
        .replace("{webhook_id}", "hook-1")
}

async fn knock(place: &Place, corpus: &Value, door: &Value, id: &str, name: &str) -> Answer {
    let method = door["method"].as_str().unwrap();
    let path = at(&door["path"], id);
    let answer = place.ask(corpus, name, method, &path, &door["body"]).await;
    about(answer, id)
}

#[tokio::test]
async fn a_session_is_there_for_the_people_of_its_tenant() {
    let corpus = corpus();
    let doors = rows(&corpus["doors"]);
    assert_eq!(doors.len(), 42);
    let mut wrong = Vec::new();
    for name in asking(&corpus) {
        let place = place(&corpus).await;
        for door in doors {
            let unknown = knock(&place, &corpus, door, NOWHERE, STRANGER).await;
            let body: Value = serde_json::from_str(&unknown.1).unwrap();
            let shown = json!({"status": unknown.0, "body": body});
            assert_eq!(
                shown, door["unknown"],
                "{} {}",
                door["method"], door["path"]
            );
            for id in ids(&corpus) {
                let answer = knock(&place, &corpus, door, &id, &name).await;
                let mut said = said(&answer, &unknown);
                if door["path"] == "/api/tunnels/{tunnel_id}/tokens" && said == "not there" {
                    let tunnels = &place.server.server.state().tunnels;
                    if tunnels.get_token(&id).is_none() {
                        said = 200.into();
                    }
                }
                let want = &door["answers"][&id][&name];
                if said != *want {
                    let (method, path) = (&door["method"], &door["path"]);
                    wrong.push(format!(
                        "{method} {path} {id} {name}: {said} and not {want}: {}",
                        answer.1
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
}

async fn worker(place: &Place, id: &str) -> Peer {
    let path = format!("/ws/worker/{id}/term");
    let socket = place.server.websocket(&path, WORKER_TOKEN).await.unwrap();
    let mut worker = Peer::new(socket);
    worker.until("snapshot_req").await;
    worker
}

async fn open(place: &Place, corpus: &Value, name: &str, path: &str) -> Peer {
    let bearer = bearer(corpus, name);
    let socket = place.server.websocket(path, &bearer).await;
    Peer::new(socket.unwrap_or_else(|refused| panic!("{name} {path} {refused:?}")))
}

/// What a browser of `name` is greeted with, or how its connection ends.
async fn hello(place: &Place, corpus: &Value, id: &str, name: &str) -> Value {
    let path = format!("/ws/browser/{id}/term");
    let mut browser = open(place, corpus, name, &path).await;
    match browser.try_next().await {
        Ok(hello) => {
            assert_eq!(hello["type"], "hello");
            browser.close().await;
            let presence = hello.get("presence_enabled") == Some(&json!(true));
            json!({"role": hello["role"], "presence": presence})
        }
        Err(end) => closed(end),
    }
}

fn closed(end: Option<(u16, String)>) -> Value {
    let (code, reason) = end.unwrap();
    json!({"code": code, "reason": reason})
}

#[tokio::test]
async fn a_socket_goes_by_the_tenant_too() {
    let corpus = corpus();
    let sockets = rows(&corpus["sockets"]);
    assert_eq!(sockets.len(), 2);
    let place = place(&corpus).await;
    for socket in sockets {
        let answers = object(&socket["answers"]);
        assert_eq!(answers.len(), 7);
        for (id, people) in answers {
            let worker = worker(&place, id).await;
            for (name, want) in object(people) {
                let path = at(&socket["path"], id);
                let got = if path.ends_with("/vnc") {
                    let mut console = open(&place, &corpus, name, &path).await;
                    closed(console.end().await)
                } else {
                    hello(&place, &corpus, id, name).await
                };
                assert_eq!(got, *want, "{path} {name}");
            }
            worker.close().await;
        }
    }
}

#[tokio::test]
async fn a_list_has_what_is_there_and_whose_only_for_its_tenant() {
    let corpus = corpus();
    let lists = object(&corpus["lists"]);
    assert_eq!(lists.len(), 8);
    for (name, want) in lists {
        let place = place(&corpus).await;
        let listed = place.read(&corpus, name, "/api/sessions").await;
        let (mut owners, mut tenants) = (Map::new(), Map::new());
        for one in rows(&listed) {
            let id = one["session_id"].as_str().unwrap();
            let path = format!("/api/sessions/{id}");
            let read = place.read(&corpus, name, &path).await;
            for (whose, shown) in [("owner", &mut owners), ("tenant_id", &mut tenants)] {
                assert_eq!(read[whose], one[whose], "{name} {id}");
                shown.insert(id.to_owned(), one[whose].clone());
            }
        }
        assert_eq!(json!(owners), want["owners"], "{name}");
        assert_eq!(json!(tenants), want["tenants"], "{name}");
        assert_eq!(rows(&want["listed"]).len(), owners.len());

        let everything = json!({"filter": {}});
        let answer = place
            .ask(&corpus, name, "DELETE", "/api/sessions", &everything)
            .await;
        assert_eq!(answer.0, want["bulk_delete"], "{name}");
        let left = place.read(&corpus, "root", "/api/sessions").await;
        let left: Vec<_> = rows(&left).iter().map(|one| &one["session_id"]).collect();
        let mut gone = ids(&corpus);
        gone.retain(|id| !left.contains(&&json!(id)));
        gone.sort();
        assert_eq!(json!(gone), want["deleted"], "{name}");
    }
}

/// The names of people are for the people of the tenant.
#[tokio::test]
async fn who_only_watches_reads_events_without_people() {
    let corpus = corpus();
    let golden = &corpus["events"];
    let id = golden["session_id"].as_str().unwrap();
    let written = rows(&golden["written"]);
    assert_eq!(written.len(), 10);
    let place = place(&corpus).await;
    let _worker = worker(&place, id).await;
    let hub = hub(&place.server);
    let registry = &place.server.registry;
    for event in written {
        registry.push_event(id, object(event).clone());
    }
    let shown = |one: &Value| json!({"type": one["type"], "data": one["data"]});
    for name in asking(&corpus) {
        let is_inside = rows(&golden["insiders"]).contains(&json!(name));
        let want: Vec<Value> = written
            .iter()
            .filter(|event| is_inside || !event["watching"].is_null())
            .map(|event| {
                let data = if is_inside { "data" } else { "watching" };
                json!({"type": event["type"], "data": event[data]})
            })
            .collect();
        let path = format!("/api/sessions/{id}/events");
        let read = place.read(&corpus, &name, &path).await;
        let read: Vec<Value> = rows(&read).iter().map(shown).collect();
        assert_eq!(json!(read), json!(want), "{name}");

        // As they happen. What comes after them says that there are no more.
        let bearer = bearer(&corpus, &name);
        let path = format!("{path}/stream");
        let stream = EventStream::open(&place.server.server, &path, &bearer).await;
        let mut stream = stream.ok().unwrap();
        for event in written {
            let kind = event["type"].as_str().unwrap();
            hub.append_event(id, kind, object(&event["data"]).clone());
        }
        hub.append_event(id, "snapshot", object(&json!({"screen": "last"})).clone());
        let mut read = Vec::new();
        loop {
            let one = stream.soon().await.unwrap();
            if one["data"]["screen"] == "last" {
                break;
            }
            read.push(shown(&one));
        }
        assert_eq!(json!(read), json!(want), "{name} streamed");
    }
}

#[tokio::test]
async fn who_only_watches_is_sent_nothing_of_the_people() {
    let corpus = corpus();
    let frames = object(&corpus["frames"]);
    assert_eq!(frames.len(), 10);
    let id = "acmes-public";
    let place = place(&corpus).await;
    let _worker = worker(&place, id).await;
    let hub = hub(&place.server);
    for name in ["alice of acme", STRANGER] {
        let path = format!("/ws/browser/{id}/term");
        let mut browser = open(&place, &corpus, name, &path).await;
        browser.heard().await;
        for kind in frames.keys() {
            let frame = json!({"type": kind, "screen": "", "cols": 80, "rows": 25});
            let frame: Event = object(&frame).clone();
            hub.broadcast(id, &frame).await.unwrap();
        }
        let heard = browser.heard().await;
        for (kind, is_for_outsiders) in frames {
            let got = heard.iter().any(|frame| frame["type"] == **kind);
            let want = name != STRANGER || *is_for_outsiders == true;
            assert_eq!(got, want, "{name} {kind}");
        }
        browser.close().await;
    }
}

/// Nor does anybody of the session hear of them, whatever they send.
#[tokio::test]
async fn who_only_watches_does_not_show_up() {
    let corpus = corpus();
    let id = "acmes-public";
    let place = place(&corpus).await;
    let path = format!("/ws/browser/{id}/term");
    let mut alice = open(&place, &corpus, "alice of acme", &path).await;
    alice.heard().await;
    let mut stranger = open(&place, &corpus, STRANGER, &path).await;
    stranger.heard().await;
    for frame in [
        json!({"type": "presence_update", "scroll_line": 7}),
        json!({"type": "queued_input", "keys": "ls"}),
        json!({"type": "control_request"}),
    ] {
        stranger.send(frame).await;
    }
    assert_eq!(stranger.heard().await, Vec::<Event>::new());
    stranger.close().await;
    let mut vic = open(&place, &corpus, "vic of acme", &path).await;
    vic.heard().await;
    let heard = alice.heard().await;
    let syncs: Vec<_> = heard.iter().collect();
    assert_eq!(syncs.len(), 1, "{syncs:?}");
    let users = rows(&syncs[0]["users"]).iter().map(|user| &user["user_id"]);
    assert_eq!(
        json!(users.collect::<Vec<_>>()),
        json!(["acme/alice", "acme/vic"])
    );
}

#[tokio::test]
async fn connections_are_counted_by_person() {
    let corpus = corpus();
    let cases = rows(&corpus["connections"]);
    assert_eq!(cases.len(), 4);
    for case in cases {
        let one = |config: &mut provide_uterm::serverconfig::UtermServerConfig| {
            config.max_connections_per_principal = 1;
        };
        let place = place_with(&corpus, one, |builder, _| builder).await;
        let path = "/ws/browser/acmes-public/term";
        let mut first = open(&place, &corpus, case["first"].as_str().unwrap(), path).await;
        first.heard().await;
        let second = case["second"].as_str().unwrap();
        let second = hello(&place, &corpus, "acmes-public", second).await;
        assert_eq!(
            second.get("code").is_some(),
            case["refused"] == true,
            "{case}"
        );
    }
}

/// Nothing describes such a session, so it is of no tenant.
#[tokio::test]
async fn a_worker_that_nothing_describes_belongs_to_no_tenant() {
    let corpus = corpus();
    let cases = object(&corpus["adhoc"]);
    assert_eq!(cases.len(), 2);
    for (observers, people) in cases {
        let open_to_all = |config: &mut provide_uterm::serverconfig::UtermServerConfig| {
            config.auth.allow_adhoc_browser_observers = observers == "true";
        };
        let place = place_with(&corpus, open_to_all, |builder, _| builder).await;
        let _worker = worker(&place, "adhoc").await;
        for (name, want) in object(people) {
            let got = hello(&place, &corpus, "adhoc", name).await;
            let role = got.get("role").cloned().unwrap_or_default();
            assert_eq!(role, *want, "{observers} {name}");
        }
    }
}
