//! A macOS lease: a lume VM plus the VNC connection that drives it.
//!
//! The Linux equivalent is [`crate::session::Session`], which runs the driver
//! *inside* the guest through `docker exec`. macOS cannot do that -- see
//! `docs/MACOS.md` -- so the same protocol actions are driven from here over
//! VNC instead. The seam the rest of the node sees is identical: start, exec a
//! batch, stop.

use std::time::Duration;

use berthos_protocol::{Ack, AckKind, AckResult, ActionBatch, Frame, FrameKind, LeaseRequest};
use tokio::net::TcpStream;
use vnc::{VncConnector, VncEncoding, VncEvent, X11Event, client::VncClient};

use crate::action::{FRAME_HEIGHT, FRAME_WIDTH, skipped};
use crate::error::{Error, Result};
use crate::id::new_id;
use crate::lume;
use crate::session::{ExecOutput, workspace_id_from_req};
use crate::vnc::{Backing, Framebuffer, Step, steps_for};

/// How long to wait for a cloned VM to boot far enough to serve VNC.
const BOOT_WAIT: Duration = Duration::from_secs(240);

/// How long to wait for the server to answer a framebuffer request.
const FRAME_WAIT: Duration = Duration::from_secs(20);

pub struct MacSession {
    session_id: String,
    workspace_id: String,
    vm: String,
    vnc: VncClient,
    fb: Framebuffer,
    backing: Backing,
    viewer_port: Option<u16>,
    last_frame: Option<Frame>,
    stopped: bool,
}

