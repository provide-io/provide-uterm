//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;

namespace Provide.Uterm.Tests.Hub;

internal static class StartedBrowsers
{
    /// <summary>
    /// Wait until every browser is shown what is sent to all. The hub starts to only after
    /// the last message of its greeting, so a test that has read that one may still be too
    /// early: terminal output is not kept for a browser that is being greeted.
    /// </summary>
    public static async Task BrowsersStartedAsync(this TermHub hub)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (true)
        {
            lock (hub.SharedLock)
            {
                if (hub.StartupPendingBrowsers.Count == 0) return;
            }

            await Task.Delay(5, limit.Token);
        }
    }
}
