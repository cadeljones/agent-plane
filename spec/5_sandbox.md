# Sandbox

The sandbox is the session's hands: an isolated runtime holding the session's workspace, where every command the agent runs executes. Everything in it is hostile, including the repositories, their dependencies, and whatever the agent installs.

The sandbox runtime determines its OS access and isolation level. Every runtime keeps a sandbox out of other sandboxes' filesystems and processes, out of every harness host, and out of the compute surface's own files and credentials. A template can turn off a sandbox's network access.

## Sandbox endpoint

The harness reaches the sandbox only through its sandbox endpoint, which runs a command, reads a file, or writes a file in the workspace, and returns the result. It accepts calls only from its session's identity. The sandbox cannot call the harness, the dispatcher, or the gateways, and it cannot read the harness's context.

## Sandbox identity

A sandbox has its own identity, apart from its session's. It holds only the grants the template marks as sandbox grants, for what must happen inside the sandbox:

- the git remote, for the session's repositories
- dynamic secrets that tools in the sandbox use directly, such as a database login for a test suite

Every other grant belongs to the session's identity and is reached through the harness's tool calls. A sandbox identity files no access requests and reaches neither gateway.

The sandbox is disposable. Its workspace is lost with it unless pushed through its git grant, and the transcript, which the harness keeps, says what happened in it.

<!-- diagram: sandbox -->
```mermaid
erDiagram
    direction LR
    DISPATCHER_LAYER["Dispatcher layer"]
    PROVISIONER_LAYER["Provisioner layer"]
    HARNESS_LAYER["Harness layer"]
    CAPABILITIES_LAYER["Capabilities layer"]
    DISPATCHER_LAYER ||--o| SANDBOX : "session runs code in"
    DISPATCHER_LAYER }o--|| SANDBOX_RUNTIME : "template requires"
    PROVISIONER_LAYER ||--o{ SANDBOX : "provisioner places"
    HARNESS_LAYER ||--|| SANDBOX_ENDPOINT : "harness runs every code and file tool through"
    SANDBOX }o--|| SANDBOX_RUNTIME : "is of kind"
    SANDBOX }o--|| PROVISIONER_LAYER : "placed on compute surface"
    SANDBOX ||--|| SANDBOX_ENDPOINT : "answers through"
    SANDBOX ||--|| WORKSPACE : "holds"
    SANDBOX ||--|| CAPABILITIES_LAYER : "acts as its own identity"
    SANDBOX }o--|| CAPABILITIES_LAYER : "sends upstream requests through access broker"
    SANDBOX_RUNTIME }o--|{ PROVISIONER_LAYER : "supported by compute surface"
    SANDBOX_RUNTIME { string kind "native, VM, microVM" string isolation string lifecycle_ops }
    classDef own fill:#dcfce7
    class SANDBOX,SANDBOX_RUNTIME,SANDBOX_ENDPOINT,WORKSPACE own
    classDef dispatcherLayer fill:#dbeafe,stroke:#333,stroke-width:3px
    class DISPATCHER_LAYER dispatcherLayer
    classDef provisionerLayer fill:#ffedd5,stroke:#333,stroke-width:3px
    class PROVISIONER_LAYER provisionerLayer
    classDef harnessLayer fill:#ede9fe,stroke:#333,stroke-width:3px
    class HARNESS_LAYER harnessLayer
    classDef capabilitiesLayer fill:#fef3c7,stroke:#333,stroke-width:3px
    class CAPABILITIES_LAYER capabilitiesLayer
```
<!-- /diagram -->
