# Spec

The design for agent-plane: a plane that runs code and agent sessions for any client. This is an abstract specification and research idea.

## Workloads

| Example | Sandbox compute | Harness + inference | External tools or secrets |
|---|---|---|---|
| Test command | Yes | No | No |
| App that syncs invoices to a database | Yes | No | Yes |
| Plain chatbot | No | Yes | No |
| Chat agent that looks up support tickets | No | Yes | Yes |
| Coding agent | Yes | Yes | No |
| Coding agent that updates issues | Yes | Yes | Yes |

These are combinations, not workload types. Running one command and keeping a workspace for many commands use the same sandbox compute. Neither implies a harness. Hosting a harness on the plane or on a client is a separate choice.

External access goes to the identity doing the work. An app can use a [sandbox grant](5_sandbox.md#sandbox-identity) for a brokered API or a temporary database login without a model. A chat agent can call a tool through the MCP gateway without a shell. Neither inherits the other's grants.

A template selects what starts; its [grant policy](6_capabilities.md#grant-policies) bounds what may be used.

A session has a head and may have hands. The head is the harness, the agent loop that sends a model its context and acts on the reply. The hands are the sandbox, where the commands the agent runs execute and its files live. agent-plane keeps them apart:

- The harness is trusted code that runs outside the sandbox, either on a harness host the plane provisions or on a client's machine.
- The sandbox runs every command, read and edit the agent asks for, and everything in it is hostile.
- Credentials stay in the access broker, outside both.

The ideal hosted session is an operator who names a repository, then attaches through the dispatcher to a running Pi in a Herdr pane. The ideal client-run session is Claude Code on a laptop, with every shell, read and edit running in a sandbox the plane provisions for it.

agent-plane runs:

- any harness with a harness adapter (Pi, Claude Code, Codex, etc)
- hosted on the plane or run by a client
- with sandboxes on any compute surface (local, AWS, GCP, etc)
- using any inference provider (OpenAI, Anthropic, Google, etc)
- for any client that speaks the session API or attaches to a terminal.

## Scope

agent-plane runs sessions and standalone sandboxes. It does not decide when to start one or what to do with its result. Schedules, webhooks, workflows and pipelines belong to clients that call the session API, such as a [Fabro](https://fabro.sh) workflow that starts a session for one of its steps. [Clients](1_client.md#support) says what each kind of client gets.

## Layers

| Layer | Does |
|---|---|
| Client | Starts, watches, and steers sessions. Talks only to the dispatcher. A harness client also runs a session's harness. |
| Dispatcher | Accepts launches, tracks sessions and jobs, and requests capabilities through the broker. |
| Provisioner | Provides sandbox compute and hosted harness placement as independent capabilities. |
| Harness | The session's head: trusted code outside the sandbox that holds the session's identity and runs the agent loop. |
| Sandbox | Provides an isolated workspace for code execution, with or without a session. |
| Capabilities | Grant policies, identities, grants, leases and credentials, and access to capabilities through the MCP gateway, the model gateway, and the access broker. |


<!-- diagram: system -->
```mermaid
flowchart LR
    subgraph client[Client layer]
        CLIENT
        OPERATOR
    end
    subgraph dispatcher[Dispatcher layer]
        DISPATCHER
        COMPARTMENT
        PROJECT
        SESSION
        INVOCATION
        TEMPLATE
        PROJECT_RULE
        LAUNCH
        INTERCOM
        TRANSCRIPT
    end
    subgraph provisioner[Provisioner layer]
        PROVISIONER
        COMPUTE_SURFACE
        SNAPSHOT
    end
    subgraph harness[Harness layer]
        HARNESS_HOST
        HARNESS
        HARNESS_ADAPTER
        STATE_HOOK
    end
    subgraph sandbox[Sandbox layer]
        SANDBOX
        SANDBOX_RUNTIME
        SANDBOX_ENDPOINT
        WORKSPACE
    end
    subgraph capabilities[Capabilities layer]
        GRANT_POLICY
        LEASE
        GRANT
        ACCESS_REQUEST
        MCP_GATEWAY
        MODEL_GATEWAY
        ACCESS_BROKER
        IDENTITY
        TOOLKIT
        CAPABILITY
        MODEL_ROUTE
        INFERENCE_PROVIDER
        MODEL
    end

    CLIENT -- "N:N watches / steers via attach handle" --- SESSION
    CLIENT -- "0..1:N sends / receives result" --- INVOCATION
    CLIENT -- "0..1:0..1 runs harnesses on if a harness client" --- HARNESS_HOST
    OPERATOR -- "1:N signs in through" --- CLIENT
    OPERATOR -- "N:N decides" --- ACCESS_REQUEST
    COMPARTMENT -- "1:1..N groups" --- PROJECT
    PROJECT -- "1:N contains" --- SESSION
    PROJECT -- "1:N contains" --- SANDBOX
    PROJECT -- "N:N uses" --- TEMPLATE
    PROJECT -- "1:0..1 scopes" --- INTERCOM
    PROJECT_RULE -- "N:1 maps repositories to" --- COMPARTMENT
    PROJECT_RULE -- "0..1:N creates" --- PROJECT
    LAUNCH -- "N:1 targets" --- PROJECT
    LAUNCH -- "N:1 built from" --- TEMPLATE
    LAUNCH -- "1:0..1 starts for a prompt" --- SESSION
    LAUNCH -- "0..1:0..1 starts without a session" --- SANDBOX
    SESSION -- "1:N contains" --- INVOCATION
    SESSION -- "1:1 recorded in" --- TRANSCRIPT
    SESSION -- "N:0..1 talks over its project's" --- INTERCOM
    SESSION -- "1:N acts as, one at a time" --- IDENTITY
    SESSION -- "1:0..1 is run by" --- HARNESS
    SESSION -- "0..1:N runs code in" --- SANDBOX
    INVOCATION -- "0..1:N waits in needs approval on" --- ACCESS_REQUEST
    ACCESS_REQUEST -- "0..1:0..1 becomes when approved" --- GRANT
    DISPATCHER -- "1:N records state of" --- SESSION
    DISPATCHER -- "1:N records state of" --- SANDBOX
    DISPATCHER -- "1:N records state of" --- INVOCATION
    DISPATCHER -- "1:N requests opening / closing {}" --- IDENTITY
    DISPATCHER -- "1:1 requests operations through" --- ACCESS_BROKER
    PROVISIONER -- "0..1:1..N provides compute and hosting" --- CAPABILITY
    ACCESS_BROKER -- "1:N authorizes use of" --- CAPABILITY
    TEMPLATE -- "N:0..1 uses for sessions" --- HARNESS
    TEMPLATE -- "N:0..1 selects for sandbox work" --- SANDBOX_RUNTIME
    TEMPLATE -- "N:N may require" --- COMPUTE_SURFACE
    TEMPLATE -- "N:0..1 defaults to" --- MODEL
    TEMPLATE -- "N:N offers" --- MODEL
    TEMPLATE -- "N:N references" --- TOOLKIT
    PROVISIONER -- "1:N preserves" --- TRANSCRIPT
    PROVISIONER -- "1:N places" --- SANDBOX
    PROVISIONER -- "1:N places hosted harnesses on" --- HARNESS_HOST
    PROVISIONER -- "1:1..N manages" --- COMPUTE_SURFACE
    PROVISIONER -- "1:N builds" --- SNAPSHOT
    SNAPSHOT -- "N:1 built for" --- PROJECT
    SNAPSHOT -- "N:1 built on" --- SANDBOX_RUNTIME
    HARNESS_HOST -- "N:0..1 runs on if hosted" --- COMPUTE_SURFACE
    HARNESS -- "N:1 runs on" --- HARNESS_HOST
    HARNESS -- "1:1 configured by" --- HARNESS_ADAPTER
    HARNESS -- "N:1 acts as its session's" --- IDENTITY
    HARNESS -- "1:N runs every code and file tool through" --- SANDBOX_ENDPOINT
    HARNESS -- "N:0..1 reaches tools through" --- MCP_GATEWAY
    HARNESS -- "N:1 reaches models through" --- MODEL_GATEWAY
    HARNESS_ADAPTER -- "1:1 installs" --- STATE_HOOK
    STATE_HOOK -- "N:1 reports to" --- DISPATCHER
    STATE_HOOK -- "1:N reports state of" --- INVOCATION
    MODEL -- "N:N runs through" --- HARNESS
    MODEL -- "N:1 is reached via" --- MODEL_ROUTE
    SANDBOX -- "N:1 is of kind" --- SANDBOX_RUNTIME
    SANDBOX -- "N:0..1 placed on" --- COMPUTE_SURFACE
    SANDBOX -- "N:0..1 starts from" --- SNAPSHOT
    SANDBOX -- "1:0..1 exposes to its harness when needed" --- SANDBOX_ENDPOINT
    SANDBOX -- "1:1 holds" --- WORKSPACE
    SANDBOX -- "1:1 acts as its own" --- IDENTITY
    SANDBOX -- "N:1 sends upstream requests through" --- ACCESS_BROKER
    SANDBOX_RUNTIME -- "N:1..N supported by" --- COMPUTE_SURFACE
    ACCESS_BROKER -- "1:N issues" --- IDENTITY
    TEMPLATE -- "1:1..N declares revisions of" --- GRANT_POLICY
    SESSION -- "N:1 pins" --- GRANT_POLICY
    ACCESS_BROKER -- "1:N validates" --- GRANT_POLICY
    GRANT -- "1:N reserves capacity for" --- LEASE
    ACCESS_BROKER -- "1:N enforces" --- GRANT
    ACCESS_BROKER -- "1:N keeps for a person to decide" --- ACCESS_REQUEST
    IDENTITY -- "1:N holds" --- GRANT
    IDENTITY -- "1:N files if a session identity" --- ACCESS_REQUEST
    GRANT -- "N:1 names" --- CAPABILITY
    MODEL_GATEWAY -- "N:N acts on behalf of" --- IDENTITY
    MODEL_GATEWAY -- "N:1 reaches inference providers through" --- ACCESS_BROKER
    MCP_GATEWAY -- "1:N serves" --- TOOLKIT
    MCP_GATEWAY -- "N:N acts on behalf of" --- IDENTITY
    MCP_GATEWAY -- "N:1 reaches tool services through" --- ACCESS_BROKER
    MCP_GATEWAY -- "1:1 exposes as MCP tool" --- DISPATCHER
    TOOLKIT -- "N:N connects to" --- CAPABILITY
    MODEL_ROUTE -- "N:1 proxies through" --- MODEL_GATEWAY
    MODEL_ROUTE -- "N:1 serves via" --- INFERENCE_PROVIDER

    style client fill:#fde2e4,stroke:#888
    style dispatcher fill:#dbeafe,stroke:#888
    style provisioner fill:#ffedd5,stroke:#888
    style harness fill:#ede9fe,stroke:#888
    style sandbox fill:#dcfce7,stroke:#888
    style capabilities fill:#fef3c7,stroke:#888
    classDef entity fill:#fff,stroke:#666
    class CLIENT,OPERATOR,DISPATCHER,COMPARTMENT,PROJECT,SESSION,INVOCATION,TEMPLATE,PROJECT_RULE,LAUNCH,INTERCOM,TRANSCRIPT,PROVISIONER,COMPUTE_SURFACE,SNAPSHOT,HARNESS_HOST,HARNESS,HARNESS_ADAPTER,STATE_HOOK,SANDBOX,SANDBOX_RUNTIME,SANDBOX_ENDPOINT,WORKSPACE,GRANT_POLICY,LEASE,GRANT,ACCESS_REQUEST,MCP_GATEWAY,MODEL_GATEWAY,ACCESS_BROKER,IDENTITY,TOOLKIT,CAPABILITY,MODEL_ROUTE,INFERENCE_PROVIDER,MODEL entity
```
<!-- /diagram -->
