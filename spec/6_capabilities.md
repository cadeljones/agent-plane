# Capabilities

A capability is a service or resource an identity can use through a grant, such as a GitHub repository, an inference provider or sandbox compute. The capabilities layer gives sessions that access without putting credentials in the harness or the sandbox.

This includes:

1. Credentials, identities, grants, leases and access requests, through the access broker.
2. LLM inference, through a model gateway.
3. MCP servers, through an MCP gateway.
4. Sandbox compute and hosted harness placement, through the provisioner.

## Capability providers

A capability names what can be used; a provider implements it. The dispatcher requests operations through the broker, not a privileged provider API. The broker checks the caller, action and scope, reserves capacity where required and forwards only the authorized operation to the provider. Results and resource handles return to the dispatcher. A handle identifies a resource; it is not authority to operate on it.

For example, a client-run chatbot needs no provisioner call. A hosted chatbot needs only harness placement. A coding session with a workspace also needs sandbox compute. The broker checks each operation separately:

- Starting or recovering a hosted harness uses the dispatcher's service grant bound to a verified hosted session, not a grant available to the agent. It permits one current harness for that session, not arbitrary code execution.
- Starting or waking a session sandbox draws on the session's compute grant, even when the dispatcher arranges the initial allocation before the harness starts. Standalone work uses its own verified launch.
- Service grants for suspension, cancellation and cleanup are confined to the recorded resources. They survive session closure for cleanup but cannot start work. Retries cannot duplicate resources.

A session can also invoke the sandbox compute tool through the MCP gateway. The broker reserves capacity and authorizes the allocation under the calling session, not the gateway. It reports the operation and its outcome to the dispatcher for tracking.

The provider owns placement and reports resource state. The broker owns authorization, not scheduling. Tool calls to a running sandbox still go directly to its endpoint.

## Identities

Each session has its own identity, and each sandbox has its own identity, which the access broker issues when the dispatcher opens them:

- The session's identity, held by its harness. It reaches only the gateways, endpoints and tools allowed by its grants and configuration.
- A sandbox's identity, held by that sandbox (whether attached to a session or standalone). It holds only the template's sandbox grants (or a narrower subset): the git remote, upstream APIs that tools in the sandbox call themselves, and dynamic secrets that tools in the sandbox use directly.

An identity proves who is asking and permits nothing by itself; its grants do. It is still a secret: whoever holds it can do whatever its grants allow until it is closed. An identity lasts as long as its holder; the tokens it presents are short-lived and renewed.

Neither the harness nor the sandbox holds a credential unless a grant discloses one. A sandbox has the network access its template allows, unrestricted by default.

Services, such as the gateways, have identities too.

A token for an identity is valid only at the service it was issued for. When a gateway acts for a session, it exchanges the session's token for a broker token naming both the session and the gateway, and the broker requires both to be allowed. A gateway can act only for sessions currently calling it, and only until their tokens expire.

## Access broker

The access broker holds every credential, issues and closes identities, and keeps grants and access requests. No credential is stored in a template, a catalog, or a repository.

It uses credentials on an identity's behalf, within that identity's grants, by injecting them into upstream requests. It checks each request against the grants: the method and path, the tool, and the arguments where a grant names them. Traffic that does not go through the broker still reaches the network, without credentials.

Closing an identity ends its access within one minute.

The broker logs every brokered request, refusal, access request and decision with the identity behind it. No other component can change or delete that log.

### Grants

A grant names one capability, and the resources and actions on it, as narrowly as the service allows, such as one repository, one channel, a read-only database role, or one inference provider. It may expire. A sandbox's grants end within one minute of that sandbox ending (or its session ending), and a session's grants end within one minute of the session ending. When a harness or sandbox is replaced, its grants move to its new identity, including grants from approved access requests.

