// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What every command takes, held to the list of what the reference's take
//! (`commandline_golden.json`, in the corpus of the TypeScript port).

// `uterm share` is there on Unix only.
#![cfg(unix)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;

use clap::error::ErrorKind;
use clap::{Arg, ArgAction};
use provide_uterm::cli::command;
use serde_json::{json, Value};

/// `command` and all that are below it, each by the words that lead to it.
fn walk(path: &str, command: &clap::Command, into: &mut BTreeMap<String, Vec<Value>>) {
    let arguments = command
        .get_arguments()
        .filter(|one| !matches!(one.get_action(), ArgAction::Help))
        .map(taken)
        .collect();
    into.insert(path.to_owned(), arguments);
    for one in command.get_subcommands() {
        walk(format!("{path} {}", one.get_name()).trim(), one, into);
    }
}

/// One argument, as the list says it.
fn taken(one: &Arg) -> Value {
    let name = one.get_long().map_or_else(
        || {
            let names = one.get_value_names().expect("a positional has a name");
            names[0].to_string()
        },
        |long| format!("--{long}"),
    );
    let takes = match one.get_action() {
        ArgAction::Append if one.is_positional() => "rest",
        action if action.takes_values() => "value",
        _ => "nothing",
    };
    let default = one
        .get_default_values()
        .first()
        // An empty one says that there is none.
        .filter(|value| takes == "value" && !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned());
    json!({
        "name": name,
        "short": one.get_short().map(|short| format!("-{short}")),
        "takes": takes,
        "required": one.is_required_set(),
        "default": default,
    })
}

/// Whether the value itself is taken, whatever else the command wants.
fn takes_value(command_name: &str, option: &str, value: &str) -> bool {
    let words = std::iter::once("uterm").chain(command_name.split(' '));
    let parsed = command().try_get_matches_from(words.chain([option, value]));
    !matches!(
        parsed.map_err(|error| error.kind()),
        Err(ErrorKind::InvalidValue | ErrorKind::ValueValidation)
    )
}

fn rows(list: &Value, section: &str) -> Vec<Value> {
    list[section].as_array().expect("rows").clone()
}

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_owned()
}

#[test]
fn every_command_takes_what_it_takes_in_the_reference() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/commandline_golden.json"
    );
    let list = std::fs::read_to_string(path).expect("the list");
    let list: Value = serde_json::from_str(&list).expect("json");
    let mut built = command();
    // Only then does it have the options that clap adds.
    built.build();
    let mut ours = BTreeMap::new();
    walk("", &built, &mut ours);
    for one in rows(&list, "differences") {
        if !rows(&one, "ports").contains(&json!("rust")) {
            continue;
        }
        let arguments = ours.get_mut(&text(&one, "command")).expect("a command");
        let at = arguments.iter().position(|own| own["name"] == one["name"]);
        arguments.remove(at.unwrap_or_else(|| panic!("the list says there is {one}")));
    }
    let reference = rows(&list, "commands");
    assert_eq!(reference.len(), 22);
    let by_name = |one: &Value| text(one, "name");
    let mut wanted = BTreeMap::new();
    for one in &reference {
        let mut arguments = rows(one, "arguments");
        let command_name = text(one, "command");
        for argument in &mut arguments {
            let name = text(argument, "name");
            let choices = argument
                .as_object_mut()
                .and_then(|own| own.remove("choices"));
            let Some(Value::Array(choices)) = choices else {
                continue;
            };
            for choice in &choices {
                let choice = choice.as_str().expect("a word");
                assert!(
                    takes_value(&command_name, &name, choice),
                    "{command_name} {name} {choice}"
                );
            }
            assert!(
                !takes_value(&command_name, &name, "another"),
                "{command_name} {name}"
            );
        }
        arguments.sort_by_key(by_name);
        wanted.insert(command_name, arguments);
    }
    for arguments in ours.values_mut() {
        arguments.sort_by_key(by_name);
    }
    let differ: Vec<_> = wanted
        .iter()
        .filter(|(name, arguments)| ours.get(*name) != Some(*arguments))
        .map(|(name, arguments)| format!("{name}: {:?}, not {arguments:?}", ours.get(name)))
        .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    assert_eq!(
        ours.keys().collect::<Vec<_>>(),
        wanted.keys().collect::<Vec<_>>()
    );
}

#[test]
fn listen_help_names_every_color_mode() {
    let mut root = command();
    let help = root
        .find_subcommand_mut("listen")
        .expect("listen")
        .render_long_help()
        .to_string();
    for mode in ["passthrough", "256", "16"] {
        assert!(
            help.split(|c: char| !c.is_alphanumeric())
                .any(|word| word == mode),
            "{mode} missing from {help}"
        );
    }
}
