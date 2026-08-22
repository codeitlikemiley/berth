# macOS guests

Status: **design validated, not yet implemented.** Everything below was
established by running a real macOS 15.2 guest under lume 0.5.3 on an M1 Pro,
not read from documentation. Where a claim has a test behind it, the test is
named.

## The ceiling comes first

Apple's Virtualization framework refuses a third concurrent macOS guest --
`VZErrorDomain` code 6, the kernel enforcing EULA 2.B(iii). A Mac node serves
**at most two** macOS leases regardless of how much silicon it has, and
concurrent guests need distinct machine ids, so they cannot be naive clones of
one another.

This is a product fact, not a tuning parameter. Density is not a lever for
macOS; more Macs is. `MACOS_MAX_CONCURRENT` in `crates/berthos-node/src/lume.rs`
encodes it so an over-subscribed node answers with an error naming the real
limit, rather than a framework code surfacing from inside a start that already
half-happened.

It also means macOS should not be priced with `OS_MULT_LINUX`; a berth that can
only exist two-at-a-time on dedicated hardware is scarcer than a container.

## Input does not go through the guest

The obvious design -- reuse the Linux contract, put `/usr/local/bin/driver`
inside the VM, and have it inject input the way `xdotool` does -- **does not
work on macOS**, and fails in the least helpful way available.

| Path | Over SSH | Result |
| --- | --- | --- |
| `screencapture` | direct | works, PNG at framebuffer size |
| `osascript -e 'return 1+1'` | direct | works |
| `osascript` -> **System Events** | direct | hangs forever |
| same, in the Aqua session via `launchctl asuser` (as root) | | hangs forever |
| TCC prompt on the guest's screen | screenshotted twice | never renders |

Any GUI-automation call blocks on a TCC (Accessibility) authorization that is
requested from a session which cannot present a dialog, so it neither prompts
nor denies -- it hangs. No timeout, no error, nothing on screen to approve.

This is also why `lume setup --unattended` fails its own
"Finalizing guest system setup via SSH" step on a vanilla image: it is the same
wall, not a berth problem.

## Input goes over VNC instead

lume runs a VNC server per VM, and the guest has `Virtual USB Keyboard` and
`Virtual USB Digitizer` devices attached (`ioreg -p IOUSB`). Events sent to that
server arrive as **virtual hardware input**, so TCC never applies -- it is not
synthetic `CGEvent` injection, and there is nothing to authorize.

Proven two ways rather than assumed:

- **HID counter.** `ioreg -c IOHIDSystem | grep HIDIdleTime` read 38s before a
  VNC click and 0.8s after. The guest's own idle counter only resets when input
  reaches the HID layer.
- **Visible effect.** A VNC click at (53, 24) opens the Apple menu.

### Three things the implementation must get right

1. **A click needs a settle delay after the move.** `move` immediately followed
   by `click` does nothing at all -- the absolute digitizer has to register the
   position before the button event. This is what makes a broken driver look
   like "VNC input does not work"; it cost three failed attempts here before
   the HID counter proved input was arriving all along.

2. **Hold one connection per session.** Every reconnect is a new VNC session,
   and an open menu does not survive one. Reconnecting per action also loses
   whatever transient UI the previous action opened, which is most of what an
   agent does.

3. **Coordinates are framebuffer pixels, 1:1 with `screencapture`.** A VNC move
   to (960, 720) puts the cursor at (960, 725) in a `screencapture` PNG. No
   scaling is needed *between those two*, but see below: neither matches the
   logical display.

### Open: HiDPI

The framebuffer is 1920x1440 -- confirmed over the wire by
`the_framebuffer_arrives_and_reports_its_size`, not just from a screenshot --
while the VM's logical display is 1024x768, a 1.875x factor. Berth renders frames at 1280x800 (`FRAME_WIDTH`/`FRAME_HEIGHT`),
so a session VM has to be told its display size, and whatever remains between
"frame the agent sees" and "coordinate the digitizer wants" has to be mapped
explicitly. Linux/Xvfb is 1:1 and needed none of this.

`lume set <name> --display 1280x800` is the lever. Not yet verified end to end.

### Settled: modifier combos work

