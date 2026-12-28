// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a client of the SSH gateway may send before it has a shell, replayed
//! from the reference (corpus `gatewaylogin`, section `environments`).

#![cfg(test)]

mod gateway_login_kit;
mod server_support;
mod server_ws_kit;

use gateway_login_kit::{new_key, Live, Visitor};
use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use serde_json::{json, Value};
use server_support::{golden, within};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;

async fn visitor(live: &Live) -> Visitor {
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    live.login(&key, "alices").await
}

/// Whether the server goes on after it was sent a variable.
async fn takes(channel: &mut Channel<Msg>, name: &str, value: &str) -> bool {
    channel.set_env(true, name, value).await.is_ok() && answer(channel).await.is_some()
}

async fn answer(channel: &mut Channel<Msg>) -> Option<bool> {
    loop {
        match within(channel.wait()).await? {
            ChannelMsg::Success => return Some(true),
            ChannelMsg::Failure => return Some(false),
            _ => {}
        }
    }
}

#[tokio::test]
async fn late_variables_leave_room_for_the_next_shell() {
    let corpus = golden("gatewaylogin");
    let rows = corpus["environment_timing"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    for row in rows {
        let live = Live::start().await;
        let visitor = visitor(&live).await;
        let mut first = within(visitor.handle.channel_open_session()).await.unwrap();
        for _ in 0..row["first"].as_u64().unwrap() {
            assert!(takes(&mut first, "LANG", "C").await);
        }
        first.request_shell(true).await.unwrap();
        assert_eq!(answer(&mut first).await, Some(true));
        first
            .set_env(
                true,
                row["late_name"].as_str().unwrap(),
                row["late_value"].as_str().unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            answer(&mut first).await,
            Some(row["accepted"].as_bool().unwrap())
        );
        let mut next = within(visitor.handle.channel_open_session()).await.unwrap();
        for _ in 0..row["next"].as_u64().unwrap() {
            assert!(takes(&mut next, "COLORTERM", "truecolor").await);
        }
        next.request_shell(true).await.unwrap();
        assert_eq!(answer(&mut next).await, Some(true));
    }
}

#[tokio::test]
async fn a_connection_sends_so_much_of_its_environment_and_no_more() {
    let corpus = golden("gatewaylogin");
    let rows = corpus["environments"].as_array().unwrap();
    assert_eq!(rows.len(), 12);
    for row in rows {
        let live = Live::start().await;
        let visitor = visitor(&live).await;
        let session = visitor.handle.channel_open_session();
        let mut channel = within(session).await.unwrap();
        let mut taken = 0;
        for variable in row["variables"].as_array().unwrap() {
            let length = usize::try_from(variable["value_bytes"].as_u64().unwrap()).unwrap();
            let name = variable["name"].as_str().unwrap();
            if !takes(&mut channel, name, &"x".repeat(length)).await {
                break;
            }
            taken += 1;
        }
        assert_eq!(json!(taken), row["taken"], "{}", row["name"]);
        let more = within(visitor.handle.channel_open_session()).await;
        assert_eq!(json!(more.is_err()), row["ends"], "{}", row["name"]);
    }
}

#[tokio::test]
async fn all_shells_of_a_connection_share_what_it_may_send() {
    let live = Live::start().await;
    let visitor = visitor(&live).await;
    let mut taken = 0;
    for _ in 0..3 {
        let session = visitor.handle.channel_open_session();
        let mut channel = within(session).await.unwrap();
        for _ in 0..15 {
            if !takes(&mut channel, "A", "x").await {
                assert_eq!(taken, 32);
                return;
            }
            taken += 1;
        }
    }
    panic!("{taken} were taken");
}

/// What the server offers, list by list (RFC 4253, 7.1).
async fn offers(port: u16) -> Vec<String> {
    let mut stream = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    stream.get_mut().write_all(b"SSH-2.0-x\r\n").await.unwrap();
    let mut line = String::new();
    within(stream.read_line(&mut line)).await.unwrap();
    let length = within(stream.read_u32()).await.unwrap();
    let mut packet = vec![0; usize::try_from(length).unwrap()];
    within(stream.read_exact(&mut packet)).await.unwrap();
    // The length of the padding, the kind of message, and 16 random bytes.
    assert_eq!(packet[1], 20);
    let mut rest = &packet[18..];
    let mut lists = Vec::new();
    while lists.len() < 10 {
        let (length, after) = rest.split_first_chunk().unwrap();
        let (list, after) = after.split_at(usize::try_from(u32::from_be_bytes(*length)).unwrap());
        lists.push(String::from_utf8(list.to_vec()).unwrap());
        rest = after;
    }
    lists
}

#[tokio::test]
async fn nothing_is_compressed() {
    let live = Live::start().await;
    let lists = offers(live.port).await;
    let compression: Value = json!(lists[6..8]);
    assert_eq!(compression, json!(["none", "none"]), "{lists:?}");
}
