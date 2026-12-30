//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// A real child for supervision tests, including platforms without a shell.
if (args is not [var mode, "--config", _, "--agent-id", _]) return 64;
if (mode == "idle")
{
    await Task.Delay(TimeSpan.FromMinutes(2));
    return 0;
}
return int.Parse(mode, System.Globalization.CultureInfo.InvariantCulture);