`vncdotool ... key cmd-space` dropped the connection, which looked like a
protocol limit. It was not: `vnc-rs` sends the same combination (Super_L down,
space down, space up, Super_L up) and the session survives, still serving
framebuffer updates afterwards. That was vncdotool, not lume or Apple.

Covered by `a_command_combination_does_not_drop_the_connection` in
`crates/berthos-node/tests/e2e_vnc.rs`, which sends the chord and then pulls a
frame through the same connection -- surviving the writes is not enough, since
vncdotool's failure appeared only as the server closing afterwards.

### A client must offer the pseudo-encodings

Offering `Raw` alone is not enough. lume's server logs

```
FIXME IF: "It is unclear if we can support clients that don't support this
pseudo encoding." line 233
```

and then **the VM goes down with the connection**. Two test connections took
the guest out twice before this was found, which is worth knowing because the
symptom is a stopped VM rather than a client error -- it reads as an unrelated
crash.

`DesktopSizePseudo` and `LastRectPseudo` alongside `Raw` fix it. vncdotool
offered those all along, which is why it never hit this.

Related: run VNC tests with `--test-threads=1`. Two concurrent connections to
the same guest is what preceded both crashes.

## Open: vnc-rs pointer clicks do not register

**This blocks the macOS driver.** `vncdotool` opens the Apple menu with a click
at framebuffer (53, 22); `vnc-rs` sends what should be the same three pointer
events at the same coordinates and nothing happens.

What is ruled out, each by test rather than reasoning:

| Hypothesis | Result |
| --- | --- |
| Events never arrive | Ruled out -- the guest's `HIDIdleTime` goes 36s to 3s |
| Wrong coordinates | Ruled out -- vncdotool opens the menu at exactly (53, 22) |
| My `steps_for` mapping | Ruled out -- a raw three-event sequence in the test fails identically |
| Settle delay too short | Ruled out -- tried 120ms, 400ms, 800ms; vncdotool needs only 1s total |
| No hold between press and release | Ruled out -- added `BUTTON_HOLD`, no change |
| Input queued and never flushed | Ruled out -- pumping `poll_event` through every pause changes nothing |
| Shared connection treated as view-only | Ruled out -- `allow_shared(false)` is no better |
| Capture is stale rather than click failing | Ruled out -- an independent `screencapture` over SSH also shows no menu |

So the difference is between the two clients on the wire, not in berth's code.
The obvious remaining suspect is the encoding list: vncdotool also offers
`PSEUDO_QEMU_EXTENDED_KEY_EVENT` (-258), which `vnc-rs` does not implement at
all, and lume may switch its whole input path on it.

The next step is a byte-level comparison -- proxy both clients through a
logging TCP listener and diff what each sends up to the first click. That is
bounded work and would settle it; guessing further is not worth the tokens.

Note the pointer path is the only thing affected. Framebuffer, resolution,
authentication, and key events all work through `vnc-rs` today.

## Consequence for the driver seam

`action_argv` emits argv beginning with `/usr/local/bin/driver`, which the Linux
guest implements. macOS cannot use that seam for input. The protocol is
unchanged -- the same 13 actions, the same `ActionBatch`/`Ack` -- but the
transport differs: macOS input is driven **from the node over VNC**, not inside
the guest.

Screenshots could come from either side (`screencapture` over SSH, or the VNC
framebuffer). The VNC framebuffer is preferable because it is already open for
input and avoids a second credential path into the guest.

## Guest credentials

`lume setup` provisions the guest with SSH user `lume`, password `lume`, an
admin account, and autologin. That is a documented default, not a secret. Any
macOS lease must therefore treat guest SSH as reachable by anyone who can reach
the VM's address, and berth must not put the guest on a network where that
matters.

## Telemetry

lume sends an event to `eu.i.posthog.com` on every operation unless
`LUME_TELEMETRY_ENABLED=false` is set. Verified with `LUME_TELEMETRY_DEBUG=1`:
an unset run logs `Event sent: lume_operation_completed`, a disabled one logs
nothing. `lume config get` reports `Telemetry enabled: true` in **both** cases,
so its output is not evidence the setting took.

Untouched, berth would emit an event to a third party on every lease start and
stop, leaking lease cadence from a product whose entire pitch is isolation.
Every lume invocation is constructed through one function in `lume.rs` that
sets it.