impl MacSession {
    pub async fn start(req: &LeaseRequest) -> Result<Self> {
        if lume::running_count().await? >= lume::MACOS_MAX_CONCURRENT {
            return Err(Error::Guest(format!(
                "this node already runs {} macOS guests; Apple's Virtualization \
                 framework refuses a third (EULA 2.B(iii))",
                lume::MACOS_MAX_CONCURRENT
            )));
        }

        let session_id = new_id("s");
        let workspace_id = workspace_id_from_req(req);
        let vm = lume::vm_name(&session_id);

        lume::run(&lume::clone_argv(lume::BASE_VM, &vm)).await?;

        // Anything after the clone leaves a VM behind if it fails, and a
        // half-created clone still costs its whole disk. Cleanup is awaited
        // here rather than left to Drop: Drop can only spawn, and a spawned
        // delete loses the race with runtime shutdown -- which is how the first
        // failure of this path leaked a 20GB clone.
        match Self::boot(&vm, &workspace_id).await {
            Ok((vnc, addr, width, height)) => Ok(Self {
                session_id,
                workspace_id,
                vm,
                vnc,
                fb: Framebuffer::new(width, height),
                backing: Backing::new(width, height),
                viewer_port: addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok()),
                last_frame: None,
                stopped: false,
            }),
            Err(e) => {
                teardown(&vm).await;
                Err(e)
            }
        }
    }

    /// Everything between a fresh clone and a usable connection.
    async fn boot(vm: &str, workspace_id: &str) -> Result<(VncClient, String, u16, u16)> {
        // Berth hands every agent the same frame size, and the guest's own
        // resolution decides the backing scale, so this is not cosmetic: at the
        // stock 1024x768 the framebuffer is 4:3 against a 16:10 frame and no
        // uniform mapping exists.
        lume::run(&lume::display_argv(vm)).await?;

        // lume refuses to start with a --shared-dir that does not exist, and
        // reports it only in the VM's own log -- so the lease otherwise fails
        // four minutes later as "never reported a VNC endpoint".
        let workspace = lume::workspace_dir(&lume::berth_home(), workspace_id);
        std::fs::create_dir_all(&workspace)
            .map_err(|e| Error::Guest(format!("workspace {}: {e}", workspace.display())))?;

        lume::run(&lume::run_argv(vm, &workspace)).await?;

        // Wait for the guest to finish booting before handing the lease over.
        // Resolution is not the signal: the framebuffer switches to the
        // configured size partway through boot, so a lease that waits only for
        // that hands the agent a screenshot of the Apple logo and a progress
        // bar. sshd answering means macOS is actually up.
        await_boot(vm).await?;

        let (addr, password) = await_vnc(vm).await?;
        let vnc = connect(&addr, &password).await?;
        let (width, height) = await_desktop(&vnc).await?;
        Ok((vnc, addr, width, height))
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn vm_name(&self) -> &str {
        &self.vm
    }

    pub fn viewer_port(&self) -> Option<u16> {
        self.viewer_port
    }

    pub fn last_frame(&self) -> Option<&Frame> {
        self.last_frame.as_ref()
    }

    pub async fn exec(&mut self, batch: ActionBatch) -> Result<ExecOutput> {
        if self.stopped {
            return Err(Error::Stopped);
        }
        let mut results = Vec::with_capacity(batch.items.len());
        let mut frames = Vec::new();
        let mut skip = false;

        for (i, item) in batch.items.iter().enumerate() {
            let i = i as u32;
            if skip {
                results.push(skipped(i));
                continue;
            }
            match steps_for(item) {
                Ok(steps) => match self.run_steps(&steps).await {
                    Ok(frame) => {
                        let has_frame = frame.is_some();
                        if let Some(frame) = frame {
                            self.last_frame = Some(frame.clone());
                            frames.push(frame);
                        }
                        results.push(AckResult {
                            i,
                            ok: true,
                            frame: has_frame,
                            error: None,
                        });
                    }
                    Err(e) => {
                        results.push(AckResult {
                            i,
                            ok: false,
                            frame: false,
                            error: Some(e.to_string()),
                        });
                        skip = true;
                    }
                },
                Err(error) => {
                    // A batch is ordered; once one item fails the rest would act
                    // on a screen the agent has not seen.
                    results.push(AckResult {
                        i,
                        ok: false,
                        frame: false,
                        error: Some(error),
                    });
                    skip = true;
                }
            }
        }

        Ok(ExecOutput {
            ack: Ack {
                kind: AckKind::Ack,
                id: batch.id,
                results,
            },
            frames,
        })
    }

    /// Perform one action's steps, returning a frame if it asked for one.
    async fn run_steps(&mut self, steps: &[Step]) -> Result<Option<Frame>> {
        let mut frame = None;
        for step in steps {
            match step {
                Step::Move { x, y } => {
                    let (fx, fy) = self.backing.to_framebuffer(*x, *y);
                    self.send(X11Event::PointerEvent((fx, fy, 0u8).into()))
                        .await?;
                }
                Step::Buttons { x, y, mask } => {
                    let (fx, fy) = self.backing.to_framebuffer(*x, *y);
                    self.send(X11Event::PointerEvent((fx, fy, *mask).into()))
                        .await?;
                }
                Step::Key { keysym, down } => {
                    self.send(X11Event::KeyEvent((*keysym, *down).into()))
                        .await?;
                }
                Step::Pause(d) => tokio::time::sleep(*d).await,
                Step::Frame => frame = Some(self.capture().await?),
            }
        }
        Ok(frame)
    }

    async fn send(&self, event: X11Event) -> Result<()> {
        self.vnc
            .input(event)
            .await
            .map_err(|e| Error::Guest(format!("vnc input: {e}")))
    }

    /// Pull a fresh frame and encode it at berth's frame size.
    async fn capture(&mut self) -> Result<Frame> {
        // FullRefresh, not Refresh: an incremental request may legitimately
        // return nothing, and handing back a stale surface would show the agent
        // a screen that no longer exists.
        self.send(X11Event::FullRefresh).await?;
        let deadline = tokio::time::Instant::now() + FRAME_WAIT;
        let mut painted = 0;
        let mut quiet: Option<tokio::time::Instant> = None;
        while tokio::time::Instant::now() < deadline {
            match self.vnc.poll_event().await {
                Ok(Some(VncEvent::RawImage(r, data))) if !data.is_empty() => {
                    self.fb
                        .paint(r.x, r.y, r.width, r.height, &data)
                        .map_err(Error::Guest)?;
                    painted += 1;
                    quiet = None;
                }
                Ok(Some(_)) => quiet = None,
                Ok(None) => {
                    let now = tokio::time::Instant::now();
                    match quiet {
                        Some(since) if painted > 0 && now - since > Duration::from_millis(700) => {
                            break;
                        }
                        Some(_) => {}
                        None => quiet = Some(now),
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(e) => return Err(Error::Guest(format!("vnc: {e}"))),
            }
        }
        if painted == 0 {
            return Err(Error::Guest("vnc: guest sent no framebuffer".into()));
        }
        let data = self.fb.to_png().map_err(Error::Guest)?;
        Ok(Frame {
            kind: FrameKind::Frame,
            session_id: self.session_id.clone(),
            ts: now_ts(),
            width: FRAME_WIDTH,
            height: FRAME_HEIGHT,
            mime: "image/png".into(),
            data,
            cursor: None,
        })
    }

    pub async fn stop(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        let _ = self.vnc.close().await;
        teardown(&self.vm).await;
        Ok(())
    }
}

/// Stop, then delete, a per-session clone.
///
/// Both, in that order. lume refuses to delete a running VM ("Stop it first"),
/// so deleting alone silently leaves the clone running -- holding its whole
/// disk and one of the two macOS slots Apple allows. Errors are swallowed
/// because this runs on teardown paths that already have a reason to report.
async fn teardown(vm: &str) {
    let _ = lume::run(&lume::stop_argv(vm)).await;
    let _ = lume::run(&lume::delete_argv(vm)).await;
}

/// Wait until the guest has actually drawn its desktop.
///
/// Two weaker signals were tried and both hand the agent a screenshot of the
/// Apple logo and a progress bar:
///
/// - **Resolution.** The framebuffer switches to the configured size partway
///   through boot, long before anything is drawn.
/// - **sshd answering.** SSH comes up before the GUI session does.
///
/// The Dock running is the first thing that actually means "there is a desktop
/// here". This logs into the guest with lume's documented default credentials,
/// which is a readiness probe rather than a capability -- berth treats guest
/// SSH as reachable by anyone who can reach the VM, see docs/MACOS.md.
async fn await_boot(vm: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + BOOT_WAIT;
    while tokio::time::Instant::now() < deadline {
        if lume::run(&lume::ssh_argv(vm, &["pgrep", "-x", "Dock"]))
            .await
            .is_ok_and(|out| !out.trim().is_empty())
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    Err(Error::ReadyTimeout {
        last_stderr: format!("{vm} never reached a desktop"),
    })
}

/// Wait for lume to report a VNC endpoint for this VM.
///
/// Read from `lume ls` and matched by name. `lume get <name>` returns an array
/// of *every* VM, so scanning its text for the first `vnc://` can hand back
/// another lease's endpoint -- and this node is allowed two at once.
async fn await_vnc(vm: &str) -> Result<(String, String)> {
    let deadline = tokio::time::Instant::now() + BOOT_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Ok(listed) = lume::run(&lume::ls_argv()).await
            && let Some((addr, password)) = vnc_endpoint_of(&listed, vm)
        {
            return Ok((addr, password));
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    Err(Error::ReadyTimeout {
        last_stderr: format!("{vm} never reported a VNC endpoint"),
    })
}

/// The VNC endpoint lume lists for `vm`, if it has one yet.
pub(crate) fn vnc_endpoint_of(listed: &str, vm: &str) -> Option<(String, String)> {
    let items: serde_json::Value = serde_json::from_str(listed).ok()?;
    let url = items
        .as_array()?
        .iter()
        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(vm))?
        .get("vncUrl")?
        .as_str()?;
    parse_vnc_url(url)
}

/// `vnc://:password@host:port` -> (`host:port`, password).
pub(crate) fn parse_vnc_url(text: &str) -> Option<(String, String)> {
    let start = text.find("vnc://")?;
    let rest = &text[start + "vnc://".len()..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"')
        .unwrap_or(rest.len());
    let (password, hostport) = rest[..end].rsplit_once('@')?;
    if hostport.is_empty() {
        return None;
    }
    Some((
        hostport.to_string(),
        password.trim_start_matches(':').to_string(),
    ))
}

async fn connect(addr: &str, password: &str) -> Result<VncClient> {
    let tcp = TcpStream::connect(addr)
        .await
        .map_err(|e| Error::Guest(format!("vnc connect {addr}: {e}")))?;
    let password = password.to_string();
    VncConnector::new(tcp)
        .set_auth_method(async move { Ok(password) })
        .add_encoding(VncEncoding::Raw)
        // Without the pseudo-encodings lume refuses the client and takes the VM
        // down with it, reporting only that the client is not started.
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .add_encoding(VncEncoding::LastRectPseudo)
        .allow_shared(true)
        .build()
        .map_err(|e| Error::Guest(format!("vnc build: {e}")))?
        .try_start()
        .await
        .map_err(|e| Error::Guest(format!("vnc handshake: {e}")))?
        .finish()
        .map_err(|e| Error::Guest(format!("vnc finish: {e}")))
}

/// Wait until the guest is showing its desktop, not its boot screen.
///
/// A VM answers VNC almost immediately, but the framebuffer it serves during
/// boot is the firmware's -- 1280x720 on this image -- and only becomes the
/// configured resolution once macOS is up. Reading the first resolution
/// therefore measures the wrong thing: the first attempt at this rejected a
/// perfectly good lease because 1280x720 is 16:9 against a 16:10 frame.
///
/// One polling loop, not repeated reads: `SetResolution` arrives when the
/// resolution *changes*, so asking again for "the first resolution" waits for a
/// message that will never be sent twice. `DesktopSizePseudo` is negotiated, so
/// the change reaches this connection and nothing needs reconnecting.
async fn await_desktop(vnc: &VncClient) -> Result<(u16, u16)> {
    let deadline = tokio::time::Instant::now() + BOOT_WAIT;
    let mut nudge = tokio::time::Instant::now();
    let mut latest: Option<(u16, u16)> = None;

    vnc.input(X11Event::FullRefresh)
        .await
        .map_err(|e| Error::Guest(format!("vnc refresh: {e}")))?;

    while tokio::time::Instant::now() < deadline {
        match vnc.poll_event().await {
            Ok(Some(VncEvent::SetResolution(s))) => {
                let size = (s.width, s.height);
                latest = Some(size);
                if Backing::new(size.0, size.1).is_uniform() {
                    return Ok(size);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(e) => return Err(Error::Guest(format!("vnc: {e}"))),
        }
        // Keep asking, or the server has no reason to tell us anything.
        if tokio::time::Instant::now() >= nudge {
            let _ = vnc.input(X11Event::FullRefresh).await;
            nudge = tokio::time::Instant::now() + Duration::from_secs(5);
        }
    }

    Err(match latest {
        Some((w, h)) => Error::Guest(format!(
            "guest settled at {w}x{h}, which does not map uniformly onto berth's \
             {FRAME_WIDTH}x{FRAME_HEIGHT} frame; check `lume set --display`"
        )),
        None => Error::Guest("vnc: guest never reported a resolution".into()),
    })
}

fn now_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vnc_url_is_read_out_of_lume_output() {
        let text = "berth-x macOS 4 running vnc://:lotus-echo@127.0.0.1:51376";
        let (addr, password) = parse_vnc_url(text).expect("parsed");
        assert_eq!(addr, "127.0.0.1:51376");
        assert_eq!(password, "lotus-echo");
    }

    const LISTED: &str = r#"[
      {"name":"berth-macos-base","status":"stopped","vncUrl":null},
      {"name":"berth-s_one","status":"running","vncUrl":"vnc://:pw-one@127.0.0.1:51377"},
      {"name":"berth-s_two","status":"running","vncUrl":"vnc://:pw-two@127.0.0.1:51378"}
    ]"#;

    #[test]
    fn the_endpoint_belongs_to_the_vm_that_was_asked_for() {
        // Two concurrent guests are allowed, so picking "the first vnc:// in
        // the output" would hand one lease the other lease's screen.
        let (addr, pw) = vnc_endpoint_of(LISTED, "berth-s_two").expect("found");
        assert_eq!(addr, "127.0.0.1:51378");
        assert_eq!(pw, "pw-two");
    }

    #[test]
    fn a_vm_without_an_endpoint_yet_is_not_ready() {
        // Still booting is not an error; it means keep waiting.
        assert!(vnc_endpoint_of(LISTED, "berth-macos-base").is_none());
        assert!(vnc_endpoint_of(LISTED, "berth-s_missing").is_none());
        assert!(vnc_endpoint_of("not json", "berth-s_one").is_none());
    }

    #[test]
    fn output_without_an_endpoint_yields_nothing() {
        // A stopped VM prints a dash, and treating that as an address would
        // turn "still booting" into a connection error.
        assert!(parse_vnc_url("berth-x macOS 4 stopped -").is_none());
        assert!(parse_vnc_url("").is_none());
    }
}
