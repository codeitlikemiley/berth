# Three repos, one product

Berth is a computer-session layer. The product is split so isolation and
money cannot contaminate each other. **These repositories stay separate.**
Do not merge them. Do not copy a listing catalog into this tree. Do not
copy Docker or VNC into the market.

**Two roles, two places.** An operator parks a node here or on
[hexuria/berthos](https://github.com/hexuria/berthos). A buyer pays on
[hexuria/berth-market](https://github.com/hexuria/berth-market). This
repo does not grow a wallet, an x402 path, listings, or a hosted
control plane.

| Repo | What it is | What it is not |
| --- | --- | --- |
| **[codeitlikemiley/berth](https://github.com/codeitlikemiley/berth)** (this repo) | Full private outpost. Host console, `berth view` (noVNC of the isolated guest, not Finder), and `berth mcp` already live. Also CLI, Anthropic/OpenAI adapters, Linux Docker guests, macOS Lume, two-machine tunnel | A hosted control plane. A wallet. A listing catalog. |
| **[hexuria/berthos](https://github.com/hexuria/berthos)** | Slim portable v1 node: eligibility doctor, loopback HTTP, Docker Linux leases. Guest view / MCP being added there for market renters | The market. This outpost's extra surface (macOS Lume, adapters, node-local console). |
| **[hexuria/berth-market](https://github.com/hexuria/berth-market)** | Spend/earn: USDC listings, x402, treasuries. Sepolia staging in [docs/DEMO.md](https://github.com/hexuria/berth-market/blob/main/docs/DEMO.md) | Isolation. Docker. Hypervisors. A guest. |

## Where to look (demo pointer)

No new product here. Point at what already exists:

- **This repo.** Host console + `berth view` (noVNC of the isolated
  guest, not Finder) and `berth mcp` already live. See the README and
  [CONSOLE.md](CONSOLE.md).
- **[hexuria/berthos](https://github.com/hexuria/berthos).** Slim
  portable node, eligibility doctor, Docker leases. Guest view / MCP
  is being added there for market renters.
- **[hexuria/berth-market](https://github.com/hexuria/berth-market)
  [docs/DEMO.md](https://github.com/hexuria/berth-market/blob/main/docs/DEMO.md).**
  Spend/earn and Sepolia staging. Do not copy that path into this tree.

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

- Wallets, x402, USDC, tokens, cash-out, a listing catalog, Sepolia
  staging — **berth-market** ([docs/DEMO.md](https://github.com/hexuria/berth-market/blob/main/docs/DEMO.md))
- A slimmer portable node + doctor + Docker leases (guest view/MCP
  landing there for renters) — **berthos**
- W365 — needs an Agent 365 tenant; see [WINDOWS365.md](WINDOWS365.md)
- A hosted matcher or SaaS control plane — [STATE.md](STATE.md)
