// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Every shared corpus is replayed by a test of this port, or stands here with
//! the reason why it is not. A new one is noticed at once.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::Path;

use regex::Regex;

const HERE: &str = env!("CARGO_MANIFEST_DIR");
const SHARED: &str = "../provide-uterm-ts/testdata";

/// Of the Cloudflare Worker and its Durable Object alone, which this port has
/// not.
const EDGE: [&str; 21] = [
    "apidispatch",
    "cfattach",
    "cfconfig",
    "cfflow",
    "cfframes",
    "cfguards",
    "cfjwtclaims",
    "cfjwtverify",
    "cfkept",
    "cfpatterns",
    "cfregistry",
    "cfresumetoken",
    "cfshell",
    "cfsse",
    "cfstore",
    "cfwebhookcrypto",
    "sessionfetch",
    "sessionio",
    "sessionlifecycle",
    "socketregistry",
    "workerroutes",
];

/// Of something that only the reference has, for now or for good.
const REFERENCE: [(&str, &str); 4] = [
    (
        "joinedscreen",
        "the server does not ask a worker for its present screen yet when somebody joins",
    ),
    (
        "routebinding",
        "how the reference binds a route to a handler of FastAPI; the routes themselves are \
         held to `apiroutes` and `serverhttp`",
    ),
    (
        "sshtransport",
        "the reference's adapters between a process of asyncssh and its own streams",
    ),
    (
        "telnetserver",
        "the greeting of a server the port has not; its gateway greets by `iac`",
    ),
];

fn sources(directory: &Path, into: &mut String) {
    for entry in std::fs::read_dir(directory).expect("directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && path != Path::new(HERE).join("tests/corpora.rs")
        {
            let text = std::fs::read_to_string(&path).expect("source");
            let code = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"));
            for line in code {
                into.extend([line, "\n"]);
            }
        }
    }
}

#[test]
fn every_shared_corpus_is_replayed_or_has_a_reason() {
    let mut code = String::new();
    for directory in ["src", "tests"] {
        sources(&Path::new(HERE).join(directory), &mut code);
    }
    // By its file's name, or as the argument of a function that reads one.
    let named = Regex::new(
        r#"\b([a-z0-9_]+)_golden(?:\.json)?"|\b\w*(?:golden|corpus)\w*!?\(\s*"([a-z0-9_]+)""#,
    );
    let named = named.expect("pattern");
    let replayed: BTreeSet<_> = named
        .captures_iter(&code)
        .filter_map(|found| {
            let name = found.get(1).or(found.get(2))?.as_str();
            Some(name.strip_suffix("_golden").unwrap_or(name))
        })
        .collect();
    let listed = REFERENCE.iter().map(|(name, _)| *name);
    let listed: BTreeSet<_> = listed.chain(EDGE).collect();

    let files = std::fs::read_dir(Path::new(HERE).join(SHARED)).expect("shared corpora");
    let shared: BTreeSet<_> = files
        .filter_map(|file| {
            let name = file.expect("file").file_name();
            let name = name.to_str()?.strip_suffix("_golden.json")?;
            Some(name.to_owned())
        })
        .collect();
    let shared: BTreeSet<_> = shared.iter().map(String::as_str).collect();
    assert!(shared.len() >= 200, "{}", shared.len());

    let forgotten: Vec<_> = shared
        .iter()
        .filter(|name| !replayed.contains(*name) && !listed.contains(*name))
        .collect();
    assert!(
        forgotten.is_empty(),
        "neither replayed nor listed: {forgotten:?}"
    );
    let replayed_after_all: Vec<_> = listed.intersection(&replayed).collect();
    assert!(replayed_after_all.is_empty(), "{replayed_after_all:?}");
    let gone: Vec<_> = listed.difference(&shared).collect();
    assert!(gone.is_empty(), "listed, and not there: {gone:?}");
}
