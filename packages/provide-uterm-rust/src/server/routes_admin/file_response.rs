// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A file as an attachment, answering as Starlette's `FileResponse` does.

use std::fs::File;
use std::io::{self, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    IF_RANGE, LAST_MODIFIED, RANGE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::{stream, StreamExt as _, TryStreamExt as _};
use md5::{Digest as _, Md5};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use tokio_util::io::ReaderStream;

use super::ranges::{self, RangeError};
use crate::pycompat::float_repr;

/// What `urllib.parse.quote` leaves alone.
const QUOTED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'.')
    .remove(b'-')
    .remove(b'~')
    .remove(b'/');

/// An open regular file and what its headers say.
pub(super) struct Attachment {
    file: File,
    name: String,
    media_type: &'static str,
    size: u64,
    modified: Duration,
}

impl Attachment {
    /// Opens `path`, which must be a regular file. Does file I/O.
    pub(super) fn open(path: &Path, name: String, media_type: &'static str) -> io::Result<Self> {
        // Opening a pipe would wait for its writer.
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        Ok(Self {
            file,
            name,
            media_type,
            size: metadata.len(),
            modified: modified.duration_since(UNIX_EPOCH).unwrap_or_default(),
        })
    }

    /// `md5(f"{st_mtime}-{st_size}")`, quoted.
    fn etag(&self) -> String {
        // As CPython adds the two parts of a timestamp up.
        #[allow(clippy::cast_precision_loss)]
        let modified =
            self.modified.as_secs() as f64 + 1e-9 * f64::from(self.modified.subsec_nanos());
        let digest = Md5::digest(format!("{}-{}", float_repr(modified), self.size));
        format!("\"{}\"", hex::encode(digest))
    }

    fn last_modified(&self) -> String {
        let seconds = i64::try_from(self.modified.as_secs()).unwrap_or(i64::MAX);
        let at = jiff::Timestamp::from_second(seconds).unwrap_or(jiff::Timestamp::MAX);
        at.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string()
    }

    fn disposition(&self) -> String {
        let quoted = utf8_percent_encode(&self.name, QUOTED).to_string();
        if quoted == self.name {
            format!("attachment; filename=\"{quoted}\"")
        } else {
            format!("attachment; filename*=utf-8''{quoted}")
        }
    }

    /// The answer to a request with these headers.
    pub(super) fn respond(self, request: &HeaderMap) -> Response {
        let (etag, last_modified) = (self.etag(), self.last_modified());
        let current = |tag: &HeaderValue| tag == etag.as_str() || tag == last_modified.as_str();
        let range = request
            .get(RANGE)
            .filter(|_| request.get(IF_RANGE).is_none_or(current));
        let ranges = range.map_or(Ok(Vec::new()), |range| {
            ranges::parse(&String::from_utf8_lossy(range.as_bytes()), self.size)
        });
        let ranges = match ranges {
            Ok(ranges) => ranges,
            Err(error) => return refuse(error, self.size),
        };

        let media_type = self.media_type;
        let mut headers = vec![
            (CONTENT_DISPOSITION, self.disposition()),
            (ACCEPT_RANGES, "bytes".to_owned()),
            (LAST_MODIFIED, last_modified),
            (ETAG, etag),
        ];
        let size = self.size;
        match *ranges.as_slice() {
            [] => {
                headers.push((CONTENT_TYPE, media_type.to_owned()));
                headers.push((CONTENT_LENGTH, size.to_string()));
                let body = self.stream(vec![Piece::File(0, size)]);
                answer(StatusCode::OK, headers, body)
            }
            [(start, end)] => {
                headers.push((CONTENT_TYPE, media_type.to_owned()));
                headers.push((CONTENT_LENGTH, (end - start).to_string()));
                headers.push((CONTENT_RANGE, content_range(start, end, size)));
                let body = self.stream(vec![Piece::File(start, end)]);
                answer(StatusCode::PARTIAL_CONTENT, headers, body)
            }
            _ => {
                // As long as Starlette's 13 random bytes.
                let boundary = uuid::Uuid::new_v4().simple().to_string();
                let boundary: String = boundary.chars().take(26).collect();
                let (pieces, length) = multipart(&ranges, &boundary, media_type, size);
                headers.push((
                    CONTENT_TYPE,
                    format!("multipart/byteranges; boundary={boundary}"),
                ));
                headers.push((CONTENT_LENGTH, length.to_string()));
                answer(StatusCode::PARTIAL_CONTENT, headers, self.stream(pieces))
            }
        }
    }

    /// Sends the pieces as the client takes them. A file that has shrunk since
    /// it was opened breaks the connection off, as its length is announced.
    fn stream(self, pieces: Vec<Piece>) -> Body {
        let file = self.file;
        let pieces = stream::iter(pieces.into_iter().map(Ok::<_, io::Error>));
        let parts = pieces.and_then(move |piece| {
            // The clones share one position, and only one is read at a time.
            let file = file.try_clone();
            async move {
                Ok(match piece {
                    Piece::Text(text) => stream::once(async { Ok(text) }).left_stream(),
                    Piece::File(start, end) => {
                        let mut file = tokio::fs::File::from_std(file?);
                        file.seek(SeekFrom::Start(start)).await?;
                        ReaderStream::new(file.take(end - start)).right_stream()
                    }
                })
            }
        });
        Body::from_stream(parts.try_flatten())
    }
}

/// A part of a body.
enum Piece {
    Text(Bytes),
    /// The file from one offset to another.
    File(u64, u64),
}

fn content_range(start: u64, end: u64, size: u64) -> String {
    format!("bytes {start}-{}/{size}", end.saturating_sub(1))
}

/// The body of several ranges, and its length.
fn multipart(
    ranges: &[(u64, u64)],
    boundary: &str,
    media_type: &str,
    size: u64,
) -> (Vec<Piece>, u64) {
    let mut pieces = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut end_of_last = "";
    for (start, end) in ranges {
        let range = content_range(*start, *end, size);
        let head = format!(
            "{end_of_last}--{boundary}\r\nContent-Type: {media_type}\r\nContent-Range: {range}\r\n\r\n"
        );
        pieces.push(Piece::Text(head.into()));
        pieces.push(Piece::File(*start, *end));
        end_of_last = "\r\n";
    }
    pieces.push(Piece::Text(format!("{end_of_last}--{boundary}--").into()));
    let length = pieces.iter().map(|piece| match piece {
        Piece::Text(text) => text.len() as u64,
        Piece::File(start, end) => end - start,
    });
    let length = length.sum();
    (pieces, length)
}

fn answer(status: StatusCode, headers: Vec<(HeaderName, String)>, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    for (name, value) in headers {
        // Every value is ASCII without control characters.
        if let Ok(value) = HeaderValue::try_from(value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

fn refuse(error: RangeError, size: u64) -> Response {
    let text = (CONTENT_TYPE, "text/plain; charset=utf-8".to_owned());
    match error {
        RangeError::Malformed(message) => {
            answer(StatusCode::BAD_REQUEST, vec![text], Body::from(message))
        }
        RangeError::Unsatisfiable => answer(
            StatusCode::RANGE_NOT_SATISFIABLE,
            vec![text, (CONTENT_RANGE, format!("bytes */{size}"))],
            Body::empty(),
        ),
    }
}
