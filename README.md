# trackdo-server

Sync server for **trackdo**, a personal app that combines a to-do list with
time tracking. It validates, orders, stores and broadcasts the operations
defined in [trackdo-core](https://github.com/Syu-fu/trackdo-core); conflict
resolution stays on the clients.

> **Status:** early development.

See [docs/design.md](docs/design.md) for the API, storage and deployment.

## Running

```sh
TOKEN=$(openssl rand -base64 32)          # give this to the apps
export TRACKDO_TOKEN_HASHES=$(printf %s "$TOKEN" | shasum -a 256 | cut -d' ' -f1)
cargo run --release
```

Other settings (listen address, database path, log filter) are listed in
[docs/design.md](docs/design.md#deployment-and-configuration).

### Calendar feed

Dated tasks can be subscribed to from calendar apps. The feed URL carries a
separate token that only reads the feed:

```sh
CALENDAR_TOKEN=$(openssl rand -hex 32)
export TRACKDO_CALENDAR_TOKEN_HASHES=$(printf %s "$CALENDAR_TOKEN" | shasum -a 256 | cut -d' ' -f1)
# subscribe to https://<server>/calendar.ics?token=$CALENDAR_TOKEN
```

### Container

Pushing a `v*` tag publishes `ghcr.io/syu-fu/trackdo-server` for linux/amd64
and linux/arm64. Run exactly one instance, with `/data` on persistent storage:

```sh
docker run -d -p 8080:8080 -v trackdo:/data \
  -e TRACKDO_TOKEN_HASHES="$TRACKDO_TOKEN_HASHES" \
  ghcr.io/syu-fu/trackdo-server:0.9
```

Put TLS in front (a reverse proxy or tunnel), point health checks at
`GET /healthz`, and back up `/data`. After a restore, clients resync and send
back what the restored log lacks (see
[docs/design.md](docs/design.md#log-identity)), but only what some device
still holds can come back.

## Development

Requires the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo llvm-cov --workspace                   # coverage (CI requires >= 80%)
```

## License

[MIT](LICENSE)
