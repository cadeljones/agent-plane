# Broker lab slice

This Rails API authorizes one kind of operation: running a command in a standalone sandbox for one configured public GitHub repository. It relays bounded sandbox output to the authenticated Dispatcher. It does not run repository code or issue upstream credentials. Use a private network and keep the Broker database and keys outside the Dispatcher, Provisioner and sandbox.

## Configure and run

Use Ruby 4.0 and Bundler. Set these environment variables:

| Variable | Value |
|---|---|
| `BROKER_ID` | Audience of the operator's launch JWS |
| `BROKER_PROJECT`, `BROKER_COMPARTMENT`, `BROKER_POLICY_REVISION` | Broker-owned launch bindings |
| `BROKER_REPOSITORY` | Exact `owner/repo` of the operator-selected public GitHub repository |
| `BROKER_MAX_CPUS`, `BROKER_MAX_MEMORY_MIB` | Aggregate active capacity and maximum allocation size; 1-4 and 256-4096 respectively |
| `BROKER_MAX_LEASE_SECONDS` | Maximum allocation lifetime, 1-3600 seconds |
| `BROKER_DISPATCHER_TOKEN` | Dispatcher-to-Broker bearer token |
| `BROKER_PROVISIONER_TOKEN` | Broker-to-Provisioner bearer token; separate from the Dispatcher token. Both tokens are at least 32 characters. |
| `BROKER_PROVISIONER_URL` | Provisioner endpoint: HTTPS, literal loopback HTTP or a private socket such as `unix:///tmp/provisioner.sock` |
| `BROKER_RUNTIME_ID` | Audience of the outgoing lease JWS |
| `BROKER_OPERATOR_PUBLIC_KEY_FILE` | PEM Ed25519 public key; its private key stays with the operator signer, never the Dispatcher |
| `BROKER_LEASE_PRIVATE_KEY_FILE` | Different PEM Ed25519 private key; pin its public key at the Provisioner and runtime |
| `BROKER_DB_PATH` | SQLite database path on persistent private storage; defaults under `storage/` |

Run `bundle install`, `bin/rails db:migrate`, then `bundle exec puma -C config/puma.rb`. Native Puma defaults to `127.0.0.1:4060` (`BROKER_BIND` and `PORT`). With the Dockerfile, mount a private persistent directory writable by UID 1000 at `/var/lib/broker`, mount keys separately, set `SECRET_KEY_BASE` for Rails, and run `bin/rails db:migrate` with the container configuration before starting Puma. Do not publish the port directly; use private ingress with TLS outside the native loopback lab.

## Launch contract

The Dispatcher calls `POST /v1/sandboxes` with `Authorization: Bearer <dispatcher token>`, `Content-Type: application/json` and body `{"launch":"<compact JWS>"}`. No query string or other fields are accepted. The operator signer approves all of the following claims before handing the token to the Dispatcher. Use unpadded base64url and the header `{"alg":"EdDSA","typ":"JWT"}`.

```json
{
  "aud": "broker-id",
  "jti": "4547abb6cb6945be9ab06ddab9cb5775",
  "project": "project",
  "compartment": "compartment",
  "policy_revision": "revision",
  "iat": 1700000000,
  "exp": 1700000120,
  "repository": "owner/repo",
  "command": "printf hello",
  "cpus": 1,
  "memory_mib": 512,
  "lease_seconds": 300
}
```

Use a fresh 32-character lowercase hex operation ID (`jti`) for each new authorization, integer Unix seconds with `iat <= now < exp`, and an authorization window no longer than 300 seconds. `command` is a nonblank string of at most 4096 bytes without NUL. A new operation consumes the authorization once and starts the requested lease lifetime when it reserves capacity. Use the identical token when retrying; the broker returns the stored operation and never mints a replacement or extends expiry. An already reserved operation can be retried after its launch token's freshness window closes. Replacing the operator verifying key stops old tokens from authenticating.

The Broker sends only `{"lease":"<compact JWS>"}` to Provisioner `POST /v1/sandboxes`, using the distinct Provisioner bearer token. The signed lease binds the runtime ID (`aud`), operation and sandbox IDs (`jti`, `sub`), reservation time and expiry (`iat`, `exp`), repository, command, CPU and memory. Provisioner and runtime must deduplicate operations by `jti`, reject expired leases, and stop and clean up each sandbox at expiry. If a reply is unconfirmed, a retry resends the same stored signed lease.

Broker returns `200` with `{"sandbox_id":"<32 lowercase hex>","status":"running"}` or status `exited` or `expired`. `running` is the last confirmed launch result, not a live status check. Command exit is terminal for the launch API but does not prove the sandbox has been removed. Both running and exited allocations count until expiry. Persistent replay records are not removed by expiry. At expiry the Broker releases capacity and removes any outstanding signed envelope on the next authorized request or when `bin/rails broker:expire_leases` runs. Errors are JSON `{"error":"<code>"}`: `400 invalid_request`, `401 unauthorized`, `403 launch_not_authorized`, `409 operation_conflict` or `capacity_exhausted`, and `502 provisioner_unconfirmed`. The last may be retried with the exact original launch token; uncertain replies never release capacity early.

The Dispatcher can inspect a recorded operation with the same service identity via `GET /v1/sandboxes/:id`. The broker verifies its configured project, compartment, repository, policy revision and runtime target before forwarding the lookup. An exited response includes `exit_code`, `stdout` and `stderr`. Output belongs to the Dispatcher, not the broker database.

## Test on the lab Mac

Run `RAILS_ENV=test bin/rails db:migrate` and `bin/rails test`. Tests use a separate local SQLite database (`BROKER_TEST_DB_PATH` can override it), ephemeral keys and a loopback Provisioner double. This slice does not include operator sign-in or a signing UI, catalog loading, output streaming, cancellation, grants for upstream services, or deployment automation.