For credentialed access a grant is normally brokered: the credential stays with the access broker. A brokered sandbox grant may name an environment variable; the sandbox then gets a stand-in there, such as `GH_TOKEN`, so tools that expect a credential work unchanged. The sandbox's upstream traffic for that capability passes through the broker, which swaps the stand-in for the real credential and records the request. Such a grant names a capability and a credential, not resources or actions: the credential's own scope is its limit, so the operator scopes that credential to what the template needs. Finer limits are for the session's tools, through the gateways. A stand-in is bound to its sandbox's identity and ends with it. A grant may instead disclose a dynamic secret, such as a database login the broker creates for the session and deletes when the grant ends. Only an operator, working directly in the broker, discloses a static credential.

### Grant policies

A template declares a grant policy. The policy is not a grant: it describes what the broker may issue. For example:

```yaml
grants:
  sandbox:
    given: {cpu: 2, memory: 4GiB, surfaces: [owned]}
    requestable: {cpu: 16, memory: 32GiB, surfaces: [owned, elastic]}
  github:
    given: {repositories: [speedshop/foo], actions: [read, push]}
    requestable: {repositories: [speedshop/foo], actions: [merge]}
```

`grants.<capability>.given` is the scope granted at launch. `requestable` describes the scope of an exception, not extra authority at launch. Either may be absent, meaning none. Entries marked `sandbox: true` give access to the sandbox identity, which cannot file access requests; the broker rejects `requestable` on those entries. For each proposed use the broker checks, in order:

1. **Granted:** an active grant covers the whole use, including outstanding reservations. Allow it.
2. **Requestable:** the proposed use fits `requestable`. Refuse the use but offer an access request.
3. **Forbidden:** refuse both the use and any access request for it. A direct filing gets the same check; no operator prompt is sent.

Each capability defines its scope dimensions. The broker rejects unsupported constraints rather than ignoring them. It never combines an action from one scope with a resource from another. A stand-in or disclosed secret cannot promise finer control than the underlying credential allows.

### Who grants

An operator sets two ceilings per compartment in the broker: what policies may give and what they may make requestable. Neither admits static credentials, service grants or broker administration. Actions that always require a person are excluded from the first. Only an operator manages service grants directly in the broker.

The broker obtains the current reviewed catalog revision independently of the dispatcher. It refuses unknown or superseded revisions for new launches. It checks both scopes against their respective ceilings and rejects a policy that exceeds either. Catalog changes cannot raise ceilings. The dispatcher supplies a reference, never a list of grants.

Before opening identities the broker verifies the initiating authority and its allowed project, compartment and template against broker-held launch permissions. It requires evidence independent of the dispatcher: a single-use authenticated launch from a client or a broker-authorized follow-up bound to those choices. A follow-up stays in the caller's compartment. For repository-only launches the broker checks the declared project or first matching project rule and default template in that revision. The broker consumes the launch authorization once; missing or mismatched bindings fail closed.

The broker resolves reusable policies against the verified project and repositories and derives the effective inference policy from the verified project and template. It grants inference only for models in the template's model set on routes that accept that policy.

The broker pins the resolved policy revision to the session, issues its `given` grants and assigns only the template's sandbox grants or a narrower subset to each sandbox. Waking or replacing an identity does not refresh the policy, restore spent approvals or reset reservations. A catalog edit affects new launches only. Tightening a ceiling revokes grants and cancels pending requests that no longer fit. Relaxing one never expands a pinned policy.

### Leases

For reusable capacity the broker checks and reserves all dimensions atomically before authorizing work. The broker persists the reservation before returning authorization. A lease binds one operation to its session, grant, exact scope and expiry. Retries with the same operation ID and arguments return the existing lease or its terminal status. Reusing that ID with different arguments is refused. Queued and starting operations count too. Identity rotation does not create a second pool.

In the example, the initial sandbox and additional sandboxes share 2 vCPU and 4 GiB. One sandbox using both CPUs leaves none free; two using 1 vCPU and 2 GiB each fit. Initial size is a launch choice, not the limit. The session holds the compute grant; a sandbox's own Git grant is unrelated. A standalone launch has no session to draw on: the broker checks its single allocation against the launch policy's `given` scope, with no access request path.

Quantities in `requestable` are maximum concurrent totals, not increments. An approval for 8 vCPU raises the total to 8, not 10. The broker counts all outstanding leases against the proposed total, never adds overlapping limits, and checks each new allocation against one covering scope. If committed capacity already exceeds the given limits, new reservations must fit an active exception. An exception cannot extend the lifetime of existing work. A lease cannot outlive its grant; renewal requires a fresh check.

