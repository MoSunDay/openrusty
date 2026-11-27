# OpenRusty

An nginx-like API gateway framework in Rust. Plugins are standalone WebAssembly
modules loaded at runtime and hot-reloaded without restarting the server —
the gateway binary and the plugins are fully decoupled.

Built on `axum` + `hyper-util` (same-port HTTP/1.1 and h2c) and `wasmtime`.

## Features

- **Staged WASM plugins** — nginx request phases: `post_read`, `rewrite`,
  `access`, `content`, `balancer`, `header_filter`, `body_filter`, `log`.
  Plugins trap/timeout inside a sandbox; `fail_open` (default) or
  `fail_closed` policy decides the fallback. See `docs/wasm-abi.md`.
- **Hot reload** — `SIGHUP` or `POST /openrusty/reload` (loopback only; optional
  `[admin] token` adds bearer auth to the admin plane):
  re-reads the config, validates it, compiles every plugin in the background,
  and publishes the new snapshot atomically. Any failure rejects the whole
  reload; in-flight requests finish on the old snapshot; per-plugin KV state
  and upstream health survive reloads.
- **Gateway basics** — upstreams with smooth weighted round-robin or
  `ip_hash`, `least_conn`, passive + active health checks, failure retries on another peer,
  WebSocket pass-through, SSE streaming, request timeouts.
- **`vllm-kv-scheduler` plugin** — vLLM-style KV-cache affinity: a task key
  extracted from the URL or the request body sticks to one peer; new tasks go to the peer with
  the fewest active tasks (tie: oldest last-schedule time); affinity entries
  expire by TTL, releasing the slot.

## Layout

| path | purpose |
|---|---|
| `crates/openrusty-core` | config types, request context, phase/decision semantics |
| `crates/openrusty-wasm` | wasmtime runtime: ABI imports, sandboxed runner, hot-reload registry |
| `crates/openrusty-proxy` | upstreams, balancers, passive + active health, pooled clients, forwarding |
| `crates/openrusty-server` | the `openrusty` binary: h2c accept loop, phase pipeline, reload endpoint |
| `crates/openrusty-sdk` | `no_std` guest SDK (imports, allocator, `dispatch!`) |
| `crates/openrusty-macros` | `#[phase(...)]` proc macro |
| `plugins/vllm-kv-scheduler` | first-party plugin (own workspace, wasm-only) |
| `plugins/kv-probe` | drill plugin exercising KV host calls and content/header_filter phases |
| `docs/wasm-abi.md` | the plugin ABI contract |
| `config/openrusty.example.toml` | annotated example configuration |

## Quick start

```bash
# 1. build the plugins (independent of the server build)
bash scripts/build-plugins.sh

# 2. build the gateway
cargo build -p openrusty-server

# 3. run (adjust config/openrusty.example.toml first)
./target/debug/openrusty config/openrusty.example.toml

# 4. inspect / hot-reload
curl localhost:8180/openrusty/status
kill -HUP $(pgrep -x openrusty)          # or:
curl -X POST localhost:8180/openrusty/reload
```

### Run as a service (autostart)

```bash
cargo build --release -p openrusty-server
sudo bash scripts/install-service.sh
```

Installs and enables `openrusty.service` (the gateway) plus
`openrusty.socket`, which binds the configured listeners and hands the
sockets to the gateway; both start now and on boot. The script first
dry-runs `openrusty -t` on the config and refuses an empty plugin set
(see below), then is idempotent: re-running it restarts the units so
freshly built binaries are picked up. Logs live in journald
(`journalctl -u openrusty`); stop/disable with
`systemctl disable --now openrusty.service openrusty.socket`.

The three demo echo upstreams (`openrusty-echo@9001/9002/9003.service`,
served by the `echo_upstream` example) are opt-in and not needed in
production:

```bash
cargo build --release -p openrusty-server --example echo_upstream
sudo OPENRUSTY_DEMO_ECHO=1 bash scripts/install-service.sh
```

Without the flag, the script disables and removes echo units left by an
earlier install.

### Which plugins the live gateway loads

`scripts/build-plugins.sh` writes every plugin (the demo ones too:
`dynamic-echo`, `dynamic-reverse`, `kv-probe`) into `build/plugins`.
`dynamic-echo` answers every request itself, so that directory must not be
the live plugin dir. The tracked `config/openrusty.toml` therefore points
`plugins.dir` at `build/plugins-enabled`, a directory of symlinks holding
only the production set. Enable a plugin with a symlink and hot-reload:

