# Where berth is

Read this before picking up work. It records what is done, what is blocked and
why, and what only a human can decide. Everything else lives in the doc it
belongs to; this file points rather than repeats.

Last updated 2026-08-23.

This repo is the **full private outpost** (CLI, MCP, adapters, Linux + macOS
guests, two-machine tunnel, node-local console). Host console + `berth view`
(noVNC of the isolated guest, not Finder) and `berth mcp` already live here.
It does not absorb the market. **Two roles, two places:** an operator parks
a node here or on berthos; a buyer pays on berth-market. Sibling repos stay
separate — see [ECOSYSTEM.md](ECOSYSTEM.md):

- [hexuria/berthos](https://github.com/hexuria/berthos) — slim v1 node
  (eligibility doctor, loopback, Docker Linux leases). Guest view / MCP
  is being added there for market renters. Market does not live there.
- [hexuria/berth-market](https://github.com/hexuria/berth-market) — spend/earn,
  x402, USDC listings, Sepolia staging. Start at
  [docs/DEMO.md](https://github.com/hexuria/berth-market/blob/main/docs/DEMO.md).
  Isolation does not live there.

**Only a VM or dedicated-server guest is leased.** Never the host desktop.
Never a personal laptop as a public node. A laptop chassis may still run a
private loopback node that leases an isolated guest. `class=laptop` and
`isolation=none` / `host-desktop` fail closed. `berth doctor --intent public`
fails closed unless chassis + wired + always-on are attested. Mesh, credits,
and spend/earn are berth-market's job, not a feature to add here.

## Shipped

`v0.1.0` is tagged and `main` is green. Post-MVP items 1-4 in
[MVP.md](MVP.md) are closed:

| # | Item | Outcome |
| --- | --- | --- |
| 1 | Cua Driver | Evaluated and **rejected** -- falls back to the input route xdotool already uses. [CUA.md](CUA.md) |
| 2 | OpenAI adapter | `crates/berthos-adapter-openai` |
| 3 | `/mnt/s3` | rclone, sync-not-mount, node-side credentials. [IMAGE.md](IMAGE.md) |
| 4 | macOS guests | lume VM driven over VNC. [MACOS.md](MACOS.md) |

The two-machine claim is also closed: a GitHub runner drove a guest on a Mac
over a public tunnel. `.github/workflows/two-machine.yml`, manual dispatch.

## Blocked

**No roadmap item is available.** Items 5-8 each wait on something outside the
code:

| # | Item | Gate |
| --- | --- | --- |
| 5 | W365 provider | An Agent 365 tenant |
| 6 | Hosted control plane | **berth's own rule**, below |
| 7 | Linux mesh | Hardware, and #6 |
| 8 | Mac fleet | #6 (item 4 is done) |

Item 6 is gated by [CONSOLE.md](CONSOLE.md): a hosted control plane is *"what
docs/MVP.md forbids until the private loop is used by humans"*, and *"A SaaS
console for one sqlite file is a lie."* That is a condition about adoption. No
amount of building satisfies it, and building anyway contradicts the repo's own
stated decision.

So the honest next move is a decision, not a task. The roadmap was written
before v0.1.0 shipped and is arguably due a rewrite more than a next item.

## Waiting on a human

- **Publishing.** The crates are named `berthos` and carry publish metadata, but
  nothing is on crates.io. `cargo publish` needs a token and cannot be undone
  for a given version. Publish order is dependency order, ending with `berthos`.
  Note `cargo install berth` gets an unrelated project; the README says so.
- **macOS pricing.** `quote.rs` prices macOS with `OS_MULT_LINUX`, but Apple
  caps a host at two concurrent guests, so a macOS berth is far scarcer than a
  container. Flagged in [MACOS.md](MACOS.md), deliberately unchanged.
- **Who uses it.** Item 6's gate is adoption. Nothing in this repo moves it.

## Known and unfixed

- `CardTitle` renders a `<div>`, so the console has no heading roles outside
  dialogs.
- The Dock-icon coordinate in the macOS lease e2e is hardcoded to frame
  (1077, 757). Correct for the current base image; it fails loudly, not
  silently, if the image is rebuilt differently.

## Running what CI cannot

CI covers everything that needs only Linux and Docker. Two suites need hardware
CI does not have, and both are `#[ignore]`d behind an environment variable.

**macOS leases** need an Apple Silicon host, lume, and a prepared base image --
see the macOS section of the README for the four `lume` commands that build it.

```sh
lume run berth-macos-base --detach --display none      # then wait for the Dock
BERTH_MACOS_E2E=1 cargo test -p berthos-node --test e2e_vnc -- --ignored --test-threads=1
```

`--test-threads=1` matters: two concurrent VNC connections to one guest preceded
two crashes of lume's server.

**Two machines** needs a node with a tunnel on one machine and the workflow
dispatched from another:

```sh
berth node up --tunnel cloudflare        # note the URL and pairing code
gh secret set BERTH_NODE_URL
gh secret set BERTH_PAIRING_CODE
gh workflow run two-machine.yml
```

Secrets rather than workflow inputs: the repository is public and a pairing code
is live while the node is up. Delete both secrets and stop the node afterwards.

## Lessons that cost real time

Each of these was paid for once. They are here so the next agent does not pay
again.

**A test that cannot observe the thing will blame the thing.** The macOS click
path was reported broken, with eight hypotheses eliminated, for hours. Clicks
worked the whole time; the test clicked a menu that renders transiently and
looked for it in a framebuffer that could be stale, so it could not tell "the
click missed" from "I cannot see the result". The fix was to change the target
and the channel: click something that leaves **persistent state** and verify
through a channel with **no VNC in it**. Before believing a subsystem is broken,
check the test can tell those two apart.

**Check the baseline still reproduces.** The same investigation compared against
another VNC client that "worked" -- until it was re-run and no longer did. Hours
of protocol comparison rested on a success that had rotted.

**Read the tool's own log, not just your error.** A VNC client offering the
wrong encodings takes the guest VM down; the client-side error says only "not
started", while lume's log names the cause. Several lume failures report nothing
useful to the caller and everything to `~/Library/Logs/lume/<vm>.log`.

**Assert the property, not a proxy for it.** The DNS-exfiltration test checked
that `sendto` returned `EPERM`, which is a timing- and kernel-dependent side
effect of a `DROP` verdict. It failed intermittently in CI while the guarantee
held perfectly. It now asserts that no name resolves.

**Prove a new assertion can fail.** Every security or behaviour assertion here
was checked against a negative control -- an ungated resolver, a click on empty
desktop, a mutated implementation. More than one assertion in this repo's
history passed against a guest doing nothing at all.

**Anything spawned in the background must self-limit.** Load generators wrapped
in `timeout`, never cleanup-on-exit alone: a harness that exits early orphans
its children to PID 1, and they outlive the session. This cost 5 of 10 cores for
13 hours and silently corrupted an unrelated VM boot that then looked like a
lume bug.
