// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The guards against the corpora the reference generated, and properties of
//! what a model can send.

use std::collections::BTreeSet;
use std::future::ready;
use std::sync::{Arc, Mutex};

use proptest::prelude::*;
use serde_json::{json, Map, Value};

use super::args::{Args, Kind, Param, Presence};
use super::dispatch::{ObjectBodies, Toolbox};
use super::hosts::{inet_aton, is_internal_host};
use super::patterns::{compile_optional, has_catastrophic_construct, PatternError, UserPattern};
use super::policy::{is_allowed_connector, required_role, role_at_least, Role};
use super::tools::{find, TOOLS};
use super::validators::{check_ids, check_session_create, clean_snapshot, fold, Object};
use super::{Authorization, McpPrincipal, MAX_LIST_ITEMS, MAX_TEXT_CHARS};
use crate::client::secrets::Secrets;
use crate::client::{
    BoxFuture, HijackClient, HttpRequest, HttpResponse, HttpTransport, TransportError,
};
use crate::pycompat::strategies;

macro_rules! ts_golden {
    ($name:literal) => {
        parse(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/",
            $name
        )))
    };
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn python_golden() -> Value {
    parse(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/mcpwire_golden.json"
    )))
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    let items = value[key].as_array().unwrap();
    assert!(!items.is_empty(), "{key}");
    items
}

/// A check's outcome as the corpora write it.
fn outcome<T>(result: Result<T, Object>) -> Value {
    result.err().map_or(Value::Null, Value::Object)
}

fn object(value: Value) -> Object {
    match value {
        Value::Object(object) => object,
        other => panic!("not an object: {other}"),
    }
}

/// Compares a refusal, except that the text after `invalid pattern: ` is the
/// regular-expression engine's own.
fn assert_rejection(actual: &Value, expected: &Value, context: &Value) {
    let engine = "invalid pattern: ";
    let detail = |value: &Value| value["detail"].as_str().unwrap_or_default().to_owned();
    if detail(expected).starts_with(engine) {
        assert!(detail(actual).starts_with(engine), "{context}: {actual}");
        assert!(detail(actual).len() > engine.len(), "{context}: {actual}");
        assert_eq!(actual["error"], expected["error"], "{context}");
    } else {
        assert_eq!(actual, expected, "{context}");
    }
}

#[test]
fn policy_matches_the_reference() {
    let golden = ts_golden!("mcppolicy_golden.json");
    for case in list(&golden, "role_ladder") {
        let minimum: Role = case["minimum"].as_str().unwrap().parse().unwrap();
        let actual = case["actual"].as_str().unwrap();
        assert_eq!(role_at_least(actual, minimum), case["allowed"], "{case}");
    }
    let roles = golden["tool_roles"].as_object().unwrap();
    assert_eq!(roles.len(), TOOLS.len());
    for (tool, role) in roles {
        assert_eq!(required_role(tool).unwrap().as_str(), role, "{tool}");
    }
    assert_eq!(required_role("session_delete"), None);
    for (connector, allowed) in golden["connectors"].as_object().unwrap() {
        assert_eq!(is_allowed_connector(connector), *allowed, "{connector}");
    }
    assert!("root".parse::<Role>().is_err());
}

#[test]
fn hosts_match_the_reference() {
    let golden = ts_golden!("mcppolicy_golden.json");
    for case in list(&golden, "hosts") {
        let host = case["host"].as_str().unwrap();
        assert_eq!(is_internal_host(host, false), case["internal"], "{case}");
    }
    for case in list(&golden, "inet_aton") {
        let address = inet_aton(case["value"].as_str().unwrap()).map(|ip| ip.to_string());
        assert_eq!(json!(address), case["address"], "{case}");
    }
    // libc implementations disagree here; past the end is refused, not wrapped.
    for case in list(&golden, "inet_aton_libc_divergent") {
        assert_eq!(inet_aton(case.as_str().unwrap()), None, "{case}");
    }
}

