// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Generic typed-channel negotiation over the inline control channel.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use thiserror::Error;

use crate::controlchannel::{is_control_frame, Chunk, Decoder, ProtocolError};
use crate::pycompat::str_repr;

#[cfg(test)]
mod tests;

/// Channel names mapped to versions.
pub type ChannelMap = BTreeMap<String, i64>;

/// A refused negotiation. Messages match the Python reference.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChannelError {
    /// The supported map is empty.
    #[error("at least one supported channel is required")]
    NoSupportedChannels,
    /// A channel name is empty.
    #[error("channel names must be non-empty strings")]
    EmptyName,
    /// A version is not an integer (floats and booleans are refused).
    #[error("channel versions must be integers")]
    VersionNotInteger,
    /// The channels value is not an object.
    #[error("channels must be a mapping")]
    NotAMapping,
    /// The default channel is missing from the supported map.
    #[error("default channel is not supported: {}", str_repr(.0))]
    UnsupportedDefault(String),
    /// No channel was named and no default is configured.
    #[error("channel is required when no default_channel is configured")]
    ChannelRequired,
    /// An extra ack field would overwrite a negotiated one.
    #[error("reserved hello_ack field: {0}")]
    ReservedField(&'static str),
}

/// Client-advertised typed-channel versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hello {
    /// Requested version per channel.
    pub channels: ChannelMap,
}

/// Per-connection typed-channel grants and sequence counters.
#[derive(Debug, Clone)]
pub struct Negotiated {
    supported: ChannelMap,
    default_channel: Option<String>,
    granted: ChannelMap,
    seq: ChannelMap,
}

impl Negotiated {
    /// Creates a set from the supported versions. `default_channel` is used
    /// by calls that name no channel.
    ///
    /// # Errors
    ///
    /// When the map is empty, a name is empty, or the default is unsupported.
    pub fn new(supported: ChannelMap, default_channel: Option<&str>) -> Result<Self, ChannelError> {
        if supported.contains_key("") {
            return Err(ChannelError::EmptyName);
        }
        if supported.is_empty() {
            return Err(ChannelError::NoSupportedChannels);
        }
        if let Some(name) = default_channel.filter(|name| !supported.contains_key(*name)) {
            return Err(ChannelError::UnsupportedDefault(name.to_owned()));
        }
        Ok(Self {
            supported,
            default_channel: default_channel.map(str::to_owned),
            granted: ChannelMap::new(),
            seq: ChannelMap::new(),
        })
    }

    /// The currently granted channels.
    #[must_use]
    pub fn granted(&self) -> &ChannelMap {
        &self.granted
    }

    /// Whether `channel` (or the default) is granted.
    ///
    /// # Errors
    ///
    /// When no channel is named and there is no default.
    pub fn is_negotiated(&self, channel: Option<&str>) -> Result<bool, ChannelError> {
        Ok(self.granted.contains_key(self.select(channel)?))
    }

    /// Negotiates versions and returns a `hello_ack` payload with
    /// `ack_fields` merged in. `type` and `channels` are reserved.
    ///
    /// # Errors
    ///
    /// When an ack field is reserved.
    pub fn handle_hello(
        &mut self,
        hello: &Hello,
        ack_fields: Option<&Map<String, Value>>,
    ) -> Result<Map<String, Value>, ChannelError> {
        if let Some(fields) = ack_fields {
            // In sorted order: the first offender is the one reported.
            for reserved in ["channels", "type"] {
                if fields.contains_key(reserved) {
                    return Err(ChannelError::ReservedField(reserved));
                }
            }
        }
        self.granted = negotiate(&self.supported, &hello.channels);
        let channels: Map<String, Value> = self
            .granted
            .iter()
            .map(|(k, v)| (k.clone(), (*v).into()))
            .collect();
        let mut ack = Map::new();
        ack.insert("type".to_owned(), "hello_ack".into());
        ack.insert("channels".to_owned(), channels.into());
        ack.extend(ack_fields.cloned().unwrap_or_default());
        Ok(ack)
    }

    /// Increments and returns the sequence number for `channel` (or the
    /// default).
    ///
    /// # Errors
    ///
    /// When no channel is named and there is no default.
    pub fn next_seq(&mut self, channel: Option<&str>) -> Result<i64, ChannelError> {
        let selected = self.select(channel)?.to_owned();
        let seq = self.seq.entry(selected).or_insert(0);
        *seq = seq.saturating_add(1);
        Ok(*seq)
    }

    /// A serialisable copy of the granted channels.
    #[must_use]
    pub fn export_grants(&self) -> ChannelMap {
        self.granted.clone()
    }

    /// Restores persisted grants and resets the sequence counters.
    ///
    /// # Errors
    ///
    /// When `grants` is not an object of non-empty names to integers.
    pub fn restore_grants(&mut self, grants: &Value) -> Result<(), ChannelError> {
        self.granted = negotiate(&self.supported, &coerce_channel_map(Some(grants))?);
        self.seq.clear();
        Ok(())
    }

    fn select<'a>(&'a self, channel: Option<&'a str>) -> Result<&'a str, ChannelError> {
        channel
            .or(self.default_channel.as_deref())
            .ok_or(ChannelError::ChannelRequired)
    }
}

/// Parses a framed `hello` payload; `None` when `raw` is not a channel hello.
#[must_use]
pub fn parse_channel_hello(raw: &str) -> Option<Hello> {
    if !is_control_frame(raw) {
        return None;
    }
    let hello = decode_frames(raw)
        .ok()?
        .into_iter()
        .find_map(|chunk| match chunk {
            Chunk::Control(control) | Chunk::Garbled(control)
                if control.get("type").is_some_and(|t| t == "hello") =>
            {
                Some(control)
            }
            _ => None,
        })?;
    let channels = coerce_channel_map(hello.get("channels")).ok()?;
    Some(Hello { channels })
}

fn decode_frames(raw: &str) -> Result<Vec<Chunk>, ProtocolError> {
    let mut decoder = Decoder::default();
    let mut chunks = decoder.feed(raw)?;
    chunks.extend(decoder.finish()?);
    Ok(chunks)
}

/// Validates a decoded channel map. As in Python, `1.0` is a float and is
/// refused.
fn coerce_channel_map(value: Option<&Value>) -> Result<ChannelMap, ChannelError> {
    let map = value
        .and_then(Value::as_object)
        .ok_or(ChannelError::NotAMapping)?;
    map.iter()
        .map(|(name, version)| {
            if name.is_empty() {
                return Err(ChannelError::EmptyName);
            }
            let version = version.as_i64().ok_or(ChannelError::VersionNotInteger)?;
            Ok((name.clone(), version))
        })
        .collect()
}

fn negotiate(supported: &ChannelMap, requested: &ChannelMap) -> ChannelMap {
    requested
        .iter()
        .filter(|(_, version)| **version > 0)
        .filter_map(|(name, version)| Some((name.clone(), *supported.get(name)?.min(version))))
        .collect()
}
