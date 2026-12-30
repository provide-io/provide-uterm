//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Manager;
using Provide.Telemetry;

var settings = ProvideTelemetry.SetupTelemetry();
try
{
    return ManagerHost.Run(args, level =>
    {
        settings.Logging.ModuleLevels["provide.uterm.manager"] = level;
        ProvideTelemetry.UpdateRuntimeConfig(new RuntimeOverrides { ModuleLevels = settings.Logging.ModuleLevels });
    });
}
finally
{
    ProvideTelemetry.ShutdownTelemetry();
}