/// Both sides of every boundary in Python's `ipaddress` tables.
#[test]
fn address_ranges_match_the_reference() {
    for case in list(&python_golden(), "hosts") {
        let host = case["host"].as_str().unwrap();
        assert_eq!(is_internal_host(host, false), case["internal"], "{case}");
    }
}

#[test]
fn url_hosts_match_the_reference() {
    for case in list(&python_golden(), "urls") {
        let url = case["url"].as_str().unwrap();
        let actual = outcome(check_session_create("ws", Some(url), None, None, false));
        assert_eq!(actual, case["rejection"], "{case}");
    }
}

/// Spellings `reqwest` would dial that the reference's parser lets through.
#[test]
fn a_url_two_parsers_disagree_about_is_refused() {
    for url in [
        "ws://127.0.0.1\\@example.com/",
        "http:///127.0.0.1/",
        "ws://%6cocalhost/",
        "ws://127%2e0%2e0%2e1/",
        "ws://\u{ff11}27.0.0.1/",
        "ws://127\u{3002}0.0.1/",
        "ws://[::1",
    ] {
        let refused = check_session_create("ws", Some(url), None, None, false);
        assert_eq!(refused.unwrap_err()["error"], "invalid_host", "{url}");
    }
}

#[test]
fn private_hosts_can_be_allowed_but_not_loopback() {
    for (host, internal) in [
        ("10.0.0.1", false),
        ("fd00::1", false),
        ("::ffff:192.168.0.1", false),
        ("127.0.0.1", true),
        ("::1", true),
        ("169.254.169.254", true),
        ("fe80::1", true),
        ("metadata", true),
        ("app.localhost", true),
    ] {
        assert!(is_internal_host(host, false), "{host}");
        assert_eq!(is_internal_host(host, true), internal, "{host}");
    }
}

