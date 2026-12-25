// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` goldens shared with the Go port.

#[cfg(test)]
mod cases {
    use std::collections::HashSet;

    use provide_uterm::deckmux::*;
    use provide_uterm::pycompat::loads;
    use serde_json::{json, Map, Value};

    const GOLDEN: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-go/deckmux/testdata/python_golden.json"
    );

    const TYPESCRIPT: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/deckmux_identity_golden.json"
    );

    fn read(path: &str) -> Value {
        let raw = std::fs::read_to_string(path).expect("golden readable");
        serde_json::from_str(&raw).expect("golden json")
    }

    fn golden(name: &str) -> Value {
        let doc = read(GOLDEN);
        doc.get(name)
            .unwrap_or_else(|| panic!("golden case {name} missing"))
            .clone()
    }

    fn cases(name: &str) -> Vec<Value> {
        golden(name).as_array().cloned().expect("array")
    }

    fn text<'a>(value: &'a Value, key: &str) -> &'a str {
        value[key].as_str().unwrap_or_else(|| panic!("{key}"))
    }

    fn obj(value: Value) -> Map<String, Value> {
        let Value::Object(map) = value else {
            panic!("object");
        };
        map
    }

    fn check(name: &str, got: Map<String, Value>) {
        assert_eq!(Value::Object(got), golden(name), "{name}");
    }

    #[test]
    fn protocol_builders() {
        let none = Map::new();
        check(
            "presence_update_min",
            make_presence_update("u1", "Alice", "#fff", "admin", &none),
        );
        let fields = obj(json!({
            "scroll_line": 42, "scroll_range": [0, 100], "selection": {"start": 0},
            "pin": {"line": 5}, "typing": true, "queued_keys": "ls", "is_owner": true,
        }));
        check(
            "presence_update_full",
            make_presence_update("u1", "Alice", "#fff", "admin", &fields),
        );
        check(
            "presence_sync",
            make_presence_sync(
                vec![obj(json!({"user_id": "u1", "name": "Alice"}))],
                obj(json!({"idle_timeout": 30})),
            ),
        );
        check("presence_leave", make_presence_leave("u1"));
        check(
            "control_transfer_min",
            make_control_transfer("u1", "u2", TransferReason::Handover, ""),
        );
        check(
            "control_transfer_queued",
            make_control_transfer("u1", "u2", TransferReason::AutoIdle, "ls\r"),
        );
    }

    #[test]
    fn to_dict() {
        check(
            "to_dict_default",
            UserPresence::new("u1", "Alice", "#fff", "admin").to_dict(),
        );
        let mut p = UserPresence::new("u1", "Alice", "#fff", "admin");
        p.initials = "AL".into();
        p.scroll_line = 7.into();
        p.scroll_range = json!([3, 27]);
        p.total_lines = 99.into();
        p.selection = Some(obj(json!({"start": {"row": 1, "col": 2}})));
        p.pin = Some(obj(json!({"row": 4, "col": 5})));
        p.typing = true.into();
        p.queued_keys = "ls↵".into();
        p.cols = 132.into();
        p.rows = 43.into();
        p.is_owner = true;
        check("to_dict_full", p.to_dict());
    }

    #[test]
    fn sync_payload() {
        let store = PresenceStore::new();
        store.add("sre:alice", "Alice", "#e74c3c", "operator", "AL");
        store.add("sre:bob", "Bob", "#3498db", "viewer", "BO");
        let config = obj(json!({"auto_transfer_idle_s": 30, "keystroke_queue": "display"}));
        check("sync_payload", store.get_sync_payload(config));
    }

    #[test]
    fn names() {
        let none = HashSet::new();
        let list = cases("names");
        assert_eq!(list.len(), 8);
        for case in list {
            let id = text(&case, "id");
            assert_eq!(generate_name(id), text(&case, "name"));
            assert_eq!(generate_color(id, &none), text(&case, "color"));
            let initials = generate_initials(text(&case, "name"));
            assert_eq!(initials, text(&case, "initials"));
        }
    }

    #[test]
    fn color_taken() {
        let case = golden("color_taken");
        let taken: HashSet<String> = case["taken"]
            .as_array()
            .expect("taken")
            .iter()
            .map(|c| c.as_str().expect("color").to_owned())
            .collect();
        let color = generate_color(text(&case, "id"), &taken);
        assert_eq!(color, text(&case, "color"));
    }

    #[test]
    fn initials() {
        let list = cases("initials");
        assert_eq!(list.len(), 6);
        for case in list {
            let initials = generate_initials(text(&case, "name"));
            assert_eq!(initials, text(&case, "initials"));
        }
    }

    #[test]
    fn encode_keys() {
        let list = cases("encode_keys");
        assert_eq!(list.len(), 16);
        for case in list {
            let raw = text(&case, "raw");
            assert_eq!(encode_keys_display(raw), text(&case, "display"), "{raw:?}");
        }
    }

    #[test]
    fn signed_identity() {
        let list = cases("signed_identity");
        assert_eq!(list.len(), 3);
        for case in list {
            let secret = text(&case, "secret").as_bytes();
            let frame = obj(case["frame"].clone());
            let got = parse_identity_frame(&frame, Some(secret)).expect("valid signature");
            let wrong = [secret, b"x"].concat();
            assert_eq!(parse_identity_frame(&frame, Some(&wrong)), None);
            let mut tampered = frame.clone();
            tampered.insert("subject".into(), format!("{}tampered", got.subject).into());
            assert_eq!(parse_identity_frame(&tampered, Some(secret)), None);
        }
    }

    /// Frames as wire text, forged ones among them: whether the parser accepts
    /// each with the secret and without one. Returns how many it accepted.
    fn check_wire(cases: &[Value], secret: impl Fn(&Value) -> Vec<u8>) -> usize {
        let mut accepted = 0;
        for case in cases {
            let raw = text(case, "raw");
            let frame = obj(loads(raw).expect("wire json"));
            let signed = parse_identity_frame(&frame, Some(&secret(case))).is_some();
            assert_eq!(case["accepted"], signed, "{raw}");
            let unsigned = parse_identity_frame(&frame, None).is_some();
            assert_eq!(case["accepted_unsigned"], unsigned, "{raw}");
            accepted += usize::from(signed);
        }
        accepted
    }

    #[test]
    fn identity_wire() {
        let list = cases("identity_wire");
        assert_eq!(list.len(), 48);
        let accepted = check_wire(&list, |case| text(case, "secret").into());
        assert!((10..40).contains(&accepted), "{accepted} accepted");
    }

    #[test]
    fn typescript_identity_corpus() {
        let doc = read(TYPESCRIPT);
        let list = |name: &str| doc[name].as_array().expect("array").clone();
        let wire = list("wire");
        assert_eq!(wire.len(), 37);
        check_wire(&wire, |_| text(&doc, "secret").into());

        let parsed = [list("unsigned"), list("signed")];
        assert_eq!(parsed.each_ref().map(Vec::len), [24, 28]);
        for case in parsed.iter().flatten() {
            let secret = case["secret"].as_str().map(str::as_bytes);
            let got = parse_identity_frame(&obj(case["frame"].clone()), secret);
            let want = case["accepted"] == true;
            let want = want.then(|| ResolvedIdentity {
                subject: text(case, "subject").to_owned(),
                claims: obj(case["claims"].clone()),
                fingerprint: text(case, "fingerprint").to_owned(),
            });
            assert_eq!(got, want, "{}", case["name"]);
        }

        let presence = list("presence");
        assert_eq!(presence.len(), 19);
        for case in presence {
            let identity = ResolvedIdentity {
                subject: text(&case, "subject").to_owned(),
                claims: obj(case["claims"].clone()),
                fingerprint: String::new(),
            };
            // The connection id gen_deckmux_identity_golden.py derives from.
            let role = text(&case, "role_argument");
            let got = presence_from_identity(&identity, "conn-7", &HashSet::new(), role);
            assert_eq!(Value::Object(got.to_dict()), case["presence"]);
            let principal = identity_as_principal(identity);
            assert_eq!(case["principal_subject_id"], principal.subject_id());
            assert_eq!(
                case["principal_display_name"].as_str(),
                principal.display_name()
            );
        }

        // Claims arrive in any order and sign sorted.
        let signature = text(&doc, "unsorted_claims_signature");
        let frame = obj(json!({
            "type": "identity", "version": 1, "subject": "sre:alice",
            "fingerprint": "SHA256:abc", "transport": "ssh",
            "claims": {"role": "operator", "display_name": "Alice"}, "signature": signature,
        }));
        assert!(parse_identity_frame(&frame, Some(text(&doc, "secret").as_bytes())).is_some());
    }

    #[test]
    fn from_identity() {
        let list = cases("presence_from_identity");
        assert_eq!(list.len(), 8);
        for case in list {
            let identity = ResolvedIdentity {
                subject: text(&case, "subject").to_owned(),
                claims: obj(case["claims"].clone()),
                fingerprint: String::new(),
            };
            let p = presence_from_identity(
                &identity,
                text(&case, "connection_id"),
                &HashSet::new(),
                text(&case, "role"),
            );
            assert_eq!(Value::Object(p.to_dict()), case["result"]);
        }
    }
}
