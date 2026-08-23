# Three repos, one product

Berth is a computer-session layer. The product is split so isolation and
money cannot contaminate each other. **These repositories stay separate.**
Do not merge them. Do not copy a listing catalog into this tree. Do not
copy Docker or VNC into the market.

| Repo | What it is | What it is not |
| --- | --- | --- |
| **[codeitlikemiley/berth](https://github.com/codeitlikemiley/berth)** (this repo) | Full private outpost: CLI, MCP, Anthropic/OpenAI adapters, Linux Docker guests, macOS Lume, two-machine tunnel, node-local console | A hosted control plane. A wallet. A listing catalog. |
| **[hexuria/berthos](https://github.com/hexuria/berthos)** | Slim portable v1 node: eligibility doctor, loopback HTTP, Linux guest only | The market. MCP adapters. macOS Lume. This outpost's extra surface. |
| **[hexuria/berth-market](https://github.com/hexuria/berth-market)** | Spend/earn: USDC listings, x402, treasuries | Isolation. Docker. Hypervisors. A guest. |

Mesh matching, credits, and spend/earn live in **berth-market**. A laptop
that only needs a fail-closed Linux node should use **berthos**. This repo
remains the full private outpost you run on hardware you own.

A hosted control plane is still forbidden here until humans use the
private loop. That rule is in [STATE.md](STATE.md) and [CONSOLE.md](CONSOLE.md).
Building a SaaS console for one sqlite file does not satisfy it.

## Hard rule: only a guest is leased

**Only a VM or dedicated-server guest is leased.**

- Never the host desktop. Never Finder, never the host cursor, never the
  operator's logged-in session.
- Never a personal laptop as a public node. Lid-close is not an SLA.
- A laptop *chassis* may host a **private** loopback node that still
  leases an isolated guest. That matches berthos. The leased thing is
  the guest, not the laptop session.

`class=laptop` and `isolation=none` / `host-desktop` fail closed on every
lease. `berth doctor --intent public` fails closed unless the chassis is
an attested server or vm-host **and** the operator attests wired +
always-on. Missing attestation is a failure, not a skip.

## What does not live here

- Wallets, x402, USDC, tokens, cash-out, a listing catalog — **berth-market**
- A slimmer portable node without MCP/macOS/console — **berthos**
- W365 — needs an Agent 365 tenant; see [WINDOWS365.md](WINDOWS365.md)
- A hosted matcher or SaaS control plane — [STATE.md](STATE.md)
