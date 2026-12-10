# Prior-Art Comparison & Architecture Decision: Direct Multi-Route P2P Remote Connectivity

- **Date researched:** 2026-12-10
- **Scope:** Removing centralized Zeron Cloud / WorkOS / Cloudflare Durable Objects (`DIV-002`, `DIV-005`) and replacing them with a fast, unified, multi-route direct peer-to-peer architecture for `zeronium` (`DIV-003`).
- **Sources consulted:**
  - `zeronium` baseline (`53a8dbe9`, MIT): `crates/rpc`, `crates/sync`, `crates/doc`, `crates/term-link`, `crates/term`, `crates/preview`, `crates/engine`, `crates/client`, `apps/zgx`
  - `pingdotgg/t3code` @ `e036e0ae` (2026-12-10, MIT — clean-room architectural study only): `packages/tailscale/`, `packages/ssh/`, `packages/client-runtime/src/connection/`, `packages/client-runtime/src/rpc/`, `packages/client-runtime/src/authorization/`, `packages/shared/src/socketFrameParts.ts`, `apps/server/src/environment/DirectEndpoints.ts`, `apps/server/src/auth/EnvironmentAuth.ts`, `apps/server/src/terminal/OutputProtocol.ts`, `apps/server/src/ws.ts`
  - Rust & OSS prior art: `quinn` + `rustls` (QUIC + TLS 1.3 mTLS, Apache-2.0/MIT), `n0-computer/iroh` 1.0 (Apache-2.0/MIT), Syncthing BEP / Ed25519 TLS cert-pinning (MPL-2.0), Zed `remote_connection` SSH ControlMaster, Tailscale LocalAPI vs. Serve, `mdns-sd` (Apache-2.0/MIT), Mosh SSP.

---

## 1. `zeronium` Baseline & Clean Replacement Seams

All multi-device traffic in upstream `zeron` converges on 4 Cloudflare Durable Object endpoints, while upper layers are already local-first or transport-agnostic:

1. **`DeviceRoom` WS (`crates/rpc/src/device_room.rs`)** -> `RpcClient` and `serve_connection` consume plain `mpsc<String>` channels; `EngineRpc::handle` centralizes all remote forwarding via `targetDeviceId` -> `LinkCache`; `plugins/signing.rs` already manages a persistent local Ed25519 keypair.
2. **`ChatRoom` WS + R2 (`crates/sync/`, `crates/engine/src/doc_host.rs`)** -> `SessionDoc` (Loro CRDT) + `DocsStore` (SQLite) work offline; **`crates/sync/src/chat_relay.rs` already implements a peer-to-peer Loro Version Vector protocol** (`ANNOUNCE(vv)`, `SYNC_REQ(vv)`, windowed 64 KiB `SYNC_DATA`, live `RELAY`).
3. **`RegistryRoom` WS (`crates/doc/src/registry.rs`, `crates/sync/src/registry.rs`)** -> `RegistryDoc` is a self-contained field-level HLC LWW-Element-Set CRDT with incremental `RowOp` deltas.
4. **`PreviewRoom` WS (`crates/preview/`, `crates/term-link/`)** -> `crates/preview/src/mux.rs` defines generic `BoxIo` (`AsyncRead + AsyncWrite`) multiplexed streams, and `crates/term-link/src/link.rs` already runs a 5-byte binary PTY protocol (`after_seq`, numbered `INPUT`/`ACK`) over any `AsyncRead + AsyncWrite`.

---

## 2. Prior-Art Study: `t3code` (`pingdotgg/t3code@e036e0ae`, MIT)

### What to Adopt / Adapt
- **Multi-route endpoint model per device** (`packages/client-runtime/src/connection/{catalog,routes}.ts`): primary + `alternateRoutes[]` across `loopback`, `lan`, `tailnet`, `vpn`, `public`, `ssh`.
- **Dynamic server-side endpoint discovery & live route learning** (`apps/server/src/environment/DirectEndpoints.ts`, `routes.ts:299-405`): filters loopback, virtual adapters, isolated Linux bridges (`/sys/class/net/*/brif`), cloud VM metadata (`169.254.169.254`), detects Tailscale interfaces (`utun` IPv6 `fd7a:...` / `100.64.0.0/10`), and streams learned endpoints over active sessions.
- **Silent-socket detection & route cooldowns** (`packages/client-runtime/src/connection/supervisor.ts:68-105, 624-733, 1146-1392`): recovers sockets killed silently during sleep/network change, backs off silent routes exponentially, and resets backoff immediately on OS network changes.
- **One-time pairing codes bound to client key** (`apps/server/src/auth/EnvironmentAuth.ts`, `onboarding.ts`).

