# External execution driver (experimental)

Set `surface_driver` in `runtime.json` to the absolute path of a trusted
executable. This selects one backend for the runtime, not per-request routing.
Omit `smolvm`, Docker, Nomad, local image/base settings, harness pooling,
`agy_home` and egress gateway/bind settings. Keep the same driver and provider
account until all jobs, workspaces and snapshots have been retired.

This is a host-side execution interface, distinct from the provisioner's
JSON-RPC plugin. The runtime verifies signed grants and owns admission, pane
authentication and tool/model relays. The driver must enforce isolation,
resource limits, expiry and network policy. Keep cloud credentials off guests.
Only no-network sandbox workloads without artifacts, refs, scratch Git or
stand-in credentials are supported. Reject any unsupported requests.

## Process protocol

The working directory is the runtime home. The environment contains only
`PATH`. Invoke `driver OP ID`, where ID is a 32-character lowercase hex
resource ID. For command and harness jobs this is the placement ID. For
workspaces it is the stable workspace ID, including on wake.

Except for the streams below, read one UTF-8 JSON value from stdin to EOF.
Write exactly one JSON object to stdout, e.g.
`{"exit_code":0,"stdout":"","stderr":""}`. A nonzero process status means
transport failure. Only `run` and `tool` can return a nonzero JSON status as
a workload result. All other operations must confirm success with zero.
Do not write logs or credentials to stdout. The runtime discards driver
stderr. Each decoded output stream is truncated at 256 KiB; the entire
encoded response must fit in 3 MiB plus 4096 bytes.

| Operation | Input and required behavior |
| --- | --- |
| `create` | Prepare an independent machine. Input: `repository`, `cpus`, `memory_mib`, `expires` (Unix seconds), `identity` (placement ID), `workspace` and `build` booleans, nullable `scope`, `snapshot_id`, `setup`, `resume`, `skip_setup`, `git`, and `git_bootstrap` (script). Restore only a compatible snapshot from this scope. Otherwise prepare from source. |
| `wake` | Same shape as `create`. Restore the workspace disk, retire the old identity, bind the new one and run resume steps. |
| `run` | `{"command":"..."}`. Execute in the prepared repository. |
| `tool` | `{"script":"...","input":{...}}`. Run the runtime's Python tool script inside the workspace with JSON input. |
| `check` | `null`. Confirm the workspace is running. |
| `suspend` | `null`. Stop compute, revoke access and retain the disk. Safe to repeat. Only for confirmed permanent loss (including provider retention expiry), return zero with `stdout` exactly `missing`. This fails the placement and releases its reservation. Transport or inventory errors must fail the call for retry. |
| `terminate` | `null`. Confirm deletion, including after interrupted creation or harness shutdown. Already absent is success. |
| `seal_snapshot` | `{"scope":"..."}`. Seal an immutable, identity-free candidate under the build ID. Do not publish or delete the prior snapshot. |

Creation, wake, sealing and commands share the lease deadline. Tools have at
most 600 seconds within the lease. Checks and cleanup have 60 seconds per
attempt. Process interruption does not prove remote deletion. Serialize
operations per resource and fence late creates against completed teardown.

## Streams

* `driver harness ID SOCKET_DIR SETTINGS_DIR DATA_DIR HARNESS INTERFACE EXP CPUS MEMORY_MIB`
  exchanges pane bytes over stdin/stdout. Use the runtime's `control` Unix
  socket for readiness (send byte 1) and shutdown (receive byte 0), and
  `model`, `sandbox` and optional `mcp` sockets for relays. Read settings
  from `session.json` in the settings directory. Transport the pane as
  opaque bytes for RPC and stream-json; allocate a guest PTY for TUI.
  Keep trusted guest code, read-only settings, and writable session data
  separate. Forward the authorized sockets as byte streams. After the
  shutdown byte, persist session data and exit within 30 seconds or before
  lease expiry, whichever comes first.
  Fail before signaling readiness for unsupported combinations. `agy`
  requires a separate network and auth mount and is rejected.
* `driver preview WORKSPACE_ID PORT` forwards request and response bytes over
  stdin/stdout. The runtime owns the preview connection.

## Recovery and publication

Before launch the runtime journals ownership. It keeps the reservation and
pending result until cleanup succeeds, retrying across supervisor loss or
restart. Ready workspaces and failed wakes are suspended; an unready new
workspace is removed. Explicit archive terminates the workspace. Drivers
must independently enforce lease expiry if the controller is unavailable.

The runtime publishes a sealed candidate by atomically replacing the current
ID within its signed scope. A reader pins that ID through `create`; cloning
must be independent before returning. Failed builds leave the current ID
unchanged. Replaced snapshots are retired via `terminate`. This contract
requires a matching driver; the earlier driver-owned `snapshot` operation
is not interchangeable with `seal_snapshot`.
