# Harness

The harness is the session's head: the agent loop that sends the model its context, reads the reply, and calls tools. It is trusted code, the release of a supported harness such as Pi, Claude Code or Codex, and it runs outside the sandbox on a harness host. What the agent writes is not trusted; the harness carries it out only as tool calls.

## Where it runs

- **Hosted:** the provisioner places the harness on a harness host the plane runs, on a compute surface the template allows and outside every sandbox's VM. A terminal client attaches to its named pane through the dispatcher's tunnel, and it outlives any client connection.
- **Client-run:** a harness client runs the harness on the operator's machine. The plane provides the session's identity and configured endpoints, and the session lasts while that harness runs it.

A harness host runs harnesses and nothing a session asks it to run. It holds no repository checkout, and no command the agent chooses runs on it.

## Tools

The harness uses its session identity for inference. Sandbox and MCP tools are optional and independent. Without an interactive sandbox the adapter omits shell and workspace tools; it never falls back to local execution. Without a toolkit it exposes no MCP tools.

- **The sandbox endpoint,** for every shell command, file read, file write and edit. A hosted harness has no local filesystem or shell tool; a harness adapter turns those tools into sandbox calls. A client-run harness is configured the same way, so its operator's machine runs none of the agent's commands.
- **The MCP gateway,** for upstream tools under the session's grants.
- **The model gateway,** for inference.

The harness never hands its identity to the sandbox, and nothing the sandbox returns can change which identity the harness acts as.

## Contract

The terminal pane is the harness contract. Pi, Claude Code, and Codex all have a TUI, so a terminal is the one protocol every harness speaks.

A pane does not report state. A state hook does. Each supported harness has a small hook that tells the dispatcher when an invocation finishes or needs input. Input and output stay on the terminal.

The pane is disposable. The transcript is the source of truth. A hosted harness saves it outside its harness host; a client-run harness sends it to the dispatcher after every invocation at the latest.

A harness adapter turns a template into that harness's config layout: an AGENTS.md and skills (harness dependent filenames/folders), and its enabled tools pointed at their endpoints. It installs the state hook, provides the structured interface between the dispatcher and clients, and defines how that harness's transcripts are kept and resumed.

<!-- diagram: harness -->
```mermaid
erDiagram
    direction LR
    CLIENT_LAYER["Client layer"]
    DISPATCHER_LAYER["Dispatcher layer"]
    PROVISIONER_LAYER["Provisioner layer"]
    CAPABILITIES_LAYER["Capabilities layer"]
    SANDBOX_LAYER["Sandbox layer"]
    CLIENT_LAYER |o--o| HARNESS_HOST : "client runs harnesses on if a harness client"
    DISPATCHER_LAYER ||--o| HARNESS : "session is run by"
    DISPATCHER_LAYER }o--o| HARNESS : "template uses for sessions"
    PROVISIONER_LAYER ||--o{ HARNESS_HOST : "provisioner places hosted harnesses on"
    HARNESS_HOST }o--o| PROVISIONER_LAYER : "runs on compute surface if hosted"
    HARNESS }o--|| HARNESS_HOST : "runs on"
    HARNESS ||--|| HARNESS_ADAPTER : "configured by"
    HARNESS }o--|| CAPABILITIES_LAYER : "acts as its session's identity"
    HARNESS ||--o{ SANDBOX_LAYER : "runs every code and file tool through sandbox endpoint"
    HARNESS }o--o| CAPABILITIES_LAYER : "reaches tools through mcp gateway"
    HARNESS }o--|| CAPABILITIES_LAYER : "reaches models through model gateway"
    HARNESS_ADAPTER ||--|| STATE_HOOK : "installs"
    STATE_HOOK }o--|| DISPATCHER_LAYER : "reports to dispatcher"
    STATE_HOOK ||--o{ DISPATCHER_LAYER : "reports state of invocation"
    CAPABILITIES_LAYER }o--o{ HARNESS : "model runs through"
    HARNESS_HOST { string kind "plane or client machine" }
    classDef own fill:#ede9fe
    class HARNESS_HOST,HARNESS,HARNESS_ADAPTER,STATE_HOOK own
    classDef clientLayer fill:#fde2e4,stroke:#333,stroke-width:3px
    class CLIENT_LAYER clientLayer
    classDef dispatcherLayer fill:#dbeafe,stroke:#333,stroke-width:3px
    class DISPATCHER_LAYER dispatcherLayer
    classDef provisionerLayer fill:#ffedd5,stroke:#333,stroke-width:3px
    class PROVISIONER_LAYER provisionerLayer
    classDef capabilitiesLayer fill:#fef3c7,stroke:#333,stroke-width:3px
    class CAPABILITIES_LAYER capabilitiesLayer
    classDef sandboxLayer fill:#dcfce7,stroke:#333,stroke-width:3px
    class SANDBOX_LAYER sandboxLayer
```
<!-- /diagram -->
