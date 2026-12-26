//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Gui;

namespace Provide.Uterm.Hub;

/// <summary>Raised when a worker id is not registered.</summary>
public sealed class WorkerNotFoundException : Exception
{
    public string WorkerId { get; }

    public WorkerNotFoundException(string workerId)
        : base($"worker not found: \"{workerId}\"")
    {
        WorkerId = workerId;
    }
}

/// <summary>In-memory registry of attached workers keyed by worker id.</summary>
public sealed class WorkerRegistry
{
    private readonly object _gate = new();
    private readonly Dictionary<string, WorkerTermState> _workers = new();
    private readonly HashSet<SessionWatch> _watches = [];

    public WorkerTermState? Get(string workerId)
    {
        lock (_gate)
        {
            return _workers.TryGetValue(workerId, out var st) ? st : null;
        }
    }

    public WorkerTermState Require(string workerId)
    {
        lock (_gate)
        {
            if (!_workers.TryGetValue(workerId, out var st))
            {
                throw new WorkerNotFoundException(workerId);
            }

            return st;
        }
    }

    public void Put(string workerId, WorkerTermState state)
    {
        lock (_gate) _workers[workerId] = state;
    }

    public WorkerTermState SetDefault(string workerId, WorkerTermState state)
    {
        lock (_gate)
        {
            if (_workers.TryGetValue(workerId, out var existing))
            {
                return existing;
            }

            _workers[workerId] = state;
            return state;
        }
    }

    /// <summary>Remove the state of a worker, and close its console.</summary>
    public WorkerTermState? Pop(string workerId)
    {
        lock (_gate)
        {
            if (_workers.Remove(workerId, out var st)) CloseConsole(st);
            return st;
        }
    }

    public bool Discard(string workerId) => Pop(workerId) is not null;

    /// <summary>Somebody at a console of a session, who wants to know when the session ends.</summary>
    public sealed class SessionWatch : IDisposable
    {
        private readonly WorkerRegistry _registry;
        private readonly CancellationTokenSource _ended = new();

        internal SessionWatch(WorkerRegistry registry, string workerId)
        {
            _registry = registry;
            WorkerId = workerId;
        }

        internal string WorkerId { get; }

        /// <summary>Whether the session is over. Set in the same moment in which its console is taken away.</summary>
        internal bool Over { get; set; }

        /// <summary>Cancelled when the session has ended.</summary>
        public CancellationToken Ended => _ended.Token;

        internal void End() => _ended.Cancel();

        public void Dispose()
        {
            lock (_registry._gate) _registry._watches.Remove(this);
        }
    }

    /// <summary>Watch for the end of a session until the watch is disposed.</summary>
    public SessionWatch WatchSession(string workerId)
    {
        var watch = new SessionWatch(this, workerId);
        lock (_gate) _watches.Add(watch);
        return watch;
    }

    /// <summary>
    /// Close the consoles of a session that is no more. The state stays for as long as
    /// somebody is at the terminal, and the next session under the id takes it over;
    /// the console it must not take over.
    /// </summary>
    public void EndSession(string workerId)
    {
        List<SessionWatch> watches;
        lock (_gate)
        {
            if (_workers.TryGetValue(workerId, out var st)) CloseConsole(st);
            watches = _watches.Where(watch => watch.WorkerId == workerId).ToList();
            foreach (var watch in watches) watch.Over = true;
        }

        foreach (var watch in watches) watch.End();
    }

    /// <summary>
    /// Put a console at a session's disposal, in the place of the one before. False, and
    /// the console is closed, if the session has ended in the meantime.
    /// </summary>
    public bool Attach(SessionWatch watch, IGraphicalSession console)
    {
        lock (_gate)
        {
            if (watch.Over)
            {
                Close(console);
                return false;
            }

            var st = SetDefault(watch.WorkerId, new WorkerTermState());
            CloseConsole(st);
            st.GraphicalSession = console;
            return true;
        }
    }

    private static void CloseConsole(WorkerTermState st)
    {
        if (st.GraphicalSession is { } console) Close(console);
        st.GraphicalSession = null;
    }

    // Not waited for: closing never fails, and whatever the console does, the server goes on.
    private static void Close(IGraphicalSession console) => _ = (console as IAsyncDisposable)?.DisposeAsync().AsTask();

    public bool Contains(string workerId)
    {
        lock (_gate) return _workers.ContainsKey(workerId);
    }

    public IReadOnlyList<WorkerTermState> All()
    {
        lock (_gate) return _workers.Values.ToList();
    }

    public IReadOnlyList<string> Keys()
    {
        lock (_gate)
        {
            var keys = _workers.Keys.ToList();
            keys.Sort(StringComparer.Ordinal);
            return keys;
        }
    }

    public int Count
    {
        get { lock (_gate) return _workers.Count; }
    }
}