#[test]
fn ids_and_patterns_match_the_reference() {
    let golden = ts_golden!("mcpguards_golden.json");
    for case in list(&golden, "ids") {
        let kind = case["kind"].as_str().unwrap();
        let actual = outcome(check_ids(&[(kind, case["value"].as_str().unwrap())]));
        assert_eq!(actual, case["rejection"], "{case}");
    }
    for case in list(&golden, "id_pairs") {
        let pairs: Vec<(&str, &str)> = case["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| (pair[1].as_str().unwrap(), pair[0].as_str().unwrap()))
            .collect();
        assert_eq!(outcome(check_ids(&pairs)), case["rejection"], "{case}");
    }
    for case in list(&golden, "catastrophic") {
        let pattern = case["pattern"].as_str().unwrap();
        assert_eq!(
            has_catastrophic_construct(pattern),
            case["refused"],
            "{case}"
        );
    }
    for section in ["pattern_rejections", "compiled_or_rejection"] {
        for case in list(&golden, section) {
            let actual = outcome(compile_optional(case["pattern"].as_str()));
            assert_rejection(&actual, &case["rejection"], case);
        }
    }
    let policy = ts_golden!("mcppolicy_golden.json");
    for case in list(&policy, "patterns") {
        let actual = outcome(compile_optional(case["pattern"].as_str()));
        assert_rejection(&actual, &case["rejection"], case);
    }
}

#[test]
fn python_only_patterns_match_within_a_budget() {
    let found = |pattern: &str, text: &str| UserPattern::compile(pattern).unwrap().is_match(text);
    assert!(found(r"(?<=\$ )ls", "$ ls"));
    assert!(found(r"(\w)\1", "aa"));
    assert!(!found(r"(\w)\1", "ab"));
    assert!(found(r"(?P<user>\w+)@", "me@host"));
    assert!(found("", ""));
    // Exponential, and not a shape the denylist knows.
    let slow = UserPattern::compile(r"^(?=(a|a|b)*c)(a|aa)*$").unwrap();
    assert!(!slow.is_match(&"a".repeat(5000)));
    assert!(matches!(
        UserPattern::compile("(unclosed"),
        Err(PatternError::Invalid(_))
    ));
}

#[test]
fn session_configs_and_snapshots_match_the_reference() {
    let golden = ts_golden!("mcptools_golden.json");
    for case in list(&golden, "configs") {
        let actual = outcome(check_session_create(
            case["connector_type"].as_str().unwrap(),
            case["url"].as_str(),
            case["port"].as_i64(),
            case["host"].as_str(),
            false,
        ));
        assert_eq!(actual, case["rejection"], "{case}");
    }
    for case in list(&golden, "snapshots") {
        let cleaned = clean_snapshot(
            object(case["snapshot"].clone()),
            case["output"].as_str().unwrap(),
            case["tail_lines"].as_i64(),
        );
        assert_eq!(Value::Object(cleaned), case["cleaned"], "{case}");
    }
}

#[test]
fn principals_match_the_reference() {
    let golden = ts_golden!("mcpauth_golden.json");
    let principal = |value: &Value| {
        let roles: Vec<&str> = value["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|role| role.as_str().unwrap())
            .collect();
        McpPrincipal::new(value["subject_id"].as_str().unwrap(), roles)
    };
    assert_eq!(
        McpPrincipal::default(),
        principal(&golden["default_principal"])
    );
    for case in list(&golden, "principals") {
        let caller = principal(case);
        assert_eq!(caller.primary_role(), case["primary_role"], "{case}");
        for (role, met) in case["meets"].as_object().unwrap() {
            assert_eq!(caller.has_at_least(role.parse().unwrap()), *met, "{case}");
        }
        let auth = Authorization {
            default_principal: caller,
        };
        for (tool, may) in case["may"].as_object().unwrap() {
            let allowed = auth.check(tool, required_role(tool).unwrap(), None).is_ok();
            assert_eq!(allowed, *may, "{tool}: {case}");
        }
    }
    let auth = Authorization {
        default_principal: McpPrincipal::new("configured", ["operator"]),
    };
    for case in list(&golden, "resolution") {
        let subject = case["subject_id"].as_str().unwrap();
        let identity = Some(subject).filter(|subject| *subject != "configured");
        assert_eq!(auth.resolve(identity), principal(case), "{case}");
    }
    for denial in list(&golden, "denials") {
        let auth = Authorization {
            default_principal: principal(&json!({
                "subject_id": denial["principal"],
                "roles": denial["principal_roles"],
            })),
        };
        let tool = denial["tool"].as_str().unwrap();
        let refused = auth.check(tool, required_role(tool).unwrap(), None);
        assert_eq!(outcome(refused), *denial);
    }
}

/// The Go `TestPrincipalFromHeaders`.
#[test]
fn a_principal_is_read_from_headers() {
    let read = |headers: &[(&str, &str)]| {
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        McpPrincipal::from_headers(&headers)
    };
    assert_eq!(read(&[]), None);
    assert_eq!(read(&[("Authorization", "x")]), None);
    assert_eq!(
        read(&[("X-Uterm-Principal", "ada"), ("X-UTERM-ROLE", "admin")]),
        Some(McpPrincipal::new("ada", ["admin"]))
    );
    assert_eq!(
        read(&[("x-uterm-principal", "ada")]),
        Some(McpPrincipal::new("ada", ["viewer"]))
    );
    assert_eq!(
        read(&[("x-uterm-role", "operator")]),
        Some(McpPrincipal::new("anonymous", ["operator"]))
    );
    assert_eq!(read(&[("x-uterm-role", "")]), Some(McpPrincipal::default()));
}

/// The Go `TestOkAny`.
#[test]
fn results_fold_into_one_object() {
    for (ok, data, expected) in [
        (true, json!({"a": 1}), json!({"success": true, "a": 1})),
        (true, json!([1]), json!({"success": true, "data": [1]})),
        (true, json!(null), json!({"success": true, "data": null})),
        (
            false,
            json!({"error": "x"}),
            json!({"success": false, "error": "x"}),
        ),
        (true, json!({"success": false}), json!({"success": false})),
    ] {
        assert_eq!(Value::Object(fold(ok, data)), expected);
    }
}

#[test]
fn credentials_are_masked_everywhere() {
    let headers = [
        ("Authorization".to_owned(), "Bearer tok-123456".to_owned()),
        ("X-API-Key".to_owned(), "key-abcdef".to_owned()),
        ("X-Env".to_owned(), "production".to_owned()),
        ("Cookie".to_owned(), "a=b".to_owned()),
    ];
    let secrets = Secrets::collect("http://me:p%40ssw0rd@host", &headers); // pragma: allowlist secret
    let masked = secrets.mask_object(object(json!({
        "screen": "echo tok-123456 in production, a=b",
        "headers": ["Bearer tok-123456", {"key-abcdef": "p@ssw0rd p%40ssw0rd"}],
        "n": 1,
    })));
    assert_eq!(
        Value::Object(masked),
        json!({
            "screen": "echo *** in production, a=b",
            "headers": ["***", {"***": "*** ***"}],
            "n": 1,
        })
    );
}

/// Records what it is asked and always gives the same answer.
#[derive(Clone)]
struct Recorder(Value, Arc<Mutex<Vec<String>>>);

impl HttpTransport for Recorder {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.1.lock().unwrap().push(request.url.to_string());
        let body = self.0.to_string().into_bytes();
        Box::pin(ready(Ok(HttpResponse { status: 200, body })))
    }
}

/// Runs `tool` as an admin: its answer and the URLs it asked for.
fn call(tool: &str, args: Object, answer: Value) -> (Option<Value>, Vec<String>) {
    let recorder = Recorder(answer, Arc::default());
    let toolbox = Toolbox {
        client: HijackClient::builder("http://server.test")
            .transport(ObjectBodies(recorder.clone()))
            .build()
            .unwrap(),
        auth: Authorization {
            default_principal: McpPrincipal::new("t", ["admin"]),
        },
        allow_private_hosts: false,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let result = runtime.block_on(toolbox.call(find(tool).unwrap(), None, args));
    let urls = recorder.1.lock().unwrap().clone();
    (result.ok().map(Value::Object), urls)
}

/// The Go `TestEventScreen` and `TestSessionSubscribeSkipsNonObjectEvents`,
/// with the reference's reading of a null screen.
#[test]
fn a_subscription_matches_the_screens_it_is_given() {
    let screen = |screen: Value| json!({"events": [1, null, {"data": {"screen": screen}}]});
    for (body, pattern, matched) in [
        (screen(json!("$ ready")), "ready$", true),
        (screen(json!("busy")), "ready$", false),
        (screen(json!(42)), "^42$", true),
        (screen(json!(null)), "^None$", true),
        (json!({"events": [{"data": {}}]}), "^$", true),
        (json!({"events": [{"data": "text"}]}), "^$", true),
        (json!({"events": [{}]}), "^$", true),
        (json!({"events": []}), "", false),
        (json!({"events": "none"}), "", false),
        (json!([1]), "", false),
    ] {
        let args = object(json!({"session_id": "s", "pattern": pattern}));
        let (result, _) = call("session_subscribe", args, body.clone());
        assert_eq!(result.unwrap()["matched_pattern"], matched, "{body}");
    }
}

#[test]
fn a_body_that_is_no_object_goes_under_data() {
    let none = Object::new;
    for (answer, expected) in [
        (json!([1]), json!({"success": true, "data": [1]})),
        (json!(null), json!({"success": true, "data": null})),
        (json!("fine"), json!({"success": true, "data": "fine"})),
        (
            json!({"raw": 1, "a": 2}),
            json!({"success": true, "raw": 1, "a": 2}),
        ),
    ] {
        assert_eq!(call("server_health", none(), answer).0.unwrap(), expected);
    }
}

/// A snapshot that is no object is passed on: the reference crashes on it.
#[test]
fn a_snapshot_of_another_type_is_passed_on() {
    let args = object(json!({"worker_id": "w", "hijack_id": "h"}));
    let (result, _) = call("hijack_read", args, json!({"snapshot": "text"}));
    assert_eq!(
        result.unwrap(),
        json!({"success": true, "snapshot": "text"})
    );
}

#[test]
fn a_group_takes_safe_ids_only() {
    let args = object(json!({"session_ids": ["s-1", "../x"]}));
    let (result, urls) = call("fanout_group_create", args, json!({}));
    assert_eq!(result.unwrap()["detail"], "invalid session_id: '../x'");
    assert_eq!(urls.len(), 0);
}

fn param(kind: Kind, presence: Presence) -> [Param; 1] {
    let name = "value";
    [Param {
        name,
        kind,
        presence,
    }]
}

fn check(kind: Kind, value: Value) -> Result<Args, String> {
    let given = Map::from_iter([("value".to_owned(), value)]);
    Args::parse("t", &param(kind, Presence::Required), given).map_err(|error| error.to_string())
}

#[test]
fn arguments_are_bounded() {
    let failure = |fault: &str| {
        Some(format!(
            "1 validation error for tArguments\nvalue\n  {fault}"
        ))
    };
    let range = Kind::Integer(1, 10);
    for (kind, value, expected) in [
        (range, json!(1), None),
        (range, json!(10), None),
        (
            range,
            json!(0),
            failure("Input should be greater than or equal to 1 [type=greater_than_equal]"),
        ),
        (
            range,
            json!("11"),
            failure("Input should be less than or equal to 10 [type=less_than_equal]"),
        ),
        (
            Kind::Number(0.0, 1.0),
            json!("nan"),
            failure("Input should be a finite number [type=finite_number]"),
        ),
        (Kind::Text, json!("x".repeat(MAX_TEXT_CHARS)), None),
        (
            Kind::Text,
            json!("x".repeat(MAX_TEXT_CHARS + 1)),
            failure("String should have at most 65536 characters [type=string_too_long]"),
        ),
        (
            Kind::TextList,
            json!(vec!["s"; MAX_LIST_ITEMS + 1]),
            failure("List should have at most 1000 items after validation [type=too_long]"),
        ),
    ] {
        assert_eq!(check(kind, value).err(), expected);
    }
    let huge = parse("1e400");
    assert!(check(range, huge.clone()).is_err());
    assert_eq!(
        check(Kind::Number(0.0, 1.5), huge).unwrap().millis("value"),
        1500
    );
}

/// The Go `TestOptStringAndDeref`: a getter never invents a value.
#[test]
fn an_argument_left_out_is_absent() {
    let args = Args::parse("t", &param(Kind::Text, Presence::Nullable), Map::new()).unwrap();
    assert_eq!((args.opt_text("value"), args.text("value")), (None, ""));
    assert_eq!(
        (args.opt_integer("value"), args.integer("other")),
        (None, 0)
    );
    assert_eq!((args.texts("value").len(), args.millis("value")), (0, 0));
}

/// Mostly the tool's own argument names, with any JSON under them.
fn arguments(tool: usize) -> impl Strategy<Value = Object> {
    let names: Vec<&str> = TOOLS[tool].params.iter().map(|p| p.name).collect();
    let value = prop_oneof![
        4 => "[a-z0-9-]{1,8}".prop_map(Value::from),
        2 => any::<i64>().prop_map(Value::from),
        2 => strategies::json(),
    ];
    proptest::collection::vec(value, names.len()).prop_map(move |values| {
        names
            .iter()
            .map(|name| (*name).to_owned())
            .zip(values)
            .collect()
    })
}

proptest! {
    /// Whatever a model sends, a tool answers, and asks only its own server.
    #[test]
    fn any_arguments_get_an_answer(
        (tool, args) in (0..TOOLS.len()).prop_flat_map(|t| (Just(t), arguments(t))),
        answer in strategies::json(),
    ) {
        let (_, urls) = call(TOOLS[tool].name, args, answer);
        prop_assert!(urls.len() <= 1);
        for url in urls {
            prop_assert!(url.starts_with("http://server.test/"), "{url}");
        }
    }

    /// An id that is not one plain path segment never leaves the process.
    #[test]
    fn an_unsafe_id_is_never_sent(id in "\\PC{0,12}[^a-zA-Z0-9._-]\\PC{0,12}") {
        let args = object(json!({"session_id": id}));
        let (result, urls) = call("session_status", args, json!({}));
        prop_assert_eq!(&result.unwrap()["error"], "invalid_id");
        prop_assert!(urls.is_empty());
    }

    #[test]
    fn an_accepted_integer_is_in_range(value in strategies::json(), low in -50_i64..0, high in 0_i64..50) {
        for kind in [Kind::Integer(low, high), Kind::Clamped(low, high)] {
            if let Ok(args) = check(kind, value.clone()) {
                prop_assert!((low..=high).contains(&args.integer("value")));
            }
        }
    }

    #[test]
    fn integer_text_reads_as_the_integer(number in any::<i64>()) {
        let kind = Kind::Integer(i64::MIN, i64::MAX);
        for value in [json!(number), json!(number.to_string()), json!(format!(" {number}.0 "))] {
            prop_assert_eq!(check(kind, value).unwrap().integer("value"), number);
        }
    }

    /// Every numeric spelling of a loopback address is recognised.
    #[test]
    fn loopback_is_internal_however_it_is_spelled(low in 0_u32..1 << 24) {
        let bits = 0x7f00_0000 | low;
        let [a, b, c, d] = bits.to_be_bytes();
        for host in [
            format!("{a}.{b}.{c}.{d}"),
            format!("{bits}"),
            format!("{bits:#x}"),
            format!("0{bits:o}"),
            format!("0{a:o}.{b:#x}.{}", (u32::from(c) << 8) | u32::from(d)),
            format!("::ffff:{a}.{b}.{c}.{d}"),
        ] {
            prop_assert!(is_internal_host(&host, true), "{host}");
            let url = if host.contains("::") { format!("ws://[{host}]/") } else { format!("ws://{host}:80/") };
            prop_assert!(check_session_create("ws", Some(&url), None, None, true).is_err(), "{url}");
        }
    }

    #[test]
    fn any_url_is_judged(rest in "\\PC{0,40}") {
        let _ = check_session_create("ws", Some(&format!("ws://{rest}")), None, Some(&rest), false);
    }

    #[test]
    fn any_pattern_is_judged(pattern in "[a-z()|*+?{}\\[\\]\\\\1-9^$.<>=!:,-]{0,24}", text in "\\PC{0,64}") {
        if let Ok(pattern) = UserPattern::compile(&pattern) {
            let _ = pattern.is_match(&text);
        }
    }

    /// A quantified group around a quantified atom is refused at any depth.
    #[test]
    fn nested_quantifiers_are_refused(inner in "[a-z]{1,4}[+*]", outer in "[+*]", depth in 0_usize..5) {
        let nested = format!("{}({inner}){outer}{}", "(".repeat(depth), ")".repeat(depth));
        prop_assert!(has_catastrophic_construct(&nested), "{nested}");
    }

    /// No configured credential survives masking.
    #[test]
    fn a_token_never_comes_back(token in "[A-Za-z0-9]{8,24}", before in "\\PC{0,8}", body in strategies::object()) {
        let headers = [("Authorization".to_owned(), format!("Bearer {token}"))];
        let mut body = body;
        body.insert(format!("{before}{token}"), json!([format!("{before}{token}{before}")]));
        let masked = Secrets::collect("http://h", &headers).mask_object(body);
        prop_assert!(!Value::Object(masked).to_string().contains(&token));
    }
}

/// No two parameters of a tool share a name, and defaults satisfy their kind.
#[test]
fn every_default_is_accepted() {
    for spec in &TOOLS {
        let mut names = BTreeSet::new();
        for param in spec.params {
            assert!(names.insert(param.name), "{}", spec.name);
            let default = match param.presence {
                Presence::Text(text) => json!(text),
                Presence::Integer(number) => json!(number),
                Presence::Number(number) => json!(number),
                Presence::Nullable => Value::Null,
                Presence::Required => continue,
            };
            let given = Map::from_iter([(param.name.to_owned(), default)]);
            assert!(
                Args::parse(spec.name, &[*param], given).is_ok(),
                "{}",
                param.name
            );
        }
    }
}
