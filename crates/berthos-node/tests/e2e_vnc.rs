//! Drives a real macOS guest over VNC.
//!
//! Ignored unless `BERTH_VNC=vnc://:password@host:port` names a running VM, so
//! the suite stays runnable without a 16GB image and a booted guest.
//!
//! Point it at a lume VM with:
//!
//! ```sh
//! lume run berth-macos-base --detach --display none
//! BERTH_VNC=$(grep -o 'vnc://[^ ]*127.0.0.1[^ ]*' \
//!   ~/Library/Logs/lume/berth-macos-base.log | tail -1) \
//!   cargo test -p berthos-node --test e2e_vnc -- --ignored --nocapture
//! ```

use std::time::Duration;

use tokio::net::TcpStream;
use vnc::client::VncClient;
use vnc::{VncConnector, VncEncoding, VncEvent, X11Event};

/// `vnc://:password@host:port` -> (host:port, password).
fn endpoint() -> Option<(String, String)> {
    let raw = std::env::var("BERTH_VNC").ok()?;
    let rest = raw.strip_prefix("vnc://")?;
    let (password, hostport) = rest.rsplit_once('@')?;
    Some((
        hostport.to_string(),
        password.trim_start_matches(':').to_string(),
    ))
}

async fn connect() -> VncClient {
    let (addr, password) = endpoint().expect("BERTH_VNC");
    let tcp = TcpStream::connect(&addr).await.expect("tcp connect");
    VncConnector::new(tcp)
        .set_auth_method(async move { Ok(password) })
        .add_encoding(VncEncoding::Raw)
        // lume's server refuses a client that does not offer these: its log
        // says `FIXME IF: "It is unclear if we can support clients that don't
        // support this pseudo encoding."` and then the VM goes down with it.
        // Offering Raw alone took the guest out twice before this was found.
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .add_encoding(VncEncoding::LastRectPseudo)
        .allow_shared(true)
        .build()
        .expect("build")
        .try_start()
        .await
        .expect("handshake")
        .finish()
        .expect("finish")
}

/// A live VNC session with the persistent framebuffer the transport needs.
///
/// RFB sends **one update per request**: the server answers a
/// FramebufferUpdateRequest and then goes quiet until asked again. A client
/// that requests once and keeps polling sees nothing forever, which is what
/// made an earlier version of this test look like the guest had stopped
/// responding. Updates after the first are incremental, so the client has to
/// keep the whole surface and paint changes into it.
struct Session {
    vnc: VncClient,
    fb: berthos_node::vnc::Framebuffer,
    backing: berthos_node::vnc::Backing,
}