### Bottlenecks Left Behind (Why `t3code` Can Feel Slow)
1. **Multi-RTT connection & auth waterfall** (`driver.ts:232-251`, `routes.ts:155-158`, `authorization/service.ts:226-257, 786-795`, `authorization/remote.ts:300-382`, `rpc/session.ts:683-746`): plain-HTTP routes cannot cache descriptors (`routeKeepsItsHost=false`), causing double `GET /.well-known/t3/environment` + `POST /api/auth/websocket-ticket/rpc` + WS upgrade + `subscribeServerConfig` wait before state hydration.
2. **Tailscale Serve proxy hop + CLI shelling** (`packages/tailscale/src/tailscale.ts:16-30, 468-487, 764-901`): shells out to `tailscale` CLI (1.8–2.6s on Windows), forces traffic through `tailscaled`'s userspace TLS/HTTP reverse proxy, requires tailnet HTTPS admin toggle, and conflicts on port 443 `/`.
3. **Single JSON-over-WS channel with HoL blocking** (`rpc/session.ts:535`, `shared/socketFrameParts.ts:19-102`, `apps/server/src/terminal/OutputProtocol.ts:17-26, 172`): large diffs/snapshots (>48 KiB UTF-8 string splitting) share one TCP/WS socket with interactive terminals (JSON-wrapped, 10ms coalesce, 64 KiB byte window, 1-for-1 client ACK, no echo prediction).
4. **No CRDT — periodic full snapshot reloads** (`packages/client-runtime/src/state/shell.ts:138-142`, `apps/server/src/ws.ts:171-225`).
5. **Static route-kind ranking + 500ms head-start stall + 60s upgrade poll** (`routes.ts:191-199`, `driver.ts:78, 140-176`, `supervisor.ts:97`).

---

## 3. Transport Candidate Matrix

| Option | Origin / Reference | Reuse Mode | Strengths | Trade-Offs / Risks | Fit with `docs/zeronium/` |
| --- | --- | --- | --- | --- | --- |
| **A: Direct QUIC (`quinn` + `rustls` Ed25519 mTLS) + TCP/TLS Fallback over Unified LAN/Tailscale/Direct IP** *(Selected)* | `quinn` + Syncthing cert-pinning + `t3code` route supervisor + `zeronium` `chat_relay`/`term-link`/`preview::mux` | `Hybrid` | 1-RTT mTLS (zero CA/Serve/HTTP waterfall), independent multiplexed binary streams (zero TCP HoL blocking), native QUIC connection migration, uniform LAN & Tailscale addressing, pure Rust across desktop + mobile, zero third-party relays. | Clamp QUIC `max_udp_payload_size <= 1200` on Tailscale (1280B WireGuard MTU) to prevent PMTUD stalls; pair with TCP/TLS fallback (same mTLS cert + multiplexed streams) for UDP-blocked networks. | **Highest** |
| **B: Direct mTLS WebSocket / TLS+Mux over TCP** | Existing `zeronium` WS + `preview::mux` | `Reuse existing deps` | Zero UDP/MTU issues, minimal new deps. | TCP HoL blocking between bulk diffs/files and interactive terminals; 2–3 RTT handshake; no connection migration. | **High** (used as Option A's TCP fallback) |
| **C: `t3code` HTTP/WS + Tailscale Serve** | `t3code@e036e0ae` | `Adapt pattern` | Works in web browsers. | Inherits all 5 T3 Code slowdowns; solves browser mixed-content constraints `zeronium` does not have. | **Medium-Low** |
| **D: `iroh` 1.0 (QUIC + Magic Socket + Pkarr/Relay)** | `n0-computer/iroh` | `Reuse crate` | Zero-config WAN NAT hole-punching without Tailscale. | Defaults to `n0` hosted Pkarr/relay infra (`DIV-002` conflict unless disabled/self-hosted); redundant NAT layer alongside Tailscale. | **Medium** (future optional route kind) |
| **E: Embedded `tsnet` or SSH-only** | Tailscale `tsnet` / Zed | `Reuse / Adapt` | No external daemon (`tsnet`) or no extra port (SSH). | `tsnet` needs Go/CGO and locks into Tailscale; SSH is weak on macOS/Windows/mobile and adds TCP-over-TCP overhead. | **Low** as primary |

---

## 4. Chosen Architecture (`crates/peer`)

- **Transport:** `quinn` QUIC + `rustls` Ed25519 mTLS (pinned self-signed cert = `DeviceId`) with automatic **TLS 1.3 over TCP fallback** (using the exact same Ed25519 mTLS verifier + `crates/preview/src/mux.rs` framing on the same port). Tailscale routes clamp QUIC MTU to 1200 bytes.
- **Multi-route Fastest-First & Seamless Failover:** Parallel Happy-Eyeballs racing across `LanIp`, `Mdns`, `TailscaleIp`, `TailscaleMagicDns`, and `DirectCustom` with a 30ms LAN preference bias, live RTT measurement, hysteresis-gated make-before-break promotion, and instant wakeups on OS network change / inbound peer dial.
- **Dedicated Stream Classes (Zero HoL Blocking):**
  - `ctrl`: handshake, `EndpointAdvertisement`, `PreviewCatalog`, instant presence/RTT heartbeats, wake signals.
  - `rpc`: `zeronium-rpc` frames via `PeerLinkPool` behind `LinkCache`.
  - `registry`: pairwise `RegistryDoc` HLC `RowOp` delta sync.
  - `doc`: direct `chat_relay.rs` Loro VV delta sync + live 120ms commits + immediate host `drain_commands()`.
  - `term`: `crates/term-link/src/link.rs` binary PTY protocol directly on its own stream.
  - `preview` & `blob`: direct HTTP/WS companion preview proxy and raw binary attachments/tool/diff sidecars.
- **Clean Local Profile:** Single unified `{data_dir}/profiles/local/` store with zero WorkOS login, zero Cloudflare Edge/DOs, zero SaaS web apps, zero upstream auto-updater, and zero default-on telemetry.
