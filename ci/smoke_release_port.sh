#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Exercise one distribution in a temporary consumer before release publication.
# Usage: bash ci/smoke_release_port.sh rust|go|csharp|typescript
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/uterm-port.XXXXXXXX")"
trap 'rm -rf "${work:?}"' EXIT
version="$(cat "$root/VERSION")"
mkdir "$work/bin" "$work/home"
cd "$work"

# Only files tracked in the candidate may contribute to a source install.
copy_source() {
    git -C "$root" ls-files -z -- "$@" | tar -C "$root" -cf - --null -T - | tar -xf -
}

# Test with no developer settings, source import paths or service credentials.
probe() {
    env -i PATH="$PATH" HOME="$work/home" TMPDIR="$work" USER=uterm-test LOGNAME=uterm-test \
        XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache" UTERM_DEV_TOKEN_PATH="$work/home/token" \
        DOTNET_ROLL_FORWARD="${DOTNET_ROLL_FORWARD:-Minor}" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 \
        LANG=C.UTF-8 timeout 45 "$@"
}

case "${1:-}" in
    rust)
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
        cargo package --locked --manifest-path "$root/packages/provide-uterm-rust/Cargo.toml"
        # Consume the actual archive. No workspace paths or sibling crates.
        tar -xzf "$CARGO_TARGET_DIR/package/provide-uterm-$version.crate"
        pkg="provide-uterm-$version"
        cargo install --locked --debug --root "$work" --path "$pkg"
        mkdir src
        cat >Cargo.toml <<TOML
[package]
name = "uterm-consumer"
version = "0.0.0"
edition = "2021"

[dependencies]
provide-uterm = { path = "$pkg", version = "=$version" }
TOML
        cp -f "$pkg/Cargo.lock" Cargo.lock
        echo 'fn main() { println!("{}", provide_uterm::VERSION); }' >src/main.rs
        cargo build --offline
        test "$(probe "$CARGO_TARGET_DIR/debug/uterm-consumer")" = "$version"
        cli=("$work/bin/uterm")
        ;;
    go)
        copy_source packages/provide-uterm-go
        module="$work/packages/provide-uterm-go"
        export GOWORK=off GOBIN="$work/bin"
        (
            cd "$module"
            go mod download
            go mod verify
            go install -mod=readonly ./cmd/uterm ./cmd/uterm-mcp ./cmd/uterm-manager ./cmd/uterm-live-driver
        )
        # A distinct module must be able to import the SDK by its public path.
        name="$(cd "$module" && go list -m)"
        go mod init example.org/uterm-consumer
        go mod edit -require="$name@v$version" -replace="$name=$module"
        cat >main.go <<GO
package main
import ("fmt"; uterm "$name")
func main() { fmt.Println(uterm.Version) }
GO
        go build -mod=mod -o "$work/bin/consumer" .
        test "$(probe "$work/bin/consumer")" = "$version"
        cli=("$work/bin/uterm")
        ;;
    csharp)
        copy_source packages/provide-uterm-csharp
        port="$work/packages/provide-uterm-csharp"
        dotnet pack "$port/src/Provide.Uterm" -c Release -o "$work/feed"
        # The SDK can satisfy references from shared frameworks while packing.
        # A clean consumer may need additional transitive packages from NuGet.
        # Exact mappings take priority over the wildcard, so the candidate
        # itself can only come from the local feed.
        cat >"$work/NuGet.Config" <<'XML'
<configuration>
  <packageSources>
    <clear />
    <add key="candidate" value="./feed" />
    <add key="nuget.org" value="https://api.nuget.org/v3/index.json" />
  </packageSources>
  <packageSourceMapping>
    <packageSource key="candidate"><package pattern="Provide.Uterm" /></packageSource>
    <packageSource key="nuget.org"><package pattern="*" /></packageSource>
  </packageSourceMapping>
</configuration>
XML
        for project in Uterm Uterm.Manager; do
            mkdir "$project"
            cp -f "$port/cmd/$project/Program.cs" "$project/Program.cs"
            cat >"$project/$project.csproj" <<XML
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include="Provide.Uterm" Version="[$version]" />
  </ItemGroup>
</Project>
XML
            dotnet restore "$project" --packages "$work/installed" --configfile "$work/NuGet.Config"
            dotnet build "$project" -c Release --no-restore
        done
        cmp "feed/Provide.Uterm.$version.nupkg" "installed/provide.uterm/$version/provide.uterm.$version.nupkg"
        probe dotnet Uterm.Manager/bin/Release/net10.0/Uterm.Manager.dll --help >/dev/null
        cli=(dotnet "$work/Uterm/bin/Release/net10.0/Uterm.dll")
        ;;
    typescript)
        # These are private npm workspaces. Test the real workspace launcher,
        # emitted ESM package and the clean, non-symlink browser consumer.
        copy_source package.json package-lock.json packages/provide-uterm-ts \
            packages/provide-uterm-frontend packages/provide-uterm-app tests/fixtures/browser-consumer
        npm ci --ignore-scripts
        npm run build --workspace=packages/provide-uterm-ts
        npm run smoke:dist --workspace=packages/provide-uterm-ts
        npm run test:browser-consumer
        cli=("$work/node_modules/.bin/uterm-ts")
        ;;
    *)
        echo 'usage: bash ci/smoke_release_port.sh rust|go|csharp|typescript' >&2
        exit 2
        ;;
esac

mkdir consumer
cd consumer
if [[ $1 == rust || $1 == go ]]; then
    for tool in uterm-mcp uterm-manager uterm-live-driver; do
        probe "$work/bin/$tool" --help >/dev/null
    done
fi
probe "${cli[@]}" --help >/dev/null
probe "${cli[@]}" doctor --port 0 --json | python3 -IB "$root/ci/check_doctor_report.py"
