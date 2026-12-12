# Client

A client starts, watches and steers sessions. It owns no session state and talks only to the dispatcher. Apart from a harness client, it is only a view.

Each client signs in as one operator. A message client is linked to the operator's account on its message service, and its channel adapter acts only on messages from that account. A client acts with its operator's authority until its sign-in expires or is revoked. Revoking an operator, a device, or a message link makes the dispatcher end every session it started, closing their identities within one minute and opening no new ones.

A person decides access requests in the [access broker's operator interface](6_capabilities.md#access-requests), which is not a client.

## Kinds

| Kind | Gets | Examples |
|---|---|---|
| Terminal | The full TUI of a hosted harness, in a named pane, through the dispatcher's tunnel. | Herdr, tmux |
| Message | Text in, text out, notifications. A channel adapter in the dispatcher maps a thread to a session. | Slack, Telegram, some phone apps |
| GUI | Structured events, from each harness's harness adapter. | BB, T3 Code, Paseo |
| Harness | Runs the session's harness itself, on the operator's machine, optionally with a sandbox from the plane. | Claude Code or Pi on a laptop |
| API | The session API, with no person at the keyboard. | A scheduler, a CI job, a Fabro workflow |

An API client acts for the operator it signs in as, so a session it starts records that operator as who started it. Starting sessions on a schedule or an event, chaining them, and acting on their results is the API client's job, not the plane's.

## Support

The session API is the contract. Clients will almost always use only part of it, and we support many at once:

- A harness is supported when it has a harness adapter. Only a supported harness can run a session, hosted or client-run.
- Every kind of client can start, list, inspect and end sessions, and read transcripts.
- Only terminal clients attach to a hosted harness's pane. Only GUI clients get structured events. Only message and GUI clients get notifications.
- A harness client runs the harness, so it gets what that harness's own interface gives it, and the plane gives it the session's identity, the permitted gateways and a sandbox endpoint only when configured.

Some clients may only access a single project. Where possible, we expose multiple projects to a client in their native format. A client needs no list of projects: it can start a session by naming a repository, and the dispatcher [finds or creates its project](2_dispatcher.md#launching-by-repository).

<!-- diagram: client -->
```mermaid
erDiagram
    direction LR
    DISPATCHER_LAYER["Dispatcher layer"]
    HARNESS_LAYER["Harness layer"]
    CAPABILITIES_LAYER["Capabilities layer"]
    CLIENT }o--o{ DISPATCHER_LAYER : "watches / steers session via attach handle"
    CLIENT |o--o{ DISPATCHER_LAYER : "sends invocation / receives result"
    CLIENT |o--o| HARNESS_LAYER : "runs harnesses on harness host if a harness client"
    OPERATOR ||--o{ CLIENT : "signs in through"
    OPERATOR }o--o{ CAPABILITIES_LAYER : "decides access request"
    CLIENT { string kind "terminal, message, GUI, harness, API" }
    classDef own fill:#fde2e4
    class CLIENT,OPERATOR own
    classDef dispatcherLayer fill:#dbeafe,stroke:#333,stroke-width:3px
    class DISPATCHER_LAYER dispatcherLayer
    classDef harnessLayer fill:#ede9fe,stroke:#333,stroke-width:3px
    class HARNESS_LAYER harnessLayer
    classDef capabilitiesLayer fill:#fef3c7,stroke:#333,stroke-width:3px
    class CAPABILITIES_LAYER capabilitiesLayer
```
<!-- /diagram -->
