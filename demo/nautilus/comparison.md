# Who has the keyboard?

Nautilus design comparison • 29 December 2026 UTC • Public product documentation and the uTerm development branch. The links describe specific behavior. A blank or different feature emphasis does not establish that a product lacks a capability.

| Product and source | Unit of work | How it distinguishes sessions, people or state | What to borrow for Nautilus |
|---|---|---|---|
| [Herdr](https://herdr.dev/tui/docs/agents/) | Agent in a terminal pane | Agent activity rolls up to tabs and workspaces. A jump takes you to the pane that needs attention. Prompt detection can miss unfamiliar states. | Show “Needs review” beside an agent name and offer a jump. Keep unknown distinct from done. |
| [Agent of Empires](https://www.agent-of-empires.com/) | Coding session and worktree | A terminal interface and web dashboard expose running, waiting and idle work across projects. | Add project and branch to an expanded source inspector. Two agents may share a repo but work in different trees. |
| [Agent Deck](https://github.com/asheshgoplani/agent-deck/blob/main/docs/guide/sessions.md) | Named agent session | Hierarchical groups organize persistent work. Quick sessions can show the current task in place of a fixed name. | Keep a stable short code while a task subtitle changes. |
| [cmux](https://cmux.com/docs/notifications) | Workspace and pane | An unread badge and notification panel route the operator back to the workspace. A pane can flash when selected from a notification. | Put a count on the group and a brief mark on the destination. Never use a flashing border as a permanent identity. |
| [tmux](https://man.openbsd.org/tmux.1) | Window and pane | Named panes, different border styles and active-pane markers make keyboard navigation visible. | Show a pane number for navigation and a separate source code for identity. |
| [WezTerm](https://wezterm.org/config/appearance.html) | Active and inactive panes | Inactive panes can be dimmed and desaturated. | Offer optional focus dimming. Preserve source pixels in the default VNC and color-test views. |
| [Zellij](https://zellij.dev/news/multiplayer-sessions/) | Multiple people in one terminal session | Distinct colored cursors show collaborators focused on different panes and tabs. | Pair a cursor color with a person’s initials when participant events are available. Never infer control from cursor movement. |
| [Warp](https://docs.warp.dev/agents/local-agents/session-sharing/) | Shared agent session | The host grants viewing or interaction across devices. Edit access allows collaborators to send prompts and commands. | Show the current viewer’s permission separately from the identity of the agent running a task. |
| [VS Code Live Share](https://learn.microsoft.com/en-us/visualstudio/liveshare/use/share-server-visual-studio-code) | Shared terminal | The host explicitly chooses read-only or read/write sharing. | State the permission before a participant joins, then keep it visible above the prompt. |
| [Teleport](https://goteleport.com/docs/zero-trust-access/authentication/joining-sessions/) | Joined SSH or Kubernetes session | Peer, moderator and observer participation modes distinguish what a person may do. | Label the role in words. A moderator and a person currently typing are different concepts. |
| [Apache Guacamole](https://guacamole.apache.org/doc/gug/using-guacamole.html) | Tiled remote connections | A blue title and border show keyboard focus. Explicit selection can also target several connections. | Keep focus independent of source color. Show the destination count before sending input to a group. |
| [Kasm Workspaces](https://www.kasmweb.com/docs/develop/guide/session_sharing.html) | Shared browser desktop | A participant interface exposes who is watching. Settings govern whether guests can also use the mouse and keyboard. | Show a roster of people alongside the number of views. Pane count alone cannot tell you how many people joined. |
| [uTerm Nautilus](https://uterm.io/features/graphical/#panels) | Terminal worker or VNC target, possibly repeated | The recorded example shows three desktops in ten panes. The development change gives each view a number and each source a reusable code, name and colored rail. | Add server-confirmed participant, lease and agent activity data as separate fields. The current panel label only identifies a source and connection. |

## A pane is not a person

- **View** — #7 is a local pane. Splitting it creates another view.
- **Source** — V2 is a VNC target on a worker. T3 is a terminal worker. Repeated views keep the same identifier and rail within the page.
- **Participant** — show the server-confirmed display name and role when known. Count distinct participants separately from views.
- **Input** — show keyboard focus with a neutral outline. Show exclusive control, shared input or read-only access only from authoritative session state.
- **Attention** — show a separate request for review. Do not repurpose the connection indicator. Connected says nothing about who can type.

Proposed expanded label: “#7 · V2 · build host · Sam watching · Lee controls · 18 s left”. For a tiny pane, retain “#7 · V2” and disclose the rest on focus. The participant and lease example is illustrative.

## What I would implement next

1. Show the same source marker in the pane, switcher and recording timeline. In the switcher, group repeated views by source.
2. Add an explicit “You can type” or “Watching” label when permission and ownership are both known. During a reconnect show “Checking control”.
3. Add a persistent review queue with one jump per waiting agent. Acknowledge the request without granting control.
4. Test whether a new viewer can identify the three distinct desktops among ten panes, find the active keyboard destination and explain a handoff without relying on color.
