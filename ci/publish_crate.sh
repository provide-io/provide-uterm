#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Publish the Rust port to crates.io, in two steps that run in two jobs.
#
# Usage: ci/publish_crate.sh package    build the crate as a user would get it
#        ci/publish_crate.sh publish    upload it
#
# Both refuse to go on unless RELEASE_TAG is exactly v<VERSION>. There is no
# exception for an empty tag: crates.io has no way to take a version back, and
# a tag that merely starts with "v" is not a release of anything.
#
# Packaging compiles the crate, which runs its dependencies' build scripts, so
# it gets no credential. Publishing gets one and compiles nothing (--no-verify).
# CARGO_REGISTRY_TOKEN is not a stored secret: it is the short-lived token that
# the workflow's OIDC identity is exchanged for.
set -euo pipefail

cd "$(dirname "$0")/../packages/provide-uterm-rust"

crate="provide-uterm"
version="$(tr -d '[:space:]' < VERSION)"

summary() { [ -n "${GITHUB_STEP_SUMMARY:-}" ] && printf '%s\n' "$1" >> "${GITHUB_STEP_SUMMARY}"; printf '%s\n' "$1"; }

# VERSION and Cargo.toml agree: scripts/check_version_consistency.py holds them
# to it, and cargo reads the latter.
if [ "${RELEASE_TAG:-}" != "v${version}" ]; then
  echo "::error::release tag '${RELEASE_TAG:-}' does not match the crate version v${version}" >&2
  exit 1
fi

case "${1:-}" in
  package)
    cargo publish --dry-run --locked
    summary "### crates.io: \`${crate}@${version}\` packages and builds"
    ;;
  publish)
    if [ -z "${CARGO_REGISTRY_TOKEN:-}" ]; then
      echo "::error::no crates.io token was minted" >&2
      exit 1
    fi
    # A re-run must not die on a version the registry already has, for the same
    # reason skip-existing is on the PyPI steps.
    if cargo info --registry crates-io "${crate}@${version}" >/dev/null 2>&1; then
      summary "### crates.io: \`${crate}@${version}\` was already published"
      exit 0
    fi
    cargo publish --locked --no-verify
    summary "### crates.io: published \`${crate}@${version}\`"
    ;;
  *)
    echo "usage: $0 package|publish" >&2
    exit 2
    ;;
esac
