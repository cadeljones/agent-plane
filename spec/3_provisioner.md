# Provisioner

The provisioner owns where sessions and sandboxes run. For each launch from the dispatcher, it:

1. chooses a compute surface for the sandbox
2. sets up a sandbox of the template's sandbox runtime there, with the sandbox's identity
3. prepares the workspace based on the template, checking out the repositories through the sandbox's git grant
4. opens the sandbox endpoint
5. and, for a hosted session, places the harness on a harness host and starts it through the harness adapter, with the session's identity and the sandbox endpoint.

For a client-run session it stops after step 4, and the dispatcher returns the sandbox endpoint to the harness client.

For an additional or standalone one-shot sandbox request, it runs steps 1 through 3, executes the requested bounded command to completion, reports the sandbox's state (`queued`, `running`, `finished`, `failed`, `cancelled`) and output to the dispatcher, and cleans up the sandbox when it exits.

It stops sandboxes and hosted harnesses and releases their resources. Pause and resume are available where the runtime supports them. Before cleanup it preserves the transcript of a hosted harness in durable storage. For a native runtime, cleanup releases resources allocated to the sandbox; it does not destroy the host.

It does not know why a session or sandbox exists, and it leaves harness configuration to the harness adapter. Only the dispatcher calls it.

## Compute surfaces and placement

The provisioner manages several compute surfaces at once and implements the lifecycle operations for each supported sandbox runtime. A compute surface may be a single host, an external cluster scheduler (such as Nomad or Kubernetes) that also runs non-agent workloads, or an elastic cloud provider (such as Modal or Fly). Harness hosts are compute surfaces too, but they run only harnesses, never sandboxes.

Each compute surface declares its static capabilities—supported sandbox runtimes, OS and architecture, features (such as GPUs or browsers), and tier (`owned` or `elastic`). The provisioner does not reimplement cluster scheduling or track global capacity across heterogeneous surfaces. Instead, placement is a per-request check:

1. Filter compute surfaces by the request's hard requirements (sandbox runtime, resources, features, and compartment or confidentiality rules) and order them by the template's preference.
2. Ask each candidate surface in order to place that specific request.
3. If a surface has no capacity for that specific request, follow the template's overflow policy: try the next candidate surface (for example, spilling from an `owned` homelab cluster to an `elastic` cloud surface) or queue the request by priority until a qualifying surface can take it.

<!-- diagram: provisioner -->
```mermaid
erDiagram
    direction LR
    DISPATCHER_LAYER["Dispatcher layer"]
    SANDBOX_LAYER["Sandbox layer"]
    HARNESS_LAYER["Harness layer"]
    DISPATCHER_LAYER ||--|| PROVISIONER : "dispatcher hands launches and sandbox requests to"
    PROVISIONER ||--o{ DISPATCHER_LAYER : "preserves transcript"
    PROVISIONER ||--o{ SANDBOX_LAYER : "places sandbox"
    PROVISIONER ||--o{ HARNESS_LAYER : "places hosted harnesses on harness host"
    PROVISIONER ||--|{ COMPUTE_SURFACE : "manages"
    HARNESS_LAYER }o--o| COMPUTE_SURFACE : "harness host runs on if hosted"
    SANDBOX_LAYER }o--o| COMPUTE_SURFACE : "sandbox placed on"
    SANDBOX_LAYER }o--|{ COMPUTE_SURFACE : "sandbox runtime supported by"
    COMPUTE_SURFACE { string tier "owned or elastic" }
    classDef own fill:#ffedd5
    class PROVISIONER,COMPUTE_SURFACE own
    classDef dispatcherLayer fill:#dbeafe,stroke:#333,stroke-width:3px
    class DISPATCHER_LAYER dispatcherLayer
    classDef sandboxLayer fill:#dcfce7,stroke:#333,stroke-width:3px
    class SANDBOX_LAYER sandboxLayer
    classDef harnessLayer fill:#ede9fe,stroke:#333,stroke-width:3px
    class HARNESS_LAYER harnessLayer
```
<!-- /diagram -->