The broker releases capacity on confirmed failure, suspension or termination, or at expiry. A response timeout alone is not proof of termination. Without independent confirmation the reservation counts until expiry. Revocation or session end invalidates authorization immediately; the provisioner must stop the work. Waking requires a new reservation. The broker records reservations and releases alongside grant decisions.

This bounds concurrent **authorizations** per session, not total spend or physical usage by a compromised provider. A hard physical limit requires the resource provider to enforce one allocation per valid lease and stop it at expiry. The broker does not choose hosts or track their free capacity.

### Access requests

Every approval is an access request. A session's identity files one directly with the access broker when it needs a grant it does not hold, including a single use of one action. Only requestable uses qualify. Neither the gateways nor the dispatcher decide approvals.

- A person decides each request in the access broker's own operator interface, never in a client. It shows the request as the broker holds it, and they approve or reject the grant, not the agent's explanation, which is untrusted. Approving takes their hardware authenticator's assertion, bound to that one request. An approved grant goes to the session's identity, never the sandbox's.
- At approval the broker rechecks the pinned requestable scope and current ceiling. It issues only the exact approved action or a short-lived grant within that scope and project. Anything else is an operator change made in the broker, outside any session.
- Every approved grant expires, unless it is for a single use.
- The broker rate-limits each session's requests, across all its identities over the session's life, so a session cannot wear an approver down.
- A request left undecided expires and counts as rejected. It can no longer be approved.
- Approving never changes the template. Adding a grant to a template is a separate, reviewed change to the template catalog.
- The broker tells the dispatcher about each request and its outcome. The dispatcher's notification points the person to the broker's operator interface and approves nothing.

An action that must never happen without a person, such as merging, deploying, or deleting, cannot be given. A session can reach it only if requestable and approved. For a stand-in the broker controls issuance, not individual uses of the credential.

## MCP gateway

