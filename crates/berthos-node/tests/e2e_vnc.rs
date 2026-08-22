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
use vnc::{PixelFormat, VncConnector, VncEncoding, VncEvent, X11Event};
use vnc::client::VncClient;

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

/// Pump events until the server has sent at least one image rect, returning the
/// resolution it reported and how many rects arrived.
async fn drain_frame(vnc: &VncClient) -> (Option<(u16, u16)>, usize) {
    let mut screen = None;
    let mut rects = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        match vnc.poll_event().await {
            Ok(Some(VncEvent::SetResolution(s))) => screen = Some((s.width, s.height)),
            Ok(Some(VncEvent::RawImage(_, data))) if !data.is_empty() => {
                rects += 1;
                if rects >= 1 && screen.is_some() {
                    break;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => tokio::time::sleep(Duration::from_millis(30)).await,
            Err(e) => panic!("vnc error while draining: {e}"),
        }
    }
    (screen, rects)
}

#[tokio::test]
#[ignore = "needs a running macOS guest; set BERTH_VNC"]
async fn the_framebuffer_arrives_and_reports_its_size() {
    if endpoint().is_none() {
        eprintln!("skipping: set BERTH_VNC");
        return;
    }
    let vnc = connect().await;
    vnc.input(X11Event::FullRefresh).await.expect("refresh");
    let (screen, rects) = drain_frame(&vnc).await;
    let (w, h) = screen.expect("server never reported a resolution");
    assert!(rects > 0, "no image rects arrived");
    // Recorded so the HiDPI question in docs/MACOS.md is answered by a test
    // rather than by a screenshot someone took once.
    eprintln!("framebuffer: {w}x{h} in {rects} rect(s)");
    assert!(w > 0 && h > 0);
    let _ = vnc.close().await;
}

/// The open question from `docs/MACOS.md`: `vncdotool` dropped the connection
/// on `cmd-space` while plain keys and pointer events were clean. If `vnc-rs`
/// does the same, the macOS transport cannot send the combinations that make up
/// most of what an agent does on a Mac -- so this is worth its own test rather
/// than a note.
#[tokio::test]
#[ignore = "needs a running macOS guest; set BERTH_VNC"]
async fn a_command_combination_does_not_drop_the_connection() {
    if endpoint().is_none() {
        eprintln!("skipping: set BERTH_VNC");
        return;
    }
    let vnc = connect().await;

    const SUPER_L: u32 = 0xFFEB;
    const SPACE: u32 = 0x0020;
    for (keysym, down) in [
        (SUPER_L, true),
        (SPACE, true),
        (SPACE, false),
        (SUPER_L, false),
    ] {
        vnc.input(X11Event::KeyEvent((keysym, down).into()))
            .await
            .unwrap_or_else(|e| panic!("cmd-space dropped the connection at {keysym:#x}: {e}"));
    }

    // Surviving the writes is not enough -- vncdotool's failure showed up as the
    // server closing afterwards. Prove the session still works by pulling a
    // frame through it.
    vnc.input(X11Event::FullRefresh)
        .await
        .expect("connection unusable after cmd-space");
    let (screen, rects) = drain_frame(&vnc).await;
    assert!(
        screen.is_some() && rects > 0,
        "no framebuffer after cmd-space; the connection is dead"
    );

    // Leave the guest as we found it: dismiss whatever cmd-space opened.
    const ESCAPE: u32 = 0xFF1B;
    let _ = vnc.input(X11Event::KeyEvent((ESCAPE, true).into())).await;
    let _ = vnc.input(X11Event::KeyEvent((ESCAPE, false).into())).await;
    let _ = vnc.close().await;
}
