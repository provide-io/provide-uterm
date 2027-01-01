//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Worker;

static void Emit(object item) => Console.WriteLine(JsonSerializer.Serialize(item));

var worker = new PersistentWorker("outside", args[0], args[1..]);
worker.AttachmentChanged += attached => Emit(new { @event = "attach", attached });
var lifetime = worker.RunAsync();
try
{
    await worker.Ready;
    using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(10));
    while (!worker.Snapshot().Screen.Contains("READY", StringComparison.Ordinal))
    {
        if (lifetime.IsCompleted) throw new IOException("test program exited before READY");
        await Task.Delay(10, deadline.Token);
    }
    Emit(new { @event = "ready" });
    while (!lifetime.IsCompleted)
    {
        var command = Task.Run(Console.ReadLine);
        if (await Task.WhenAny(command, lifetime) == lifetime) break;
        var line = await command;
        if (line is null) break;
        switch (line)
        {
            case "snapshot":
                var snapshot = worker.Snapshot();
                Emit(new
                {
                    @event = "snapshot", screen = snapshot.Screen,
                    cursor = new { x = snapshot.Cursor.X, y = snapshot.Cursor.Y },
                    cols = snapshot.Cols, rows = snapshot.Rows, screen_hash = snapshot.ScreenHash,
                });
                break;
            case "send":
                await worker.SendAsync("H");
                break;
            case "prompt":
                var key = await worker.PromptAsync("Choose?", TimeSpan.FromSeconds(10));
                Emit(new { @event = "key", key });
                break;
            case "stop":
                await worker.SendAsync("Q");
                await lifetime;
                break;
        }
    }
}
finally
{
    await worker.ShutdownAsync();
    await lifetime;
}
Emit(new { @event = "exit", code = worker.ExitCode ?? -1 });
