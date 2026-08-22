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
use vnc::{PixelFormat, VncConnector, VncEncoding, VncEvent, X11Event};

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
        .set_pixel_format(PixelFormat::bgra())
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
        self.vnc.input(X11Event::Refresh).await.expect("refresh");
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

/// Average colour of a framebuffer region, for comparing one frame to the next.
fn region_avg(px: &[u8], fb_w: u16, x: u16, y: u16, w: u16, h: u16) -> (u32, u32, u32) {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for yy in y..y + h {
        for xx in x..x + w {
            let i = (usize::from(yy) * usize::from(fb_w) + usize::from(xx)) * 4;
            if i + 2 < px.len() {
                r += u64::from(px[i]);
                g += u64::from(px[i + 1]);
                b += u64::from(px[i + 2]);
                n += 1;
            }
        }
    }
    let n = n.max(1);
    ((r / n) as u32, (g / n) as u32, (b / n) as u32)
}

fn diff(a: (u32, u32, u32), b: (u32, u32, u32)) -> u32 {
    a.0.abs_diff(b.0) + a.1.abs_diff(b.1) + a.2.abs_diff(b.2)
}

/// The whole macOS input path, end to end, in the coordinate system an agent
/// actually uses.
///
/// An agent never sees the guest's framebuffer -- it sees a 1280x800 frame, the
/// same as on Linux. This drives a click in *frame* coordinates, scales it
/// through `Backing`, and proves the guest reacted **where it was aimed**.
///
/// Aiming is the whole point, so the test compares pixels in two regions: the
/// one the Apple menu drops into, and a far corner it cannot reach. Weaker
/// assertions do not work here -- lume answers every refresh with the entire
/// screen, so both "something changed" and "this rectangle changed" pass no
/// matter where the click landed.
#[tokio::test]
#[ignore = "needs a running macOS guest; set BERTH_VNC"]
async fn a_frame_coordinate_click_reaches_the_right_place_on_the_guest() {
    if endpoint().is_none() {
        eprintln!("skipping: set BERTH_VNC");
        return;
    }
    use berthos_node::vnc::steps_for;
    use berthos_protocol::{Action, Button};

    let mut s = Session::open().await;
    let (w, h) = s.size();
    assert!(
        s.backing.is_uniform(),
        "guest framebuffer {w}x{h} does not scale uniformly onto berth's frame; \
         the VM needs `lume set --display 1280x800`"
    );
    // Let the desktop settle so wallpaper/menu-bar startup is not mistaken for
    // a reaction to the click.
    for _ in 0..3 {
        s.refresh().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    // Where an Apple menu would land, and a corner it never reaches.
    let (menu_x, menu_y, menu_w, menu_h) = (0u16, 40u16, 380u16, 600u16);
    let (ctl_x, ctl_y) = (w - 420, h - 320);
    let before_menu = region_avg(s.fb.pixels(), w, menu_x, menu_y, menu_w, menu_h);
    let before_ctl = region_avg(s.fb.pixels(), w, ctl_x, ctl_y, 400, 300);

    // The Apple logo sits at ~(33,14) in a 1280x800 frame. An earlier version
    // of this test aimed at (16,12) -- empty menu bar to its left -- and every
    // weaker assertion passed anyway.
    let (tx, ty) = s.backing.to_framebuffer(33, 14);
    s.apply(
        &steps_for(&Action::Click {
            button: Button::Left,
            xy: [33, 14],
            mods: vec![],
        })
        .expect("map click"),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    s.refresh().await;

    if let Ok(dir) = std::env::var("BERTH_VNC_DUMP") {
        let _ = std::fs::write(format!("{dir}/after-click.png"), s.png());
    }
    let after_menu = region_avg(s.fb.pixels(), w, menu_x, menu_y, menu_w, menu_h);
    let after_ctl = region_avg(s.fb.pixels(), w, ctl_x, ctl_y, 400, 300);
    let (dm, dc) = (diff(before_menu, after_menu), diff(before_ctl, after_ctl));
    eprintln!(
        "frame (33,14) -> framebuffer ({tx},{ty}); menu region moved {dm}, far corner moved {dc}"
    );

    assert!(
        dm > 15,
        "the region below the Apple logo barely changed ({dm}); a click at frame \
         (33,14) -> framebuffer ({tx},{ty}) did not open the menu"
    );
    assert!(
        dm > dc * 3,
        "the whole screen shifted about equally (menu {dm} vs far corner {dc}), \
         so this is a repaint rather than a menu opening where it was aimed"
    );

    const ESCAPE: u32 = 0xFF1B;
    let _ = s.vnc.input(X11Event::KeyEvent((ESCAPE, true).into())).await;
    let _ = s
        .vnc
        .input(X11Event::KeyEvent((ESCAPE, false).into()))
        .await;
    let _ = s.vnc.close().await;
}

/// Isolates my mapping from the client library: sends the exact sequence
/// vncdotool uses (move, wait, press, release) with no `steps_for` in between.
/// If this opens the menu, the mapping is at fault; if it does not, the
/// difference is between vnc-rs and vncdotool on the wire.
#[tokio::test]
#[ignore = "diagnostic; needs a running macOS guest"]
async fn raw_pointer_sequence_opens_the_apple_menu() {
    if endpoint().is_none() {
        return;
    }
    let mut s = Session::open().await;
    let w = s.size().0;
    for _ in 0..3 {
        s.refresh().await;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let before = region_avg(s.fb.pixels(), w, 0, 40, 380, 600);

    for (x, y, mask) in [(53u16, 22u16, 0u8), (53, 22, 1), (53, 22, 0)] {
        s.vnc
            .input(X11Event::PointerEvent((x, y, mask).into()))
            .await
            .expect("pointer");
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    s.refresh().await;
    let after = region_avg(s.fb.pixels(), w, 0, 40, 380, 600);
    let d = diff(before, after);
    eprintln!("raw sequence moved the menu region by {d}");
    if let Ok(dir) = std::env::var("BERTH_VNC_DUMP") {
        let _ = std::fs::write(format!("{dir}/raw-click.png"), s.png());
    }
    assert!(
        d > 15,
        "raw pointer sequence did not open the menu either ({d})"
    );
    let _ = s.vnc.close().await;
}
