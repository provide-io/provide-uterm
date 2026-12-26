// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython`'s verdicts on addresses and names, and properties of ours.

use std::io;
use std::net::{IpAddr, Ipv4Addr};

use proptest::prelude::*;
use serde_json::{json, Value};

use super::super::peer::{
    check_peer, check_target_with, embedded_v4, literal, within_v4, within_v6, EgressBlocked,
};
use super::golden::corpus;
use crate::mcp::is_internal_host;

/// The generator's name server; `None` fails to answer.
fn resolve(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "example.org" | "policy.example.org" => &["93.184.216.34"],
        "metadata.example" => &["169.254.169.254"],
        "mixed.example" => &["93.184.216.34", "169.254.169.254"],
        "internal.example" => &["10.0.0.1"],
        "wrapped.example" => &["64:ff9b::169.254.169.254"],
        "empty.example" => &[],
        "broken.example" => return None,
        other => panic!("{other} was looked up"),
    })
}

fn message(result: Result<(), EgressBlocked>) -> Value {
    result.map_or_else(|blocked| blocked.to_string().into(), |()| Value::Null)
}

#[test]
fn peers_are_judged_as_the_reference_judges_them() {
    let corpus = corpus("egress_golden.json");
    let literals = corpus["literals"].as_array().expect("literals");
    assert_eq!(literals.len(), 37);
    for case in literals {
        let address = case["input"].as_str().expect("text");
        for (posture, block_internal) in [("permissive", false), ("strict", true)] {
            let got = message(check_peer(address, block_internal));
            assert_eq!(got, case[posture], "{address:?} {posture}");
        }
    }
    let error = check_peer("not an address", false).expect_err("malformed");
    assert!(matches!(error, EgressBlocked::Malformed(_)));
}

#[tokio::test]
async fn targets_are_judged_as_the_reference_judges_them() {
    let corpus = corpus("egress_golden.json");
    let targets = corpus["targets"].as_array().expect("targets");
    assert_eq!(targets.len(), 11);
    for case in targets {
        let host = case["host"].as_str().expect("text");
        for (posture, block_internal) in [("permissive", false), ("strict", true)] {
            let resolving = |name: String| async move {
                let found = resolve(&name).ok_or(io::ErrorKind::NotFound)?;
                Ok(found.iter().map(|ip| ip.parse().expect("ip")).collect())
            };
            let got = check_target_with(host, block_internal, resolving).await;
            assert_eq!(message(got), case[posture], "{host} {posture}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_name_server_that_never_answers_is_not_waited_for() {
    let never = |_| std::future::pending::<io::Result<Vec<IpAddr>>>();
    let error = check_target_with("slow.example", false, never).await;
    assert_eq!(error, Err(EgressBlocked::Unresolved("slow.example".into())));
}

proptest! {
    /// However an address is wrapped, it is judged as itself.
    #[test]
    fn a_wrapped_address_fares_as_the_bare_one(bits in any::<u32>()) {
        let ip = Ipv4Addr::from_bits(bits);
        let [a, b, c, d] = ip.octets();
        let mut wrapped = vec![
            format!("::ffff:{ip}"),
            format!("64:ff9b::{ip}"),
            format!("2002:{a:02x}{b:02x}:{c:02x}{d:02x}::1"),
        ];
        if bits > 1 {
            wrapped.push(format!("::{ip}"));
        }
        for block_internal in [false, true] {
            let bare = check_peer(&ip.to_string(), block_internal).is_err();
            for form in &wrapped {
                prop_assert_eq!(check_peer(form, block_internal).is_err(), bare, "{}", form);
            }
        }
    }

    /// The standard library's idea of internal is contained in ours, and the
    /// strict posture refuses whatever the other does.
    #[test]
    fn nothing_internal_passes_the_strict_posture(bits in any::<u128>(), v4 in any::<bool>()) {
        let ip = if v4 {
            IpAddr::V4(Ipv4Addr::from_bits(u32::try_from(bits >> 96).expect("32 bits")))
        } else {
            IpAddr::V6(bits.into())
        };
        let internal = match ip {
            IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local()
                || ip.is_multicast() || ip.is_unspecified() || ip.is_broadcast(),
            IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback()
                || ip.is_unicast_link_local() || ip.is_multicast(),
        };
        let strict = check_peer(&ip.to_string(), true);
        if internal || check_peer(&ip.to_string(), false).is_err() {
            prop_assert!(strict.is_err());
        }
    }
}

/// Python's `ipaddress`, whose reading of an address decides who is this
/// machine and what is internal.
#[test]
fn an_address_is_what_the_reference_takes_it_for() {
    let corpus = corpus("ipaddress_golden.json");
    let rows = corpus["addresses"].as_array().unwrap();
    assert_eq!(rows.len(), 82);
    for row in rows {
        let input = row["input"].as_str().unwrap();
        let read = literal(input);
        assert_eq!(read.is_some(), row["valid"], "{input:?}");
        let Some(ip) = read else {
            continue;
        };
        let zone = input.split_once('%').map(|(_, zone)| format!("%{zone}"));
        let normalized = format!("{ip}{}", zone.unwrap_or_default());
        assert_eq!(normalized, row["normalized"], "{input}");
        let (packed, mapped, sixtofour) = match ip {
            IpAddr::V4(ip) => (ip.octets().to_vec(), None, None),
            IpAddr::V6(ip) => (
                ip.octets().to_vec(),
                ip.to_ipv4_mapped(),
                embedded_v4(ip).filter(|_| ip.segments()[0] == 0x2002),
            ),
        };
        let text = |ip: Option<Ipv4Addr>| ip.map(|ip| ip.to_string());
        let got = json!([packed, text(mapped), text(sixtofour)]);
        let want = json!([row["packed"], row["ipv4_mapped"], row["sixtofour"]]);
        assert_eq!(got, want, "{input}");
        let there = ip.to_canonical();
        let link_local = match there {
            IpAddr::V4(ip) => ip.is_link_local(),
            IpAddr::V6(ip) => ip.is_unicast_link_local(),
        };
        let got = json!({
            "version": if ip.is_ipv4() { 4 } else { 6 },
            "loopback": there.is_loopback(),
            "link_local": link_local,
            "multicast": there.is_multicast(),
            "unspecified": there.is_unspecified(),
        });
        for (property, got) in got.as_object().unwrap() {
            assert_eq!(*got, row[property], "{input} {property}");
        }
        let internal = ["loopback", "link_local", "private", "reserved"];
        let internal = internal.iter().any(|property| row[*property] == true);
        assert_eq!(is_internal_host(input, false), internal, "{input}");
    }

    let rows = corpus["networks"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for row in rows {
        let (network, prefix) = row["network"].as_str().unwrap().split_once('/').unwrap();
        let (network, prefix) = (literal(network).unwrap(), prefix.parse().unwrap());
        for member in row["members"].as_array().unwrap() {
            let within = match (literal(member["address"].as_str().unwrap()), network) {
                (Some(IpAddr::V4(ip)), IpAddr::V4(network)) => within_v4(ip, (network, prefix)),
                (Some(IpAddr::V6(ip)), IpAddr::V6(network)) => within_v6(ip, (network, prefix)),
                _ => false,
            };
            assert_eq!(within, member["contains"], "{} {member}", row["name"]);
        }
    }
}
