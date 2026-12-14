# agent-plane

The infinitely scalable, secure and fast backend for AI agents.

Every agent running on `agent-plane` gets:

* **A secure sandbox**. `$ ap new claude` starts a new Claude Code session inside of two separate sandboxes: one for the harness, one for the agent's "hands" in the sandbox.
* **An infinitely scalable compute plane**. Dictate the size of the agent's initial sandbox (2vCPU, 4GB) but allow them to request up to an infinite amount of compute on any compute provider, like AWS, GCP, or more managed sandboxes like Modal and Daytona. Works on your own local machine or homelab too.
* **Access to your configured secrets and MCP servers**. Securely store and manage secrets (API keys, etc) and OAuth connections. Specify which agents can access which, and what tools or privileges they get. Mint short-lived access tokens by default.
* **No readable secrets, ever**. `agent-plane` uses a proxy so your agents _cannot access any secret value at any time_, including your inference keys.
* **Model access pathways**. Budgets, subscriptions, mapping to particular API keys for different agents.
* **Use any harness, or bring your own**. `agent-plane`'s pluggable infrastructure allows you to use Claude, Codex, Pi, or whatever your heart desires.
* **Use any client, and bring your own**. The same running harness can be accessed via your laptop's CLI, clients like T3 Code, or messaging channels like Slack.
* **Tunnels** allow you to see running examples of what an agent is working on. Use it to demo PRs.
* **Logs**. All agents and services point into the same log drain. Connect it to Datadog or any other log drain.
* **Pluggable at every layer**. Swap in your own [clients, harnesses, compute surfaces, and sandbox runtimes](#pluggable-at-every-layer)—and wire up any model route, Streamable HTTP MCP server, or log drain purely through configuration.

`agent-plane` is a backend, not an application in itself. Bring your own clients, bring your own "apps" which launch AI agents on top of it and modify them only slightly to use `agent-plane` as a backend.

100% of your AI agent workloads can and should run on `agent-plane`.

## Requirements

* **OS & virtualization:** Apple Silicon Mac (`Hypervisor.framework`) or Linux (`x86_64` / `arm64`) with KVM (`/dev/kvm`).
* **CPU & RAM (overhead on top of running harnesses natively):**
  * **Fixed (control plane):** about 2 GiB RAM and minimal idle CPU, regardless of how many sessions you run.
  * **Per active session:** about 128 MiB RAM of microVM overhead and negligible idle CPU on top of what your harness and workspace already use. Idle sandboxes and detached harnesses suspend automatically to free CPU and RAM.
* **What `ap` installs:** everything lives privately in `$HOME/.agent-plane-appliance`—a pinned [`smolvm`](https://github.com/smol-machines/smolvm) microVM runtime, `ap daemon` (a lightweight local supervisor registered with `launchd`/`systemd`), the control-plane OCI microVMs (`dispatcher`, `access broker`, `provisioner`, and gateways), your Ed25519 operator keypair, and local SQLite state. No Nomad, Docker Desktop, Ruby, Go, or Node required on the host.

## Install locally (60 second quickstart)

If you are a solo developer who runs Claude Code, etc directly on your laptop, follow these instructions to immediately upgrade to a secure and infinitely scalable `agent-plane`.

1. **Download `ap`** from the GitHub Releases page for your platform and put it on your `PATH`.
2. `$ ap init`
3. **Add a model route**
   ```shell
   ap route add claude --subscription
   ```
   `agent-plane` swaps in Claude subscription tokens in a manner consistent with Anthropic's ToS, when using Claude Code as an underlying harness.
4. **Launch an agent in any repo:**
   ```sh
   cd ~/code/my-app
   ap new claude
   ```
   `agent-plane` spins up an isolated harness microVM and a fresh sandbox microVM for your repo and attaches your terminal directly to it. You can also use `herdr`, `t3`, or any other client.

## Install in k8s or Nomad

For organizations, you'll want to have a single `agent-plane` install accessible on your company's VPN or tailnet. We recommend installing to k8s or Nomad.

Run `ap install --nomad <nomad-config.json>` (or deploy the control-plane OCI images to Kubernetes) to place the `dispatcher`, `access broker`, `provisioner`, and gateways in a dedicated `services` namespace, while giving the broker a separate least-privilege token restricted solely to dispatching workloads in a `sandboxes` namespace. Dedicated Linux KVM compute hosts enroll via `ap install --runtime-only` under an unprivileged account with no cluster management credentials, and your team points the plane at a reviewed Git repository for its template catalog.

## Templates: deploy an agent with one file

In agent-plane, an agent is defined by its **template**, which is a single file in the template catalog, such as `templates/web-app-dev.yml`:

```yaml
name: web-app-dev
# Isolates secrets and grants to the acme compartment
project: acme/web-app
# Checked out into the sandbox automatically
repositories: [github.com/acme/web-app]

# Clients using this template can use any of these harnesses
harnesses: [claude, pi, codex]
inference:
  # Clients access models using these subs or API keys
  routes: [daves-claude-sub, acme-openai-sub, acme-openrouter]
  default: {model: astra-6.3, thinking: medium}
  # Allow any model those routes provide
  models: ["*"]
  # Restricts models available using a separate policy .yml file
  policy: usa-only-zdr-only

grants:
  sandbox:
    granted: {cpu: 2, memory: 4GiB, surfaces: [homelab]}
    # Additional compute an agent can request
    requestable: {cpu: 16, memory: 32GiB, surfaces: [homelab, daytona]}
  env:
    # Stand-in tokens, agent never sees the real one
    GH_TOKEN:
      connection: acme-github
      repositories: [acme/web-app]
      permissions: {contents: write, pull_requests: write}
  # MCP tools exposed through the gateway; omitted tools are forbidden
  mcp:
    sentry:
      # Saved, reusable connection (OAuth, API key)
      connection: acme-sentry
      granted: [list_issues]
      # Asks an operator to approve
      requestable: [resolve_issue]
    linear:
      connection: acme-linear
      granted: [list_issues, create_comment]
```

Any client (e.g., your terminal via `ap`, a Slack thread, T3 Code, or a webhook) can launch a session using this template.

## Pluggable at every layer

| Layer | Built-in | Extensions & bring-your-own |
|---|---|---|
| **Clients** | `ap` CLI (terminal) | [`agent-plane-t3`](https://github.com/speedshop/agent-plane-t3) (T3 Code), or make your own via the [session API](spec/2_dispatcher.md) |
| **Harnesses** | Claude Code, Pi, Codex, agy | Make your own via a [harness adapter](spec/4_harness.md#contract-and-harness-adapter-protocol) |
| **Compute surfaces** | Local (`ap daemon`), Nomad, Kubernetes | Modal, Daytona, or make your own via the [provisioner](spec/3_provisioner.md) |
| **Sandbox runtimes** | [`smolvm`](https://github.com/smol-machines/smolvm) (macOS & Linux KVM) | Make your own behind the [sandbox contract](spec/5_sandbox.md) |

**Model routes, MCP servers, and log drains are pure configuration**—you never have to write a plugin for them. Add any model route (subscriptions, API keys, OpenRouter, or self-hosted inference), any Streamable HTTP MCP server, or any log drain (Datadog, etc.) directly in your template catalog and `access broker` config.

## Upgrading `agent-plane`

You can upgrade your `agent-plane` control plane at any time without killing a running sandbox or harness session. We migrate running workloads over time so sessions don't get interrupted.

If you're running `agent-plane` without Nomad or K8s, you can just run `ap upgrade` and we'll run migrations and restart control-plane services. Your active sandboxes and harness sessions won't be interrupted.

For users running `agent-plane` inside of orchestration, you'll just use our published OCI images to bump the tag and do a normal deploy. `agent-plane` handles its own database migrations, and we publish `/health` endpoints. `agent-plane`'s control-plane workloads and sandbox workloads are separate, so upgrading the control plane doesn't nuke your sandboxes.

## Architecture & specs

| File | Job |
|---|---|
| [spec/](spec/) | Canonical specification for operation, clients, dispatcher, provisioner, harnesses, sandboxes, capabilities, and session lifecycle |
| [SECURITY.md](SECURITY.md) | Threat model: assets, trust boundaries, promises, and accepted risks |
| [PERF.md](PERF.md) | Latency and resource budgets |
| [GLOSSARY.md](GLOSSARY.md) | Shared vocabulary |
| [references/](references/references.md) | Adjacent systems used for inspiration |
