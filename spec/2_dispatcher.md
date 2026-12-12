# Dispatcher

The dispatcher is the one network entry point and the one source of truth about sessions and sandboxes.

It owns:

- The session and sandbox registry: every session and sandbox, its state, harness and where it runs, project, repositories, sandbox runtime, compute surface, cost/usage, and what started it: an operator and their client, or another session.
- The session API: start, list, inspect, send an invocation, read the transcript, get an attach handle, suspend, archive, end. A harness client starts a client-run session through the same API and gets back the session's identity and any configured sandbox endpoint instead of an attach handle. A client may also start, list, inspect, and cancel standalone sandboxes in a project without starting a session or harness, and ask for a new [snapshot](3_provisioner.md#snapshots) of a project.
- The project list. Each project belongs to one compartment, carries its own repositories, inference policy, default template, setup and resume scripts, and the template its snapshots are built with, and tracks its associated sessions and sandboxes. A project is declared in the template catalog or created from a [project rule](#launching-by-repository).
- The template catalog (a stand-alone Git repository). A template may be reusable across projects—scoping its workspace and grants to the launch's project and repositories—or pinned to specific projects or compartments. Templates are validated by a set of plane-wide rules (e.g. every model in a template's model set must be one the model gateway serves, and its default model must be in its model set).
- Notifications out: finished, needs input, needs approval, failed—for invocations and for sandbox commands. Goes to clients that support them, or to the session that requested a sandbox.
- The state of its sessions' access requests, as the access broker reports them. An invocation waiting on one is in needs approval.
- Tunnels and adapts clients to send and receive results of invocations to their harnesses.
- Session and sandbox identities. The dispatcher is the only component that knows which session or sandbox is about to start, so at launch it forwards the authenticated launch and policy reference to the [access broker](6_capabilities.md#who-grants), which verifies them, opens only the required identities and issues their grants. For an additional or standalone sandbox, it opens a separate sandbox identity with the template's sandbox grants (or a narrower subset). It closes each sandbox's identity when that sandbox suspends, ends, or fails to start, and closes the session's identity and all of its sandboxes' identities when the session suspends, ends, or fails to launch. When a harness or sandbox wakes or is replaced, it opens a new identity only after the access broker confirms the old one is closed.
- Intercom state and discovery, similar to `pi-intercom`.

It requests [capability operations](6_capabilities.md#capability-providers) through the broker, records their results and coordinates cleanup. It never hands a provider a whole launch. When a terminal client asks to attach, it returns an attach handle and tunnels the connection to that one pane. No client reaches a harness host any other way.

## Launching by repository

A client starts a session with as little as a repository and a prompt. The dispatcher resolves the rest:

1. **Project.** A declared project that holds the repository. Otherwise, the first project rule in the template catalog that matches the repository's owner and, if the rule names one, its visibility. The dispatcher creates a project from that rule, in the rule's compartment, with the rule's inference policy and default template, and keeps it in the project list. A repository that matches no rule is refused, so a repository never reaches a compartment that an operator did not choose for it.
2. **Template.** The launch's template if it names one, otherwise the project's default template. The usual rules still apply: the template must be allowed in the project's compartment.

3. **Model and route (session launches only).** The dispatcher uses the project's `inference_policy` unless it is `unrestricted`, in which case it uses the template's policy. An omitted policy defaults to `unrestricted`. The selected model (including the default) must belong to the template's model set, and its route must accept the effective policy. A route that lists `inference_policies` accepts only those policies; a missing or empty list imposes no restriction. The dispatcher refuses the launch if either check fails.

A project is declared only when a rule's defaults are not enough, such as for several repositories, its own scripts, or a pinned template.

With the corresponding toolkit and grant, a session can reach the dispatcher as an MCP tool (through the capabilities layer, not directly), to schedule a follow-up session. A follow-up session gets its own template's grants and new identities, in the scheduling session's compartment, and records the same operator as who started it. It inherits no grants from the session that scheduled it and cannot override its template's grants. The same holds for anything a session asks of another over the intercom.

The sandbox compute tool is a separate capability, not a dispatcher tool. An additional sandbox requires a [compute lease](6_capabilities.md#leases) against the requesting session's grant, gets its own sandbox identity in the same compartment with the template's sandbox grants or a narrower subset, and checks out its code via Git. The dispatcher reports completion or failure to the requesting session.

<!-- diagram: dispatcher -->
```mermaid
erDiagram
    direction LR
    CLIENT_LAYER["Client layer"]
    SANDBOX_LAYER["Sandbox layer"]
    CAPABILITIES_LAYER["Capabilities layer"]
    HARNESS_LAYER["Harness layer"]
    PROVISIONER_LAYER["Provisioner layer"]
    CLIENT_LAYER }o--o{ SESSION : "client watches / steers via attach handle"
    CLIENT_LAYER |o--o{ INVOCATION : "client sends / receives result"
    COMPARTMENT ||--|{ PROJECT : "groups"
    PROJECT ||--o{ SESSION : "contains"
    PROJECT ||--o{ SANDBOX_LAYER : "contains sandbox"
    PROJECT }o--o{ TEMPLATE : "uses"
    PROJECT ||--o| INTERCOM : "scopes"
    PROJECT_RULE }o--|| COMPARTMENT : "maps repositories to"
    PROJECT_RULE |o--o{ PROJECT : "creates"
    LAUNCH }o--|| PROJECT : "targets"
    LAUNCH }o--|| TEMPLATE : "built from"
    LAUNCH ||--o| SESSION : "starts for a prompt"
    LAUNCH |o--o| SANDBOX_LAYER : "starts sandbox without a session"
    SESSION ||--o{ INVOCATION : "contains"
    SESSION ||--|| TRANSCRIPT : "recorded in"
    SESSION }o--o| INTERCOM : "talks over its project's"
    SESSION ||--o{ CAPABILITIES_LAYER : "acts as, one at a time identity"
    SESSION ||--o| HARNESS_LAYER : "is run by harness"
    SESSION |o--o{ SANDBOX_LAYER : "runs code in sandbox"
    INVOCATION |o--o{ CAPABILITIES_LAYER : "waits in needs approval on access request"
    DISPATCHER ||--o{ SESSION : "records state of"
    DISPATCHER ||--o{ SANDBOX_LAYER : "records state of sandbox"
    DISPATCHER ||--o{ INVOCATION : "records state of"
    DISPATCHER ||--o{ CAPABILITIES_LAYER : "requests opening / closing identity"
    DISPATCHER ||--|| CAPABILITIES_LAYER : "requests operations through access broker"
    TEMPLATE }o--o| HARNESS_LAYER : "uses for sessions harness"
    TEMPLATE }o--o| SANDBOX_LAYER : "selects for sandbox work sandbox runtime"
    TEMPLATE }o--o{ PROVISIONER_LAYER : "may require compute surface"
    TEMPLATE }o--o| CAPABILITIES_LAYER : "defaults to model"
    TEMPLATE }o--o{ CAPABILITIES_LAYER : "offers model"
    TEMPLATE }o--o{ CAPABILITIES_LAYER : "references toolkit"
    PROVISIONER_LAYER ||--o{ TRANSCRIPT : "provisioner preserves"
    PROVISIONER_LAYER }o--|| PROJECT : "snapshot built for"
    HARNESS_LAYER }o--|| DISPATCHER : "state hook reports to"
    HARNESS_LAYER ||--o{ INVOCATION : "state hook reports state of"
    TEMPLATE ||--|{ CAPABILITIES_LAYER : "declares revisions of grant policy"
    SESSION }o--|| CAPABILITIES_LAYER : "pins grant policy"
    CAPABILITIES_LAYER ||--|| DISPATCHER : "mcp gateway exposes as MCP tool"
    COMPARTMENT { string name }
    PROJECT { string name string repositories string inference_policy string default_template string scripts "setup and resume, optional" string snapshot_template }
    SESSION { string state string cost_usage string started_by string harness_placement "hosted or client-run" }
    INVOCATION { string state "running, needs input, needs approval, finished, failed, cancelled" string result }
    TEMPLATE { string scope "reusable or project-pinned" string instructions string skills string runtime_policy string compute_surfaces "optional" string model_set string inference_policy }
    PROJECT_RULE { string owner string visibility "optional" string inference_policy string default_template }
    LAUNCH { string overrides string input "prompt or command" }
    classDef own fill:#dbeafe
    class DISPATCHER,COMPARTMENT,PROJECT,SESSION,INVOCATION,TEMPLATE,PROJECT_RULE,LAUNCH,INTERCOM,TRANSCRIPT own
    classDef clientLayer fill:#fde2e4,stroke:#333,stroke-width:3px
    class CLIENT_LAYER clientLayer
    classDef sandboxLayer fill:#dcfce7,stroke:#333,stroke-width:3px
    class SANDBOX_LAYER sandboxLayer
    classDef capabilitiesLayer fill:#fef3c7,stroke:#333,stroke-width:3px
    class CAPABILITIES_LAYER capabilitiesLayer
    classDef harnessLayer fill:#ede9fe,stroke:#333,stroke-width:3px
    class HARNESS_LAYER harnessLayer
    classDef provisionerLayer fill:#ffedd5,stroke:#333,stroke-width:3px
    class PROVISIONER_LAYER provisionerLayer
```
<!-- /diagram -->
