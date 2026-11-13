# Session lifecycle

1. A client asks the [dispatcher](2_dispatcher.md) to start a session, or a session schedules a follow-up.
2. The dispatcher builds a launch, asks the [access broker](6_capabilities.md#access-broker) to open the session's identity with its template's grants and the sandbox's identity with its sandbox grants, and hands the launch and identities to the [provisioner](3_provisioner.md).
3. The provisioner places a [sandbox](5_sandbox.md) and, for a hosted session, starts the [harness](4_harness.md) on a harness host. For a client-run session, the dispatcher returns the session's identity and sandbox endpoint to the harness client, which starts the harness. If the launch fails, the dispatcher closes both identities and the provisioner releases whatever it set up.
4. The state hook reports each invocation's state, and the dispatcher sends notifications. The transcript is saved outside the harness host after every invocation at the latest.
5. A [client](1_client.md) attaches through the dispatcher, or, for a client-run session, watches through the session API.
6. If the sandbox is lost or restarts, the dispatcher closes the sandbox's identity, waits until the access broker confirms it is closed, and opens a new one that keeps its grants, and the provisioner places a new sandbox. The harness keeps running and its next tool call reaches the new sandbox.
7. If a hosted harness is lost or restarts, the dispatcher replaces the session's identity the same way, and the provisioner places a new harness that resumes from the transcript.
8. A session ends when a client or the session itself ends it, when it has been idle too long, or when the harness client of a client-run session disconnects for too long. The dispatcher then closes both identities, and the provisioner preserves the transcript and releases the sandbox and any hosted harness.
