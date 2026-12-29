#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The synthetic account and file ownership fixtures need an isolated Linux
# filesystem. Send only the built test output. No mounts or host account data.
set -euo pipefail
output=$(mktemp -d)
trap 'rm -rf "$output"' EXIT
# Publish includes the coverlet adapter alongside the compiled tests.
dotnet publish tests/Provide.Uterm.Tests --no-build -c "${1:-Release}" -o "$output"
test -f "$output/Provide.Uterm.Tests.dll"
mkdir -p coverage-out/isolated
tar -C "$output" -cf - . |
    docker run --rm -i --network none --cap-drop ALL --security-opt no-new-privileges \
        --pids-limit 256 --memory 2g --memory-swap 2g --read-only --tmpfs /tmp:rw,exec,size=1g,mode=1777 \
        --workdir /tmp \
        mcr.microsoft.com/dotnet/sdk:10.0 bash -euc '
            mkdir suite
            cd suite
            tar --no-same-owner -xf -
            env -i HOME=/tmp XDG_CACHE_HOME=/tmp/cache XDG_CONFIG_HOME=/tmp/config UTERM_DEV_TOKEN_PATH=/tmp/token \
                PATH="$PATH" UTERM_ISOLATED_NSS=1 DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 \
                DOTNET_GENERATE_ASPNET_CERTIFICATE=false timeout 180 dotnet test Provide.Uterm.Tests.dll --test-adapter-path . \
                --filter "FullyQualifiedName~SessionPtyAccountTests.A_missing_Linux_name|FullyQualifiedName~CaptureNotifyTests|FullyQualifiedName~CaptureAdoptTests" \
                --collect:"XPlat Code Coverage" --results-directory /tmp/reports \
                -- DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Include="[Provide.Uterm]*" \
                DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.ExcludeAssembliesWithoutSources=None \
                DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.ExcludeByFile="**/UnicodeNormTables.cs;**/UnicodeWidthTables.cs;**/CharsetTables.cs" \
                xUnit.ParallelizeAssembly=false xUnit.ParallelizeTestCollections=false xUnit.MaxParallelThreads=1 >&2
            cat /tmp/reports/*/coverage.cobertura.xml
        ' >coverage-out/isolated/coverage.cobertura.xml
