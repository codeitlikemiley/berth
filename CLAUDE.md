# berth

A computer-session layer: it leases isolated Linux and macOS desktops to agents.

**Start at [docs/STATE.md](docs/STATE.md)** — what is shipped, what is blocked
and why, what only a human can decide, and the mistakes that already cost this
project time. Read it before picking up work or proposing a next step.

## Where things are written down

- [MVP.md](docs/MVP.md) — scope, the post-MVP order, and the decisions that fix
  it. The roadmap and its gates.
- [ECOSYSTEM.md](docs/ECOSYSTEM.md) — the three-repo map. This repo is the full
  private outpost. Mesh/credits/spend-earn live in hexuria/berth-market. The
  slim portable node is hexuria/berthos. Only a VM or dedicated-server guest
  is leased; never the host desktop; never a personal laptop as a public node.
- [MACOS.md](docs/MACOS.md) — macOS guests: why input goes over VNC rather than
  inside the guest, Apple's two-guest ceiling, and lume's silent failure modes.
- [IMAGE.md](docs/IMAGE.md) — the guest image, its mounts, and the egress model.
- [CONSOLE.md](docs/CONSOLE.md) — the node-local console, and the line between
  it and a hosted control plane.
- [MATH.md](docs/MATH.md) / [ECONOMICS.md](docs/ECONOMICS.md) — pricing.
- [spec/computer-session.md](spec/computer-session.md) — the wire protocol.

## How this codebase expects to be worked

**Verify against a running guest.** Claims here are backed by something that was
actually run: a real Docker container, a real macOS VM, a real tunnel. Where a
doc states a fact it usually names the test that proves it. Keep that property —
it is why the docs can be trusted.

**Give a new assertion a negative control.** Show it fails when the thing it
checks is absent. Several assertions in this repo's history passed against a
guest that was doing nothing.

**The security properties are tested, not asserted.** Egress, the loopback
operator gate, and credential isolation each have a test that fails when the
guarantee is removed. `images/linux-xfce/test-egress.sh` runs the egress ones
against a built image.