The MCP gateway gives a session its tools. Toolkits decide which tools a session sees, and grants decide what those tools can do. [Executor](https://executor.sh) is an example.

The gateway holds no credentials and decides no approvals. Its upstream requests go through the access broker on the calling session's behalf, so a tool call beyond the session's grants is refused by the broker. Instead of returning the refusal, the gateway may hold the call while the session's access request is decided, then retry it. A session's token reaches only its template's toolkits and cannot manage the gateway.

## Model gateway

Every model request passes through the model gateway, which tracks usage and enforces budgets per session, the same way for every harness and model route. LiteLLM is an example.

The template catalog lists the models the model gateway serves, each with its model route and its tags, and the gateway serves exactly that list. A template's model set selects from it.

The model gateway holds no provider credential or subscription login. It reaches inference providers through the access broker on the calling session's behalf, so the session's grants decide which inference providers it can reach.

## Git and Github

GitHub tools come from the MCP gateway, called by the harness. The git remote is a sandbox grant: the sandbox clones and pushes through the access broker, under a grant scoped to the session's repositories.

<!-- diagram: capabilities -->
```mermaid
erDiagram
    direction LR
    CLIENT_LAYER["Client layer"]
    DISPATCHER_LAYER["Dispatcher layer"]
    PROVISIONER_LAYER["Provisioner layer"]
    HARNESS_LAYER["Harness layer"]
    SANDBOX_LAYER["Sandbox layer"]
    CLIENT_LAYER }o--o{ ACCESS_REQUEST : "operator decides"
    DISPATCHER_LAYER ||--o{ IDENTITY : "session acts as, one at a time"
    DISPATCHER_LAYER |o--o{ ACCESS_REQUEST : "invocation waits in needs approval on"
    ACCESS_REQUEST |o--o| GRANT : "becomes when approved"
    DISPATCHER_LAYER ||--o{ IDENTITY : "dispatcher requests opening / closing {}"
    DISPATCHER_LAYER ||--|| ACCESS_BROKER : "dispatcher requests operations through"
    PROVISIONER_LAYER |o--|{ CAPABILITY : "provisioner provides compute and hosting"
    ACCESS_BROKER ||--o{ CAPABILITY : "authorizes use of"
    DISPATCHER_LAYER }o--o| MODEL : "template defaults to"
    DISPATCHER_LAYER }o--o{ MODEL : "template offers"
    DISPATCHER_LAYER }o--o{ TOOLKIT : "template references"
    HARNESS_LAYER }o--|| IDENTITY : "harness acts as its session's"
    HARNESS_LAYER }o--o| MCP_GATEWAY : "harness reaches tools through"
    HARNESS_LAYER }o--|| MODEL_GATEWAY : "harness reaches models through"
    MODEL }o--o{ HARNESS_LAYER : "runs through harness"
    MODEL }o--|| MODEL_ROUTE : "is reached via"
    SANDBOX_LAYER ||--|| IDENTITY : "sandbox acts as its own"
    SANDBOX_LAYER }o--|| ACCESS_BROKER : "sandbox sends upstream requests through"
    ACCESS_BROKER ||--o{ IDENTITY : "issues"
    DISPATCHER_LAYER ||--|{ GRANT_POLICY : "template declares revisions of"
    DISPATCHER_LAYER }o--|| GRANT_POLICY : "session pins"
    ACCESS_BROKER ||--o{ GRANT_POLICY : "validates"
    GRANT ||--o{ LEASE : "reserves capacity for"
    ACCESS_BROKER ||--o{ GRANT : "enforces"
    ACCESS_BROKER ||--o{ ACCESS_REQUEST : "keeps for a person to decide"
    IDENTITY ||--o{ GRANT : "holds"
    IDENTITY ||--o{ ACCESS_REQUEST : "files if a session identity"
    GRANT }o--|| CAPABILITY : "names"
    MODEL_GATEWAY }o--o{ IDENTITY : "acts on behalf of"
    MODEL_GATEWAY }o--|| ACCESS_BROKER : "reaches inference providers through"
    MCP_GATEWAY ||--o{ TOOLKIT : "serves"
    MCP_GATEWAY }o--o{ IDENTITY : "acts on behalf of"
    MCP_GATEWAY }o--|| ACCESS_BROKER : "reaches tool services through"
    MCP_GATEWAY ||--|| DISPATCHER_LAYER : "exposes dispatcher as MCP tool"
    TOOLKIT }o--o{ CAPABILITY : "connects to"
    MODEL_ROUTE }o--|| MODEL_GATEWAY : "proxies through"
    MODEL_ROUTE }o--|| INFERENCE_PROVIDER : "serves via"
    GRANT_POLICY { string revision string given string requestable }
    LEASE { string operation string scope string expires }
    GRANT { string scope string expires "optional" string delivery "brokered or disclosed" }
    ACCESS_REQUEST { string state "pending, approved, rejected" string scope "grant or single use" string reason }
    IDENTITY { string holder "session, sandbox, or service" string compartment }
    MODEL_ROUTE { string billing "API key or subscription" string inference_policies }
    MODEL { string tags }
    classDef own fill:#fef3c7
    class GRANT_POLICY,LEASE,GRANT,ACCESS_REQUEST,MCP_GATEWAY,MODEL_GATEWAY,ACCESS_BROKER,IDENTITY,TOOLKIT,CAPABILITY,MODEL_ROUTE,INFERENCE_PROVIDER,MODEL own
    classDef clientLayer fill:#fde2e4,stroke:#333,stroke-width:3px
    class CLIENT_LAYER clientLayer
    classDef dispatcherLayer fill:#dbeafe,stroke:#333,stroke-width:3px
    class DISPATCHER_LAYER dispatcherLayer
    classDef provisionerLayer fill:#ffedd5,stroke:#333,stroke-width:3px
    class PROVISIONER_LAYER provisionerLayer
    classDef harnessLayer fill:#ede9fe,stroke:#333,stroke-width:3px
    class HARNESS_LAYER harnessLayer
    classDef sandboxLayer fill:#dcfce7,stroke:#333,stroke-width:3px
    class SANDBOX_LAYER sandboxLayer
```
<!-- /diagram -->