```bash
mkdir -p build/plugins-enabled
ln -sfn ../plugins/vllm-kv-scheduler.wasm build/plugins-enabled/vllm-kv-scheduler.wasm
curl -X POST localhost:8180/openrusty/reload
curl localhost:8180/openrusty/status   # "plugins" lists exactly the enabled set
```

`build/plugins-enabled` is not tracked and no script creates it:
`scripts/install-service.sh` dry-runs `openrusty -t` before touching
systemd and refuses an empty plugin set, so a fresh checkout cannot come
up silently with zero plugins.

## Tests

```bash
cargo test --workspace        # unit tests (balancers, TTL, ABI, sandbox, reload)
bash scripts/build-plugins.sh # per-plugin unit tests + wasm build
bash scripts/integration.sh   # end-to-end drill: 203 checks, sections §1-§34 + §70-§98
```

Local-dev pitfall: the `#[phase]` trybuild UI tests (`phase_signature_validation`)
can fail spuriously in sandboxed shells — cargo's rustc probe races the test
harness pipes and poisons `target/tests/trybuild/.rustc_info.json`. It
reproduces on a clean HEAD and never affects CI; delete that file (it
regenerates) or rely on CI for the authoritative result.

The integration drill starts echo upstreams and the gateway on test ports
(18080/191xx) and walks through `scripts/integration.sh` sections §1-§34
(plus the later numbered fragments §70-§98):
basic proxy, SSE, h2c, WebSocket, sticky scheduling with TTL release, hot
reload (SIGHUP / POST, in-flight requests, KV survival, atomic rejection of
broken plugins, reload under load with zero 5xx), passive health checks,
runaway-plugin containment under both failure policies, per-route request
timeouts, `ip_hash` pinning, upstream health surviving reloads, the
`kv-probe` plugin (content phase, `kv_del`, TTL release, header_filter), and
memory-ceiling containment of a `memory.grow`-hungry plugin. Sections 18-25
round out the remaining `kv-probe` phases (`post_read`, `rewrite`, `access`,
`body_filter`, `log`) plus plugin-driven `kv_scan`, assert the
`/openrusty/status` JSON shape (generation, plugin list, upstream health,
route count), exercise `vllm-kv-scheduler` path-segment key extraction with a
`max_tasks_per_node` cap (capped tasks spread across peers; an over-cap task
falls back to the default balancer), boot a second gateway instance from
the `OPENRUSTY_CONFIG` environment variable, and verify request-body
`cache_salt` key extraction. Sections 26-29 cover the active health plane
(probe-only peer down detection and recovery), `retry_on_timeout` semantics
against a deterministic hanging peer, the `kv-probe` balancer phase with
`set_peer`/peer-view and resp-header/req_meta probes, and the
`/openrusty/metrics` Prometheus exposition shape. Sections 30-32 close out
the concurrent-reload race gate (in-flight reloads rejected with 409 while
exactly one swap lands), the dynamic WASM execution API
(POST /openrusty/dynamic/{plugin}: settings plumbing, module headers,
peer/balancer overrides, chain-style body hand-off, replace-without-reload),
and upstream TLS: https peers forwarded through a
CA-pinned rustls client, a wrong CA rejected with the gateway's own 502,
and `insecure_skip_verify` forwarding without an anchor. The later
numbered fragments keep their file numbers: §33/§34 pin the admin-plane
token matrix and `least_conn` concurrent-load spreading; §70/§80/§85/§88
cover log-file rotation with SIGUSR1 reopen, socket-activation restart
under load with zero refusals, SIGQUIT fast shutdown, and graceful drain
(`/openrusty/ready` answers 503 `draining` while `/openrusty/live` stays
200 until the grace window expires). §96 pins the config surface on a
dedicated gateway: weighted swrr giving an exact 30:10 split over full
weight-sum cycles, static `host`+`exact` route selection, upstream mTLS
(client cert presented vs absent -> 502), and `http1_only` refusing the
h2c prior-knowledge preface. §97 closes the pipeline-side
`resp_body_set` short-circuit contract through a new kv-probe
`mode=resp-body` probe (Done+body -> 200, Deny(403)+body -> 403, no body
-> empty 204). Smaller additions assert the
`openrusty_plugin_phase_seconds` histogram family, the status
`uptime_secs` integer shape, and XFF merge with an incoming
`X-Forwarded-For` value.
