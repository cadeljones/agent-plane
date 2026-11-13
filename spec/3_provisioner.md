# Provisioner

The provisioner owns where sessions run. For each launch from the dispatcher, it:

1. chooses a compute surface for the sandbox
2. sets up a sandbox of the template's sandbox runtime there, with the sandbox's identity
3. prepares the workspace based on the template, checking out the repositories through the sandbox's git grant
4. opens the sandbox endpoint
5. and, for a hosted session, places the harness on a harness host and starts it through the harness adapter, with the session's identity and the sandbox endpoint.

For a client-run session it stops after step 4, and the dispatcher returns the sandbox endpoint to the harness client.

It stops sandboxes and hosted harnesses and releases their resources. Pause and resume are available where the runtime supports them. Before cleanup it preserves the transcript of a hosted harness in durable storage. For a native runtime, cleanup releases resources allocated to the sandbox; it does not destroy the host.

It does not know why a session exists, and it leaves harness configuration to the harness adapter. Only the dispatcher calls it.

It manages several compute surfaces at once and implements the lifecycle operations for each supported sandbox runtime. Setup and available operations vary by runtime and compute surface. A compute surface qualifies when it can run the requested sandbox runtime and satisfy the template's runtime requirements and policy. Harness hosts are compute surfaces too, but they run only harnesses, never sandboxes.

<!-- diagram: provisioner -->
```mermaid
erDiagram
    direction LR
    DISPATCHER_LAYER["Dispatcher layer"]
    SANDBOX_LAYER["Sandbox layer"]
    HARNESS_LAYER["Harness layer"]
    DISPATCHER_LAYER ||--|| PROVISIONER : "dispatcher hands launches to"
    PROVISIONER ||--o{ DISPATCHER_LAYER : "preserves transcript"
    PROVISIONER ||--o{ SANDBOX_LAYER : "places sandbox"
    PROVISIONER ||--o{ HARNESS_LAYER : "places hosted harnesses on harness host"
    PROVISIONER ||--|{ COMPUTE_SURFACE : "manages"
    HARNESS_LAYER }o--o| COMPUTE_SURFACE : "harness host runs on if hosted"
    SANDBOX_LAYER }o--|| COMPUTE_SURFACE : "sandbox placed on"
    SANDBOX_LAYER }o--|{ COMPUTE_SURFACE : "sandbox runtime supported by"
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
