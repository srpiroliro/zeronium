# Zeronium — Canonical Project Context

This folder (`docs/zeronium/`) is the **single source of truth** for what `zeronium` is, what features the current app has, how it intentionally differs from upstream `zeronsh/zeron`, and how it compares against other ADEs and tools.

Keeping all project identity, capability tracking, and architectural context in one place ensures every human contributor, agent session, feature plan, external comparison, and upstream sync works from the exact same ground truth.

---

## Files in This Folder

| File | Purpose | When to Read | When to Update |
| --- | --- | --- | --- |
| [README.md](./README.md) | Product identity, core principles, stack orientation, and maintenance rules | Before any non-trivial change or external comparison | When core product principles or top-level architecture change |
| [features.md](./features.md) | Living inventory of the current app's features, status, implementation paths, and comparison notes | Before designing a feature, comparing against another ADE, or modifying a subsystem | Whenever a feature is added, changed, deprecated, or removed |
| [differences.md](./differences.md) | Living ledger (`DIV-XXX`) of `zeronium`'s intentional differences from upstream `zeronsh/zeron`, invariants, and conflict policies | Before touching upstream-originated subsystems, designing new features, or running `upstream-sync` | Whenever a fork difference changes status or a new divergence is introduced |
| [comparisons/](./comparisons/README.md) | Distilled research notes comparing `zeronium` against other ADEs, protocols, and libraries | Before re-investigating a topic or designing a feature with prior art | Whenever a deep external comparison yields durable design insights |

For deeper baseline architecture details inherited from upstream, also consult root [ARCHITECTURE.md](../../ARCHITECTURE.md), [CONTEXT.md](../../CONTEXT.md), and [CONTRIBUTORS.md](../../CONTRIBUTORS.md). Where `docs/zeronium/` contradicts upstream docs, **`docs/zeronium/` takes precedence**.

---

## Core Product Principles

1. **Fork-First Autonomy**: `zeronium` is an independent local-first ADE built on top of `zeronsh/zeron`. When upstream decisions conflict with `zeronium`'s goals, `zeronium`'s architecture wins.
2. **Zero Centralized Account Lock-In**: Every local and remote workflow must work without creating an account on a hosted Zeron backend, without WorkOS login, and without Cloudflare Workers / Durable Objects relays.
3. **Uniform Peer-to-Peer Remote Connectivity (LAN & Tailscale)**: Remote device access replaces centralized relays with direct peer-to-peer connectivity. LAN and Tailscale are treated identically under one unified endpoint/transport model (differing only by peer address: LAN IP/mDNS hostname vs. Tailscale IP/MagicDNS URL).
4. **Local-First & Multi-Device Data Ownership**: Sessions and workspace metadata remain local-first (Loro CRDT documents persisted in SQLite) so offline operation is first-class and remote peers sync without requiring a central server.
5. **Prior-Art-First Engineering**: Before inventing protocols, UX flows, or subsystems from scratch, study proven implementations across existing crates, reference ADEs, and open-source tools, then adapt the best ideas cleanly to `zeronium`'s stack.
6. **Clean Stack Fit**: Preserve `zeronium`'s core runtime split:
   - **Rust engine & shared crates** (`crates/`, `apps/zeron`) — headless daemon, harnesses, Loro CRDT docs, RPC/sync, terminals, previews, mobile UniFFI core
   - **ZGX desktop app** (`apps/zgx`, separate Cargo workspace) — GPU-rendered Rust host + hot-reloading Luau UI (`apps/zgx/ui/`), templates, plugins, themes
   - **Native mobile shells** (`apps/ios`, `apps/android`) — Swift/UIKit and Kotlin/Compose over shared `crates/mobile`

---

## Read / Write Discipline

- **Before making changes or comparing projects**: Read [features.md](./features.md) and [differences.md](./differences.md) so designs build on what already exists and never violate active invariants.
- **After adding, changing, or removing a feature**: Update [features.md](./features.md) in the same branch/PR. If the change introduces or alters a divergence from upstream `zeronsh/zeron`, also add or update its `DIV-XXX` entry in [differences.md](./differences.md).
