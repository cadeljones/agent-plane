# agent-plane

The infinitely scalable plane for agents in your organization.

| File | Job |
|---|---|
| [spec/](spec/) | What agent-plane is |
| [SECURITY.md](SECURITY.md) | The threat model for the spec: assets, trust, promises and accepted risks. |
| [PERF.md](PERF.md) | Latency budgets for key user and control-plane experiences. |
| [GLOSSARY.md](GLOSSARY.md) | Vocabulary shared by all of the above. |
| [references/](references/references.md) | Other systems adjacent to agent-plane that we use for inspo |

## What's agent-plane?

agent-plane was borne out of a vision that all of these agent usecases actually have the same deployment concerns:

* **A developer watching four Claude Code sessions on their laptop** wants agents to be inside a virtual machine, so they can control CPU/memory allocation and keep agents away from their plaintext secrets on their filesystem
* **An automated reviewbot on a repository** needs access to MCP tools such as o11y providers in order to provide good feedback
* **An issue triage bot** needs a place to stick its compute sandbox when it's been triggered as the result of an incoming email message
* **A security vulnerability reproduction bot** needs substantial resources but also substantial controls, like network allowlisting

And almost all of these _types_ of sessions need various features and controls, all of which are usually implemented ad-hoc, if at all:

1. Budgets, for tokens
2. MCP tool use policies.
3. The ability to create 1-to-infinite subagents or collaborator agents with arbitrarily scalable compute backing them
4. Isolation from secret values, such as API keys
5. Tunnels out from the agents' sandbox, e.g. for preview environments

agent-plane aims to be the agent backend for your entire organization, for every agent.

## Deploy an agent with one file

In agent-plane, an agent is defined by its **template**, which is a single file in the template catalog, such as `templates/web-app-dev.yml`:

```yaml
name: web-app-dev
# Isolates secrets and grants to the acme compartment
project: acme/web-app
# Checked out into the sandbox automatically
repositories: [github.com/acme/web-app]

# Any of these coding agents can run this template
harnesses: [claude, pi, codex]
inference:
  # LLM subscriptions or API keys held by the access broker
  routes: [daves-claude-sub, acme-openai-sub, acme-openrouter]
  default: {model: astra-6.3, thinking: medium}
  # Allow any model those routes provide
  models: ["*"]
  # Restrict routing to US, zero-data-retention endpoints
  policy: usa-only-zdr-only

grants:
  # Compute the agent can use, and where it runs
  sandbox:
    granted: {cpu: 2, memory: 4GiB, surfaces: [homelab]}
    # Asks an operator to scale up or burst to cloud
    requestable: {cpu: 16, memory: 32GiB, surfaces: [homelab, daytona]}
  env:
    # Sandbox gets a stand-in; real short-lived token is swapped in on egress
    GH_TOKEN:
      connection: acme-github
      repositories: [acme/web-app]
      permissions: {contents: write, pull_requests: write}
  # MCP tools exposed through the gateway; omitted tools are forbidden
  mcp:
    sentry:
      # Named OAuth or API-key connection held by the access broker
      connection: acme-sentry
      # Allowed automatically
      granted: [list_issues]
      # Asks an operator to approve
      requestable: [resolve_issue]
    linear:
      connection: acme-linear
      granted: [list_issues, create_comment]
```

Any client (e.g., a Slack thread, a Claude Code window, a T3Code mobile app, a webhook) can launch a session using this template.

## Paranoid security without terrible UX

agent-plane brings a strong security model:

* **Agents never see secrets**. Agents only get one secret: their own session identity. They present that identity to agent-plane's LLM gateway, MCP proxy, or access broker in order to obtain additional privileges. Even then, the secret won't enter the LLM's sandbox or context: it's injected outside.
* **No more babysitting permission prompts**. You know exactly what tools are available to the agent at any time, so agents can act freely within boundaries.
* **Agents can't touch their own logs**. The harness runs outside the sandbox, so agents can't modify their own logs.

## BYOC, anywhere

You shouldn't be stuck on a single sandbox provider's infrastructure. agent-plane provides a complete compute abstraction for agents, so they can deploy anywhere there is CPU and RAM available.

From the homelab, to infinitely scalable cloud sandboxes like Modal, anywhere you can run a binary, you can turn into a destination for agent-plane agents.

## Client-neutral

agent-plane doesn't want to own the "client" layer of your agents. All of the following can be used with agent-plane backing the actual compute:

1. Claude Code, Codex, OpenCode or Pi running on your local laptop (as a "head", with all tool calls running inside an agent-plane sandbox's "hands")
2. ADEs like T3Code, bb, Orca, Herdr Paseo and Conductor
3. Software factories like Fabro
4. Messaging channels like Slack, Telegram, and Whatsapp.

## Complete observability

Running all the agents in your company through agent-plane means you get a single place to log and audit:

* All your session logs
* Every MCP tool call
* Every LLM inference call