impl Session {
    async fn open() -> Self {
        use berthos_node::vnc::{Backing, Framebuffer};
        let vnc = connect().await;
        vnc.input(X11Event::FullRefresh)
            .await
            .expect("first refresh");

        let mut screen: Option<(u16, u16)> = None;
        let mut pending: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        let mut quiet: Option<tokio::time::Instant> = None;
        while tokio::time::Instant::now() < deadline {
            match vnc.poll_event().await {
                Ok(Some(VncEvent::SetResolution(s))) => {
                    screen = Some((s.width, s.height));
                    quiet = None;
                }
                Ok(Some(VncEvent::RawImage(r, data))) if !data.is_empty() => {
                    pending.push((r.x, r.y, r.width, r.height, data));
                    quiet = None;
                }
                Ok(Some(_)) => quiet = None,
                Ok(None) => {
                    let now = tokio::time::Instant::now();
                    match quiet {
                        Some(since)
                            if !pending.is_empty() && now - since > Duration::from_millis(700) =>
                        {
                            break;
                        }
                        Some(_) => {}
                        None => quiet = Some(now),
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Err(e) => panic!("vnc error: {e}"),
            }
        }
        let (w, h) = screen.expect("server never reported a resolution");
        let mut fb = Framebuffer::new(w, h);
        for (x, y, rw, rh, data) in pending {
            fb.paint(x, y, rw, rh, &data).expect("paint");
        }
        Self {
            vnc,
            fb,
            backing: Backing::new(w, h),
        }
    }

    fn size(&self) -> (u16, u16) {
        self.fb.size()
    }

    /// Ask for an incremental update and paint whatever comes back.
    ///
    /// Zero rects is a legitimate answer -- it means nothing changed.
    /// Ask for an incremental update; report the bounding box of what changed.
    ///
    /// *Where* the screen changed is the discriminator that matters. "How much"
    /// is not: an opened menu is a small localized update while an unrelated
    /// repaint can be the whole screen, so a size comparison gets the sign
    /// backwards.
    async fn refresh(&mut self) -> Option<(u16, u16, u16, u16)> {
        // FullRefresh, not Refresh. An incremental request can legitimately
        // return nothing, leaving the surface stale -- which reads exactly like
        // "the guest did not react" and sent an earlier version of this
        // investigation chasing the input path instead of the measurement.
        self.vnc
            .input(X11Event::FullRefresh)
            .await
            .expect("refresh");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut bbox: Option<(u16, u16, u16, u16)> = None;
        let mut painted = 0u32;
        let mut quiet: Option<tokio::time::Instant> = None;
        while tokio::time::Instant::now() < deadline {
            match self.vnc.poll_event().await {
                Ok(Some(VncEvent::RawImage(r, data))) if !data.is_empty() => {
                    self.fb
                        .paint(r.x, r.y, r.width, r.height, &data)
                        .expect("paint");
                    painted += 1;
                    let (x0, y0) = (r.x, r.y);
                    let (x1, y1) = (r.x + r.width, r.y + r.height);
                    bbox = Some(match bbox {
                        None => (x0, y0, x1, y1),
                        Some((bx0, by0, bx1, by1)) => {
                            (bx0.min(x0), by0.min(y0), bx1.max(x1), by1.max(y1))
                        }
                    });
                    quiet = None;
                }
                Ok(Some(_)) => quiet = None,
                Ok(None) => {
                    let now = tokio::time::Instant::now();
                    match quiet {
                        Some(since) if now - since > Duration::from_millis(900) => break,
                        Some(_) => {}
                        None => quiet = Some(now),
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Err(e) => panic!("vnc error: {e}"),
            }
        }
        let _ = painted;
        bbox
    }

    fn png(&self) -> Vec<u8> {
        self.fb.to_png().expect("png")
    }

    async fn apply(&self, steps: &[berthos_node::vnc::Step]) {
        use berthos_node::vnc::Step;
        for step in steps {
            match step {
                Step::Move { x, y } => {
                    let (fx, fy) = self.backing.to_framebuffer(*x, *y);
                    self.vnc
                        .input(X11Event::PointerEvent((fx, fy, 0u8).into()))
                        .await
                        .expect("move");
                }
                Step::Buttons { x, y, mask } => {
                    let (fx, fy) = self.backing.to_framebuffer(*x, *y);
                    self.vnc
                        .input(X11Event::PointerEvent((fx, fy, *mask).into()))
                        .await
                        .expect("buttons");
                }
                Step::Key { keysym, down } => {
                    self.vnc
                        .input(X11Event::KeyEvent((*keysym, *down).into()))
                        .await
                        .expect("key");
                }
                Step::Pause(d) => {
                    // Pump the connection while waiting. vnc-rs hands input to
                    // an internal channel; if nothing advances the loop, a
                    // press and its release can both flush at the end and
                    // collapse into a zero-duration click that never registers.
                    let until = tokio::time::Instant::now() + *d;
                    while tokio::time::Instant::now() < until {
                        let _ = self.vnc.poll_event().await;
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                }
                Step::Frame => self.vnc.input(X11Event::Refresh).await.expect("frame"),
            }
        }
    }
}

#[tokio::test]
#[ignore = "needs a running macOS guest; set BERTH_VNC"]
async fn the_framebuffer_arrives_and_reports_its_size() {
    if endpoint().is_none() {
        eprintln!("skipping: set BERTH_VNC");
        return;
    }
    let s = Session::open().await;
    let (w, h) = s.size();
    eprintln!("framebuffer: {w}x{h}");
    assert!(w > 0 && h > 0);
    // A frame handed to an agent is always berth's size, whatever the guest
    // renders at.
    let png = s.png();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
    let _ = s.vnc.close().await;
}

/// The open question from `docs/MACOS.md`: `vncdotool` dropped the connection
/// on `cmd-space` while plain keys and pointer events were clean. If `vnc-rs`
/// does the same, the macOS transport cannot send the combinations that make up
/// most of what an agent does on a Mac.
#[tokio::test]
#[ignore = "needs a running macOS guest; set BERTH_VNC"]
async fn a_command_combination_does_not_drop_the_connection() {
    if endpoint().is_none() {
        eprintln!("skipping: set BERTH_VNC");
        return;
    }
    let mut s = Session::open().await;
    const SUPER_L: u32 = 0xFFEB;
    const SPACE: u32 = 0x0020;
    for (keysym, down) in [
        (SUPER_L, true),
        (SPACE, true),
        (SPACE, false),
        (SUPER_L, false),
    ] {
        s.vnc
            .input(X11Event::KeyEvent((keysym, down).into()))
            .await
            .unwrap_or_else(|e| panic!("cmd-space dropped the connection: {e}"));
    }
    // Surviving the writes is not enough -- vncdotool's failure appeared only
    // as the server closing afterwards. Prove the session still serves frames.
    tokio::time::sleep(Duration::from_secs(2)).await;
    s.refresh().await;
    assert!(!s.png().is_empty(), "connection dead after cmd-space");

    const ESCAPE: u32 = 0xFF1B;
    let _ = s.vnc.input(X11Event::KeyEvent((ESCAPE, true).into())).await;
    let _ = s
        .vnc
        .input(X11Event::KeyEvent((ESCAPE, false).into()))
        .await;
    let _ = s.vnc.close().await;
}

/// Ask the guest a question over SSH, independently of VNC.
fn guest(cmd: &str) -> String {
    let out = std::process::Command::new("lume")
        .args(["ssh", "berth-macos-base", "--timeout", "40", "--", cmd])
        .env("LUME_TELEMETRY_ENABLED", "false")
        .output()
        .expect("lume ssh");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The whole macOS input path, end to end, in the coordinate system an agent
/// actually uses.
///
/// An agent never sees the guest's framebuffer -- it sees a 1280x800 frame, the
/// same as on Linux. This clicks a Dock icon in *frame* coordinates, scales it
/// through `Backing`, and asks the guest whether the app launched.
///
/// The target and the check are both deliberate. An earlier version clicked the
/// Apple menu and compared framebuffer regions, and was wrong in both halves: a
/// menu renders transiently and does not survive a capture or a disconnect, and
/// the framebuffer comparison could not tell "the click missed" from "the
/// surface is stale". That test reported the input path as broken for hours
/// while it worked. A launched process is persistent state, and `pgrep` over
/// SSH is a channel with no VNC in it at all.
#[tokio::test]
#[ignore = "needs a running macOS guest; set BERTH_VNC"]
async fn a_frame_coordinate_click_reaches_the_right_place_on_the_guest() {
    if endpoint().is_none() {
        eprintln!("skipping: set BERTH_VNC");
        return;
    }
    use berthos_node::vnc::steps_for;
    use berthos_protocol::{Action, Button};

    // Start from a known state so a leftover process cannot pass the test.
    guest("killall Terminal >/dev/null 2>&1; true");
    assert_eq!(
        guest("pgrep -x Terminal | wc -l | tr -d ' '"),
        "0",
        "Terminal was already running; the guest is not in a known state"
    );

    let s = Session::open().await;
    assert!(
        s.backing.is_uniform(),
        "framebuffer does not scale uniformly onto berth's frame; \
         the VM needs `lume set --display 1280x800`"
    );

    // The Terminal icon in the Dock, in frame coordinates.
    s.apply(
        &steps_for(&Action::Click {
            button: Button::Left,
            xy: [1077, 757],
            mods: vec![],
        })
        .expect("map click"),
    )
    .await;

    // Give the guest a moment to launch, checking as it goes.
    let mut launched = false;
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if guest("pgrep -x Terminal | wc -l | tr -d ' '") != "0" {
            launched = true;
            break;
        }
    }
    let _ = s.vnc.close().await;
    guest("killall Terminal >/dev/null 2>&1; true");

    assert!(
        launched,
        "clicking frame (1077,757) -> framebuffer {:?} did not launch Terminal; \
         the click is not landing on the Dock icon",
        s.backing.to_framebuffer(1077, 757)
    );
}
