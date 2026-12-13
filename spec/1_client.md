# Client

A client starts, watches and steers sessions. It owns no session state and talks only to the dispatcher. Apart from a harness client, it is only a view.

Each client signs in as one operator. A message client is linked to the operator's account on its message service, and its channel adapter acts only on messages from that account. A client acts with its operator's authority until its sign-in expires or is revoked. Revoking an operator, a device, or a message link makes the dispatcher end every session it started, closing all session and sandbox identities within one minute and opening no new ones.

A person decides access requests in the [access broker's operator interface](6_capabilities.md#access-requests), which is not a client.

## Kinds

| Kind | Gets | Examples |
|---|---|---|
| Terminal | The full TUI of a hosted harness, in a named pane, through the dispatcher's tunnel. | `ap`, Herdr, tmux |
| Message | Text in, text out, notifications. A channel adapter in the dispatcher maps a thread to a session. | Slack, Telegram, phone apps |
| GUI | Structured events, from each harness's harness adapter. | T3 Code, BB, Paseo |
| Harness | Runs the session's harness itself, on the operator's machine, optionally with a sandbox from the plane. | `ap claude` or `ap pi` on a laptop |
| API | The session API, with no person at the keyboard. | A scheduler, a CI job, a Fabro workflow |

An API client acts for the operator it signs in as, so a session it starts records that operator as who started it. Starting sessions on a schedule or an event, chaining them, and acting on their results is the API client's job, not the plane's.

## Support

The session API is the contract. Clients will almost always use only part of it, and we support many at once:

- A harness is supported when it has a harness adapter. Only a supported harness can run a session, hosted or client-run.
- Every kind of client can start, list, inspect and end sessions, and read transcripts.
- Only terminal clients attach to a hosted harness's pane. Only GUI clients get structured events. Only message and GUI clients get notifications.
- A harness client runs the harness, so it gets what that harness's own interface gives it, and the plane gives it the session's identity, the permitted gateways and a sandbox endpoint only when configured.

Some clients may only access a single project. Where possible, we expose multiple projects to a client in their native format. A client needs no list of projects: it can start a session by naming a repository, and the dispatcher [finds or creates its project](2_dispatcher.md#launching-by-repository).

## Harness client ergonomics

An operator starts a client-run session on their laptop with `ap <harness>` (such as `ap claude` or `ap pi`) with zero required flags.

Inside a git checkout, `ap <harness>` infers the repository from `git remote`, submits a signed client-run launch to the dispatcher, resolves the project and default template via project rules, and attaches or omits a remote sandbox automatically based on the resolved template.

`ap <harness>` forwards prompts, native flags, and `--continue` (to resume the last client-run session for that project), preserving stdin, stdout, stderr, and exit status so operators can trivially alias or wrap `ap <harness>` in their own shell.

Outside a git checkout, `ap <harness>` launches a client-run session bound to the declared `scratch` project and compartment, and `ap <harness> owner/repo` targets a repository directly without requiring `--github`.

### Local `.agent-plane` defaults

`ap` reads a trusted `.agent-plane` file in `$PWD` or an ancestor directory for default launch hints (`plane`, `project`, `template`, `harness`, `model`, `harness_placement`), enabling bare `ap` in a directory.

`plane` resolves only against named planes pre-registered in the operator's local config. `ap` refuses any untrusted or modified `.agent-plane` file until the operator explicitly runs `ap trust`, and never allows `.agent-plane` to specify an arbitrary dispatcher URL, execute host commands, or widen grants beyond the template catalog.

## GUI clients

A GUI client (such as T3 Code, BB, or Paseo) connects to the dispatcher through the session API to launch, stream, cancel, and resume hosted sessions across all supported harnesses (`pi`, `claude`, `codex`, `agy`).

- **Streaming, cancellation, and resume:** Invocations stream incremental assistant text, tool calls, tool results, and thread title updates from the harness adapter; stopping an invocation cancels it cleanly without breaking the session; reconnecting or sending a follow-up to a suspended session reattaches to the existing session, opens fresh identities in the access broker, and wakes the harness and sandbox transparently.
- **Attachments and usage:** Image attachments are forwarded to the harness and model gateway, and per-session token and cost usage is readable from the dispatcher.
- **In-place cross-harness handoff:** Handing off a session from one harness to another stops the previous harness, closes its session identity (refused within one minute), validates `allowed_harnesses` and the project's inference policy for the target harness, opens a fresh session identity on the same session, and attaches the new harness (seeded with handoff context) to the same session's existing sandbox endpoint—preserving uncommitted workspace state without ever mounting a sandbox disk across sessions.
- **Context forking:** Forking a session starts a new session in the same compartment seeded with the forked context, with an isolated sandbox and transcript and zero inherited grants or temporary approvals.
- **Up-front model validation:** The dispatcher validates `(harness, model, thinking_level)` up front and rejects invalid combinations cleanly without leaving a session stuck in a failed state.
