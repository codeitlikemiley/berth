# berth

**A berth is a parked computer an agent can lease.**

This repository is the **full private outpost**: Claude Code (or Codex / Grok
Build) on a laptop drives an isolated Linux or macOS **guest** on a machine you
own, through one CLI + MCP, Anthropic/OpenAI adapters, and an optional
two-machine tunnel. **Only a VM or dedicated-server guest is leased. Never the
host desktop. Never a personal laptop as a public node.**

The product is split across three repos that stay separate. Mesh, credits, and
spend/earn live in **[berth-market](https://github.com/hexuria/berth-market)**.
A slim portable Linux node (eligibility doctor, loopback, no market) lives in
**[berthos](https://github.com/hexuria/berthos)**. This tree does not grow a
wallet, an x402 path, a token, or a listing catalog. See
[docs/ECOSYSTEM.md](docs/ECOSYSTEM.md).

Windows and `class=mesh` are not implemented here. `os=macos` is served on
Apple Silicon via Lume. `class=laptop` and `isolation=none` / `host-desktop`
are rejected. A laptop chassis may still host a **private** loopback node that
leases an isolated guest.

**Humans use the node console. Agents stay on CLI/MCP.** Occupancy USD is
quoted, not billed. Force disconnect forfeits host credit (`forfeited`); it is
not a cash fine. No wallets, earnings, or cash-out in v0.1.

```
laptop (CLI / Claude Code / MCP)     browser (operator console)
        │  HTTPS (cloudflared) or loopback
        ▼
parked box (macOS + Docker Desktop/OrbStack, or Linux + Docker)
        │  berthos-node on 127.0.0.1:7432  — GET / is the console
        ▼
Linux guest (Xvfb + openbox + Chromium)   ← not Finder, not your cursor
```

## Quick start

Develop on macOS with Docker Desktop or OrbStack. You do not need a Linux
workstation.

```sh
# once — Node 22 on PATH (or a pre-built apps/console/dist) for the real dashboard
docker build -t berthos-linux-xfce:dev images/linux-xfce
cargo install --path crates/berthos-cli
berth doctor
```

The crates publish as **`berthos`**; the command they install is **`berth`**.
Note that an unrelated crate already holds the name `berth` on crates.io, so
`cargo install berth` gets you someone else's project — use `berthos`.

`berth doctor` must be green (Docker daemon, guest image, `~/.berth` writable).
It does **not** probe the embedded SPA. cloudflared is a warning unless you
want `--tunnel cloudflare`. Unpaired is a warning until `berth pair`.
`berth doctor --intent public` adds fail-closed chassis / wired / always-on
checks. A laptop or unknown chassis, or a box that is not attested wired and
always-on, is ineligible for public participation. Listings themselves are
berth-market's job, not this process.

The guest image check is not "does this image exist" — an image built before
the egress filter existed inspects fine and filters nothing. berth requires the
`berth.egress.version` label the Dockerfile stamps, so
`image ... predates the egress filter` means exactly one thing: rebuild it with
the `docker build` line above. The label is versioned (`v2` filters names as
well as addresses), so an older image is refused rather than trusted. `images/linux-xfce/test-egress.sh` asserts what
the image does to traffic and runs in CI.

### Workspaces

`/workspace` lives on a named Docker volume. Reuse one by naming it, or omit it
and get a fresh disk:

```sh
berth up --workspace ws_myproject   # same /workspace as last time
berth workspace ls                  # what exists, and which are reusable
berth workspace rm ws_old           # refused while a lease is live
```

Agents can pass the same id as `workspace` to the `berth_lease` MCP tool.

A workspace nobody has leased for **7 days** has its disk reclaimed
automatically, because otherwise every `berth up` leaks one forever. Set
`BERTH_WORKSPACE_TTL_DAYS` to change the window, or `0` to turn it off. The
sweep only touches workspaces this node recorded, never one with a live lease,
and Docker refuses to remove a volume that is still attached.

### Attaching a bucket

A lease can name an S3 bucket to appear at `/mnt/s3`. Configure the remote on
the node once, with rclone's own config:

```sh
rclone config --config ~/.berth/rclone.conf   # create a remote, e.g. "buyer-s3"
```

Then name it in the lease — the name, never a key:

```json
{ "object": { "remote": "buyer-s3", "bucket": "my-agent-data", "prefix": "ws_123" } }
```

Berth copies that prefix into `/mnt/s3` before the guest boots and syncs it back
after the guest is gone. Two consequences worth knowing before you rely on it:

- **Writes are not live.** The bucket sees the result at lease end. If the node
  dies mid-lease, the delta is lost. This is the price of not giving the guest
  `SYS_ADMIN`, which a FUSE mount would require.
- **The guest never holds your credentials.** rclone runs in a separate
  short-lived container with `~/.berth/rclone.conf` mounted read-only. Keys stay
  out of the lease on purpose: the node persists every lease request verbatim and
  serves it back from `GET /v1/leases`.

### Node 22 at compile time

The dashboard is compiled into berth. **Node 22 is required at compile time**
for the real UI (`npm` on PATH, or a pre-built `apps/console/dist`).
`cargo install --path crates/berthos-cli` without Node embeds the placeholder
page, not the dashboard. If `http://127.0.0.1:7432/` shows that placeholder,
install Node 22 and re-run `cargo install --path crates/berthos-cli`.

### Human path (console)

Same Mac, no tunnel. The node starts **parked** (it already accepts leases).

```sh
berth node up
# pairing code: ABCD-EFGH
# listening on 127.0.0.1:7432
# console: http://127.0.0.1:7432/
```

Open [http://127.0.0.1:7432/](http://127.0.0.1:7432/) on this machine.
**Pair this browser.** On loopback the code is shown (`GET /v1/pairing` only).
A tunneled browser types the stderr code — the code is never placed on the
URL. Default pair does **not** revoke other bearers, so you can pair the CLI
**and** this browser. `berth pair --revoke-others` or
[http://127.0.0.1:7432/doctor](http://127.0.0.1:7432/doctor) → **Revoke other
clients** rotates everyone else (this browser stays in; CLI must re-pair).

Then:

1. Home shows **Park / Unpark**. Parked = inventory on (new leases allowed).
   Unpark while a live session exists is **409** (`cannot unpark while a lease
   is live`) — End or Force disconnect first. Creating a lease while unparked
   is **409** (`node is unparked`) **before** Docker starts a guest.
2. **New lease** — wizard **What** (linux; windows/macos disabled) → **Where**
   (this node, must be parked) → **Review** (quoted USD, **not charged**).
   Confirm.
3. **End** is graceful (`DELETE` / `berth end` / MCP `berth_end`) — occupancy
   stays income-eligible. **Force disconnect** (`POST /v1/leases/{id}/force` or
   `berth end --force`) forfeits host income for that row (`forfeited`; badge
   “No income — forced disconnect”). Not a cash fine. MCP cannot force.
   Quotes printed or shown are **not charged**.

### What the quoted number means

You will see a price in three places — the wizard's Review step, the console's
lease table, and stderr from `berth up`:

```
lease l_18ce02d1… quote $0.000804 USD for 60s min (not charged)
```

It is **occupancy**: wall-clock time the guest is held for you, not clicks,
CPU-seconds, or agent actions. An idle guest costs the same as a busy one,
because holding the box is the thing being sold.

- A rate comes from the shape you asked for (vCPU, memory, disk, OS, isolated
  vs shared). For the v0.1 default — 2 vCPU / 4 GiB / 40 GiB, isolated, linux —
  it is **$0.048/hr**.
- Every lease bills a **60-second minimum**, so the smallest possible number is
  that rate × 60s = **$0.000804**.
- The console shows the rate first and the exact accrued figure underneath,
  because a fraction of a cent is honest but unreadable.

**Nothing is charged.** v0.1 has no wallet, no card, no payment path and no
earnings — the quote is printed so the meter can be checked before money is
ever wired up. Force disconnect sets that lease's host income to `$0` while
still recording the occupancy; it is a forfeited credit, not a fine.

That is the whole model. [docs/MATH.md](docs/MATH.md) derives the rates and
explains the internal gas unit, but you do not need it to run berth.

`berth view` is node-local noVNC on the mapped guest port. The tunnel does not
publish it. The session pane iframes noVNC only when this browser is on the
parked box; otherwise last screenshot or “use MCP / open viewer on the parked
box.”

Cloudflare origin parameter `httpHostHeader: 127.0.0.1` is **unsupported**.
`Cf-Ray` is still present, so the pairing code stays 404 and the console does
not treat the request as loopback.

Operator HTTP (list, park, force, wizard) is [docs/CONSOLE.md](docs/CONSOLE.md).
That is not the agent protocol.

### Agent path (CLI / MCP)

Agents do not use the console. Pair once (default does not log out the
browser), then `berth up` / `berth mcp`. `berth_end` is graceful.

#### One machine (loopback)

```sh
berth node up
# prints a pairing code; listens on 127.0.0.1:7432
# console: http://127.0.0.1:7432/

# another terminal, same machine
berth pair --code ABCD-EFGH
berth up --os linux
berth view
claude mcp add --transport stdio berth -- berth mcp
berth end
```

`berth pair --url` defaults to `http://127.0.0.1:7432`. Token and URL land in
`~/.berth/config.toml` (mode 0600). `berth mcp` is stdio JSON-RPC (tools talk
to the guest, not the host desktop).

#### Two machines (headline)

The node still binds **loopback**. `cloudflared` is the public edge. Pairing is
`POST /v1/pair` with `{code}` — the token is never placed on the tunnel URL.

```sh
# parked Mac or Linux box
berth node up --tunnel cloudflare
# pairing code: ABCD-EFGH
# console: http://127.0.0.1:7432/   (open this on the parked box)
# quick tunnel; pair with https://….trycloudflare.com
# named (TUNNEL_TOKEN set): named tunnel; pair with your hostname

# laptop (or this Mac via the public URL — a phone hotspot is a valid test)
berth pair --url https://<name>.trycloudflare.com --code ABCD-EFGH
berth up --os linux
# berth view is only useful on the parked node (127.0.0.1); the tunnel does not
# publish noVNC. Agents use berth mcp / the tunneled session WS.
claude mcp add --transport stdio berth -- berth mcp
berth end
```

A tunneled browser can load the console and type the stderr pairing code. That
pair still does not revoke the CLI unless you pass `--revoke-others` or open
`/doctor` → **Revoke other clients**.

Install `cloudflared` first (`brew install cloudflared` on macOS; on Linux,
`echo 'deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main' | sudo tee /etc/apt/sources.list.d/cloudflared.list && sudo apt-get update && sudo apt-get install cloudflared`).

## Security

- **Host desktop is never driven.** Isolation is the product. Only a VM or
  dedicated-server guest is leased. No `--network=host`, no `/tmp/.X11-unix`,
  no host `DISPLAY`. A personal laptop is never a public node.
- Node HTTP binds **127.0.0.1**. Remote access is Cloudflare Tunnel + pairing
  token, not a bind-all listener.
- Pairing code on `GET /v1/pairing` is loopback-operator only. Ignore
  `X-Forwarded-*`. `httpHostHeader: 127.0.0.1` is unsupported (see above).
- Guest egress is **default-deny**, by address **and by name**. The guest
  resolves through a filter that forwards only allowlisted domains and answers
  NXDOMAIN for everything else, so a name nobody allowlisted cannot be looked
  up — DNS is not left open as a side channel. Default allowlist: `github.com`,
  `pypi.org`, `registry.npmjs.org`. **Empty allowlist = no outbound at all,
  DNS included** (not "allow all"). Set in `~/.berth/config.toml`:

  ```toml
  allowlist = "github.com,pypi.org,registry.npmjs.org"
  # allowlist = ""   # deny all outbound
  ```

  If the key is omitted, the node uses `BERTH_ALLOWLIST` (unset = default,
  empty = deny-all). A present key (including `""`) is sent on the lease and
  wins over the node env.
- `vcpu` / `mem_gib` of `0` is rejected (not unlimited).
- A lease larger than the node is rejected too, by the wizard as you type it and
  by `POST /v1/leases` before any container is started. `GET /v1/node` reports
  the node's `capacity`; the wizard shows it under the resource fields.

`os=windows` and `class=mesh` return a clear error. They are not implemented.
`class=laptop` and `isolation=none` / `host-desktop` are rejected: the host
desktop is not a berth.

### macOS guests

`os=macos` works on an Apple Silicon node with [lume](https://github.com/trycua/cua)
installed and a prepared base image:

```sh
brew tap trycua/lume && brew install lume
lume pull macos-sequoia-vanilla:latest berth-macos-base
lume setup berth-macos-base --unattended sequoia
lume set berth-macos-base --display 1280x800
```

Each lease clones that image, and the clone is deleted when the lease ends.

Two things to know before relying on it. **Apple caps a host at two concurrent
macOS guests** -- the kernel refuses a third, per macOS EULA 2.B(iii) -- so a
Mac node serves at most two leases no matter its specs; scale comes from more
Macs, not bigger ones. And **the guest is driven over VNC rather than from
inside it**, because every in-guest input path on macOS blocks on a TCC
authorization that cannot be answered from a headless session. The agent sees
the same protocol and the same 1280x800 frames as on Linux; only the transport
differs. [docs/MACOS.md](docs/MACOS.md) has the evidence for both.

## Why this exists

Most agents can think. Almost none of them have a Windows box, a Mac, or even a
Linux desktop they are allowed to touch. Grok Bot ships a cloud Linux PC.
Devin has Linux plus Windows, and macOS only if you bring a machine. Claude's
computer-use API is generally available — and still expects *you* to provide
the computer. That gap is the product.

berth is an open **computer-session layer**: a protocol and a node you run on
hardware you own. A later mesh that matches an agent to a berth is
**berth-market**, not this repo. It is not another agent. It is not another
sandbox SDK. It is the place an agent sits down.

Read the argument: [docs/THESIS.md](docs/THESIS.md).
Read the three-repo map: [docs/ECOSYSTEM.md](docs/ECOSYSTEM.md).
Read the human console: [docs/CONSOLE.md](docs/CONSOLE.md).
Read the market (research, not this tree): [research/LANDSCAPE.md](research/LANDSCAPE.md).
Read the legal constraints: [docs/LEGAL.md](docs/LEGAL.md).
Read the meter: [docs/ECONOMICS.md](docs/ECONOMICS.md).
Read the numbers: [docs/MATH.md](docs/MATH.md).
Read tenancy: [docs/TENANCY.md](docs/TENANCY.md).
Read the image: [docs/IMAGE.md](docs/IMAGE.md).
Read the protocol: [spec/computer-session.md](spec/computer-session.md).
Read the review: [docs/REVIEW.md](docs/REVIEW.md).
Read the MVP plan: [docs/MVP.md](docs/MVP.md).

## What we will not build (yet)

- W365 (needs an Agent 365 tenant), public Mac, Cua Driver
- `class=mesh`, earning, cash-out, wallets, x402, tokens, a listing catalog
  (those live in [berth-market](https://github.com/hexuria/berth-market))
- Host-desktop sharing (an untrusted agent on your logged-in session is RCE
  with a screenshot loop). `class=laptop` is rejected.
- Five-minute P2P macOS rentals (Apple's SLA forbids time-sharing)
- A speculative ticker before a second of gas settles

## v0.1.0 tag checklist

Every item was exercised against a running node and a real Docker guest, not
reasoned about.

The tunnel item has since been driven from separate hardware. A GitHub Actions
runner (Linux x86_64, public IP 64.236.169.103) built the CLI, confirmed no node
was listening on itself, paired with a node on a Mac over its public
trycloudflare URL, leased a Linux guest there, and pulled a screenshot back over
`berth mcp` — a 1280x800 openbox desktop rendered by an Xvfb on the other
machine. The whole path is exercised: the node stays bound to loopback,
`GET /v1/pairing` returns 404 through the tunnel because the origin is not
loopback, pairing goes through `POST /v1/pair` with no token on the URL, and the
session runs over `wss://….trycloudflare.com`.

Run it yourself with `.github/workflows/two-machine.yml`; it is manual-dispatch
and reads the node URL and pairing code from repository secrets.

- [x] `berth doctor` green on macOS + Docker Desktop (and Linux+Docker if present)
- [x] `berth node up` + open `http://127.0.0.1:7432/` + pair this browser
- [x] Wizard What → Where → Review shows quoted USD (not charged)
- [x] `berth pair` (CLI) still works after pairing the console (no `--revoke-others`)
- [x] Park / unpark; unpark while live is blocked (409)
- [x] Force disconnect = no income; `berth end` / `berth_end` graceful
- [x] `berth node up` + `berth up --os linux` on one machine
- [x] Same path across two machines via `--tunnel cloudflare`
- [x] Claude Code screenshot + click (e2e screenshot)
- [x] `/workspace` persists across `berth end` + a second `berth up`
- [x] Host desktop / cursor untouched
- [x] Quote printed (USD), not collected
- [x] `os=windows` and `class=mesh` return a clear error (`os=macos` is served)
- [x] `class=laptop` and `isolation=none` / `host-desktop` return a clear error
- [x] Empty egress allowlist denies outbound
- [x] README can be followed without reading MATH.md

## Name

Working title. A berth is where a ship is parked and made fast. Alternatives
that capture the same shape: *yard*, *slip*, *chassis*, *outpost* (taken by
Devin). Rename is cheap this early.

## License

MIT. See [LICENSE](LICENSE).
