//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;

namespace Provide.Uterm.Platform;

/// <summary>
/// The "run until told to stop" wait shared by <c>uterm</c> and
/// <c>uterm-manager</c>. Subscription goes through seams (defaulting to
/// <see cref="Console.CancelKeyPress"/> and SIGTERM) so a test can deliver the
/// keypress or the signal itself instead of signalling the test host.
/// </summary>
internal static class ConsoleCancel
{
    internal static Action<ConsoleCancelEventHandler> Subscribe { get; set; } =
        static handler => Console.CancelKeyPress += handler;

    internal static Action<ConsoleCancelEventHandler> Unsubscribe { get; set; } =
        static handler => Console.CancelKeyPress -= handler;

    internal static Func<Action<PosixSignalContext>, IDisposable> OnTerminate { get; set; } =
        static handler => PosixSignalRegistration.Create(PosixSignal.SIGTERM, handler);

    /// <summary>
    /// Block until Ctrl-C, or SIGTERM: what a container or service manager sends.
    /// The web host consumes SIGTERM too, so without a wait for it here nothing
    /// ends the process and it is killed instead of stopped. Either is consumed
    /// (<c>Cancel = true</c>) so the caller, not the runtime, decides how the
    /// process ends.
    /// </summary>
    internal static void WaitForStop()
    {
        var pressed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        ConsoleCancelEventHandler handler = (_, e) =>
        {
            e.Cancel = true;
            pressed.TrySetResult();
        };
        using var terminate = OnTerminate(signal =>
        {
            signal.Cancel = true;
            pressed.TrySetResult();
        });
        Subscribe(handler);
        try
        {
            pressed.Task.GetAwaiter().GetResult();
        }
        finally
        {
            Unsubscribe(handler);
        }
    }
}
