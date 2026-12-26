// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Settings that are read and checked but change nothing here. An operator who
//! made one is told so.

use crate::serverconfig::{TokenTransport, UtermServerConfig};

/// What there is to say about `config`, one line for each setting.
pub(super) fn unused_settings(config: &UtermServerConfig) -> Vec<String> {
    let mut lines: Vec<String> = config
        .governance
        .external_connectors
        .iter()
        // They are Python modules.
        .map(|module| format!("connector_plugin_load_failed module={module:?} reason=unsupported"))
        .collect();
    if config.tunnel.token_transport != TokenTransport::Cookie {
        lines.push(
            "setting_without_effect name=tunnel.token_transport: a share token always becomes \
             a cookie"
                .to_owned(),
        );
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serverconfig::{load_server_config, LoadOptions};

    fn said(text: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        std::fs::write(&path, text).unwrap();
        unused_settings(&load_server_config(Some(&path), &LoadOptions::default()).unwrap())
    }

    #[test]
    fn each_setting_without_effect_is_named() {
        assert_eq!(said(""), Vec::<String>::new());
        assert_eq!(
            said("[tunnel]\ntoken_transport = \"cookie\"\n[[sessions]]\nsession_id = \"a\"\n"),
            Vec::<String>::new()
        );
        let said = said(
            "[tunnel]\ntoken_transport = \"query\"\n\
             [governance]\nexternal_connectors = [\"my.plugin\"]\n\
             [[sessions]]\nsession_id = \"a\"\npresence = true\nauto_transfer_idle_s = 5\n\
             keystroke_queue = \"replay\"\n",
        );
        assert_eq!(said.len(), 2, "{said:?}");
        for (line, name) in said.iter().zip(["\"my.plugin\"", "tunnel.token_transport"]) {
            assert!(line.contains(name), "{name}: {line}");
        }
    }
}
