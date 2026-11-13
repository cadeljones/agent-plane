# agent-plane

A plane that runs agent sessions for any client, with the harness outside the sandbox and credentials outside both.

| File | Job |
|---|---|
| [spec/](spec/README.md) | The target system: what agent-plane is, independent of how it is built. |
| [SECURITY.md](SECURITY.md) | The threat model for the spec: assets, trusted components, promises and accepted risks. |
| [GLOSSARY.md](GLOSSARY.md) | Vocabulary shared by all of the above. |
| `spec/models/` | TLA+ models of the spec's state machines. `mise run models` checks them; `mise run progress` lists their open findings. |
| [references/](references/references.md) | Other systems that implement parts of agent-plane. |
