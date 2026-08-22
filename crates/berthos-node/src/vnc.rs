//! Driving a macOS guest over VNC.
//!
//! Linux guests are driven from *inside* the guest: `action_argv` produces argv
//! for `/usr/local/bin/driver` and `docker exec` runs it. macOS cannot work
//! that way -- every GUI-automation call blocks on a TCC authorization that is
//! requested from a session which cannot present a dialog, so it hangs rather
//! than prompting or denying. See `docs/MACOS.md` for the evidence.
//!
//! So macOS input is driven from the node instead. Events sent to the VM's VNC
//! server arrive as virtual USB HID, which TCC does not apply to -- it is not
//! synthetic `CGEvent` injection, there is nothing to authorize.
//!
//! This module is the mapping half: protocol actions to a flat list of
//! [`Step`]s. It is deliberately free of I/O so the rules below are testable
//! without a VM.

use std::time::Duration;

use berthos_protocol::{Action, Button};

/// Pause between positioning the pointer and pressing a button.
///
/// The guest's pointer is an absolute digitizer, not a relative mouse: it has
/// to register the new position before a button event lands there. Without
/// this, a click is delivered at the *previous* location, which on a fresh
/// session is (0, 0) and hits nothing.
///
/// This is not a papered-over race. It is the documented behaviour of the
/// device, and it is worth knowing that omitting it looks exactly like "VNC
/// input does not work at all" -- the events still arrive (the guest's
/// HIDIdleTime resets), they just land somewhere useless.
pub const POINTER_SETTLE: Duration = Duration::from_millis(800);

/// RFB button-mask bits. Bit 0 is the left button, and so on.
const MASK_NONE: u8 = 0;
const MASK_LEFT: u8 = 1 << 0;
const MASK_MIDDLE: u8 = 1 << 1;
const MASK_RIGHT: u8 = 1 << 2;
const MASK_WHEEL_UP: u8 = 1 << 3;
const MASK_WHEEL_DOWN: u8 = 1 << 4;
const MASK_WHEEL_LEFT: u8 = 1 << 5;
const MASK_WHEEL_RIGHT: u8 = 1 << 6;

/// One primitive the VNC transport can perform.
///
/// Actions become a list of these, so ordering rules -- settle before click,
/// release after press, modifiers down before the key they modify -- live in
/// one place and can be asserted without a running guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Position the pointer without pressing anything.
    Move { x: u16, y: u16 },
    /// Press or release, with the pointer already positioned.
    Buttons { x: u16, y: u16, mask: u8 },
    /// Key down (`down: true`) or up, by X11 keysym.
    Key { keysym: u32, down: bool },
    /// Let the guest catch up.
    Pause(Duration),
    /// Ask for a fresh framebuffer.
    Frame,
}

/// Map a protocol button onto its RFB mask bit.
pub fn button_mask(button: Button) -> u8 {
    match button {
        Button::Left => MASK_LEFT,
        Button::Middle => MASK_MIDDLE,
        Button::Right => MASK_RIGHT,
    }
}

/// Map a key name onto an X11 keysym.
///
/// The accepted spellings mirror `map_key` in the Linux driver exactly, so an
/// agent's `Key { keys: ["ENTER"] }` means the same thing on both guests. A
/// name this does not know is an error rather than a silent no-op: `xdotool`
/// exits 0 on a garbage key name, and that has already hidden one broken
/// mapping in this project.
pub fn keysym(name: &str) -> Result<u32, String> {
    let k: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    let sym = match k.to_ascii_lowercase().as_str() {
        "meta" | "cmd" | "super" | "win" | "windows" => 0xFFEB, // Super_L -> Command
        "ctrl" | "control" => 0xFFE3,
        "alt" | "option" => 0xFFE9,
        "shift" => 0xFFE1,
        "enter" | "return" => 0xFF0D,
        "esc" | "escape" => 0xFF1B,
        "space" => 0x0020,
        "tab" => 0xFF09,
        "backspace" => 0xFF08,
        "delete" | "del" => 0xFFFF,
        "arrow_up" | "arrowup" | "up" => 0xFF52,
        "arrow_down" | "arrowdown" | "down" => 0xFF54,
        "arrow_left" | "arrowleft" | "left" => 0xFF51,
        "arrow_right" | "arrowright" | "right" => 0xFF53,
        "page_up" | "pageup" | "prior" => 0xFF55,
        "page_down" | "pagedown" | "next" => 0xFF56,
        "home" => 0xFF50,
        "end" => 0xFF57,
        other => {
            return function_key(other)
                .or_else(|| single_char(other))
                .ok_or_else(|| format!("vnc: no keysym for key name {name:?}"));
        }
    };
    Ok(sym)
}

/// `f1`..`f12` in any case, matching the Linux driver's `[fF][0-9]|[fF]1[0-2]`.
fn function_key(k: &str) -> Option<u32> {
    let n: u8 = k.strip_prefix('f')?.parse().ok()?;
    (1..=12).contains(&n).then(|| 0xFFBE + u32::from(n) - 1)
}

/// A single printable character is its own keysym for Latin-1.
fn single_char(k: &str) -> Option<u32> {
    let mut chars = k.chars();
    let c = chars.next()?;
    if chars.next().is_some() || !c.is_ascii_graphic() {
        return None;
    }
    Some(c as u32)
}

/// Type one character: press and release its keysym.
fn type_char(c: char, steps: &mut Vec<Step>) {
    // Latin-1 maps directly; anything else uses the RFB unicode range.
    let sym = if (c as u32) < 0x100 {
        c as u32
    } else {
        0x0100_0000 + c as u32
    };
    steps.push(Step::Key {
        keysym: sym,
        down: true,
    });
    steps.push(Step::Key {
        keysym: sym,
        down: false,
    });
}

/// How long a button stays down within a click.
///
/// Press and release in the same instant reaches the guest -- its HIDIdleTime
/// resets -- but does not register as a click, so nothing opens and the failure
/// is invisible. The button has to be held for a perceptible moment.
pub const BUTTON_HOLD: Duration = Duration::from_millis(90);

/// Press a button at a position, having first let the pointer settle there.
fn press_release(x: u16, y: u16, mask: u8, steps: &mut Vec<Step>) {
    steps.push(Step::Move { x, y });
    steps.push(Step::Pause(POINTER_SETTLE));
    steps.push(Step::Buttons { x, y, mask });
    steps.push(Step::Pause(BUTTON_HOLD));
    steps.push(Step::Buttons {
        x,
        y,
        mask: MASK_NONE,
    });
}

fn clamp_xy(xy: [i32; 2]) -> (u16, u16) {
    (
        xy[0].clamp(0, u16::MAX as i32) as u16,
        xy[1].clamp(0, u16::MAX as i32) as u16,
    )
}

/// Turn one protocol action into the steps that perform it.
pub fn steps_for(action: &Action) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    match action {
        Action::Screenshot {} => steps.push(Step::Frame),

        Action::Move { xy } => {
            let (x, y) = clamp_xy(*xy);
            steps.push(Step::Move { x, y });
        }

        Action::Click { button, xy, mods } => {
            let (x, y) = clamp_xy(*xy);
            let held = hold_mods(mods, &mut steps)?;
            press_release(x, y, button_mask(*button), &mut steps);
            release_mods(&held, &mut steps);
        }

        Action::DoubleClick { button, xy } => {
            let (x, y) = clamp_xy(*xy);
            let mask = button_mask(*button);
            steps.push(Step::Move { x, y });
            steps.push(Step::Pause(POINTER_SETTLE));
            for _ in 0..2 {
                steps.push(Step::Buttons { x, y, mask });
                steps.push(Step::Pause(BUTTON_HOLD));
                steps.push(Step::Buttons {
                    x,
                    y,
                    mask: MASK_NONE,
                });
            }
        }

        Action::Drag { path } => {
            let mut points = path.iter().map(|p| clamp_xy(*p));
            let (fx, fy) = points.next().ok_or("vnc: drag needs at least one point")?;
            let mask = MASK_LEFT;
            steps.push(Step::Move { x: fx, y: fy });
            steps.push(Step::Pause(POINTER_SETTLE));
            steps.push(Step::Buttons { x: fx, y: fy, mask });
            // The button stays down through every waypoint: releasing at one
            // and pressing at the next would be a series of clicks, not a drag.
            let mut last = (fx, fy);
            for (x, y) in points {
                steps.push(Step::Buttons { x, y, mask });
                last = (x, y);
            }
            steps.push(Step::Pause(POINTER_SETTLE));
            steps.push(Step::Buttons {
                x: last.0,
                y: last.1,
                mask: MASK_NONE,
            });
        }

        Action::Scroll { xy, dx, dy } => {
            let (x, y) = clamp_xy(*xy);
            steps.push(Step::Move { x, y });
            steps.push(Step::Pause(POINTER_SETTLE));
            let (vertical, horizontal) = (*dy, *dx);
            for _ in 0..vertical.unsigned_abs().min(32) {
                let mask = if vertical < 0 {
                    MASK_WHEEL_UP
                } else {
                    MASK_WHEEL_DOWN
                };
                steps.push(Step::Buttons { x, y, mask });
                steps.push(Step::Buttons {
                    x,
                    y,
                    mask: MASK_NONE,
                });
            }
            for _ in 0..horizontal.unsigned_abs().min(32) {
                let mask = if horizontal < 0 {
                    MASK_WHEEL_LEFT
                } else {
                    MASK_WHEEL_RIGHT
                };
                steps.push(Step::Buttons { x, y, mask });
                steps.push(Step::Buttons {
                    x,
                    y,
                    mask: MASK_NONE,
                });
            }
        }

        Action::Type { text } => {
            for c in text.chars() {
                type_char(c, &mut steps);
            }
        }

        Action::Key { keys, repeat } => {
            let syms: Vec<u32> = keys.iter().map(|k| keysym(k)).collect::<Result<_, _>>()?;
            for _ in 0..(*repeat).max(1) {
                for sym in &syms {
                    steps.push(Step::Key {
                        keysym: *sym,
                        down: true,
                    });
                }
                // Released in reverse so a modifier outlives the key it modifies.
                for sym in syms.iter().rev() {
                    steps.push(Step::Key {
                        keysym: *sym,
                        down: false,
                    });
                }
            }
        }

        Action::HoldKey { keys, ms } => {
            let syms: Vec<u32> = keys.iter().map(|k| keysym(k)).collect::<Result<_, _>>()?;
            for sym in &syms {
                steps.push(Step::Key {
                    keysym: *sym,
                    down: true,
                });
            }
            steps.push(Step::Pause(Duration::from_millis(*ms)));
            for sym in syms.iter().rev() {
                steps.push(Step::Key {
                    keysym: *sym,
                    down: false,
                });
            }
        }

        Action::Wait { ms } => steps.push(Step::Pause(Duration::from_millis(*ms))),

        Action::Zoom { .. } | Action::CursorPosition {} => {
            return Err("vnc: action not supported on the macOS transport yet".into());
        }

        Action::Shell { .. } => {
            return Err("shell is not exposed by the guest driver".into());
        }
    }
    Ok(steps)
}

/// Press modifier keys, returning their keysyms so they can be released.
fn hold_mods(mods: &[String], steps: &mut Vec<Step>) -> Result<Vec<u32>, String> {
    let syms: Vec<u32> = mods.iter().map(|m| keysym(m)).collect::<Result<_, _>>()?;
    for sym in &syms {
        steps.push(Step::Key {
            keysym: *sym,
            down: true,
        });
    }
    Ok(syms)
}

fn release_mods(syms: &[u32], steps: &mut Vec<Step>) {
    for sym in syms.iter().rev() {
        steps.push(Step::Key {
            keysym: *sym,
            down: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(x: i32, y: i32) -> Vec<Step> {
        steps_for(&Action::Click {
            button: Button::Left,
            xy: [x, y],
            mods: vec![],
        })
        .unwrap()
    }

    #[test]
    fn a_click_settles_before_it_presses() {
        // The rule this whole module exists to get right. Pressing without a
        // settle delivers the click at the pointer's previous position, which
        // looks identical to input not working at all.
        let steps = click(53, 24);
        let press = steps
            .iter()
            .position(|s| matches!(s, Step::Buttons { mask, .. } if *mask == MASK_LEFT))
            .expect("a press");
        let settle = steps
            .iter()
            .position(|s| matches!(s, Step::Pause(d) if *d == POINTER_SETTLE))
            .expect("a settle");
        let moved = steps
            .iter()
            .position(|s| matches!(s, Step::Move { .. }))
            .expect("a move");
        assert!(moved < settle && settle < press, "{steps:?}");
    }

    #[test]
    fn every_press_is_released() {
        for steps in [
            click(10, 10),
            steps_for(&Action::DoubleClick {
                button: Button::Right,
                xy: [1, 2],
            })
            .unwrap(),
            steps_for(&Action::Drag {
                path: vec![[0, 0], [5, 5]],
            })
            .unwrap(),
        ] {
            let last_mask = steps
                .iter()
                .rev()
                .find_map(|s| match s {
                    Step::Buttons { mask, .. } => Some(*mask),
                    _ => None,
                })
                .expect("a button step");
            assert_eq!(last_mask, MASK_NONE, "left a button held: {steps:?}");
        }
    }

    #[test]
    fn a_drag_holds_the_button_across_the_move() {
        let steps = steps_for(&Action::Drag {
            path: vec![[0, 0], [40, 40]],
        })
        .unwrap();
        // Releasing at the source and pressing again at the target would be two
        // clicks, which is a different gesture entirely.
        let masks: Vec<u8> = steps
            .iter()
            .filter_map(|s| match s {
                Step::Buttons { mask, .. } => Some(*mask),
                _ => None,
            })
            .collect();
        assert_eq!(masks, vec![MASK_LEFT, MASK_LEFT, MASK_NONE], "{steps:?}");
    }

    #[test]
    fn modifiers_are_released_in_reverse() {
        let steps = steps_for(&Action::Key {
            keys: vec!["ctrl".into(), "shift".into(), "a".into()],
            repeat: 1,
        })
        .unwrap();
        let downs: Vec<u32> = steps
            .iter()
            .filter_map(|s| match s {
                Step::Key { keysym, down: true } => Some(*keysym),
                _ => None,
            })
            .collect();
        let ups: Vec<u32> = steps
            .iter()
            .filter_map(|s| match s {
                Step::Key {
                    keysym,
                    down: false,
                } => Some(*keysym),
                _ => None,
            })
            .collect();
        assert_eq!(downs.len(), 3);
        assert_eq!(ups, downs.iter().rev().copied().collect::<Vec<_>>());
    }

    #[test]
    fn key_names_match_the_linux_driver_spellings() {
        // Same names the agent sends to a Linux guest must work here.
        for (name, want) in [
            ("ENTER", 0xFF0D),
            ("Return", 0xFF0D),
            ("cmd", 0xFFEB),
            ("CMD", 0xFFEB),
            ("ARROW_UP", 0xFF52),
            ("up", 0xFF52),
            ("f1", 0xFFBE),
            ("F12", 0xFFC9),
            ("space", 0x0020),
        ] {
            assert_eq!(keysym(name).unwrap(), want, "for {name}");
        }
    }

    #[test]
    fn an_unknown_key_name_is_an_error_not_a_silent_no_op() {
        // xdotool exits 0 on a garbage key name, which has already hidden a
        // broken mapping in this project once.
        assert!(keysym("TOTALGARBAGE").is_err());
        assert!(keysym("f13").is_err());
        assert!(keysym("").is_err());
    }

    #[test]
    fn scroll_direction_maps_to_distinct_wheel_bits() {
        let up = steps_for(&Action::Scroll {
            xy: [0, 0],
            dx: 0,
            dy: -1,
        })
        .unwrap();
        let down = steps_for(&Action::Scroll {
            xy: [0, 0],
            dx: 0,
            dy: 1,
        })
        .unwrap();
        let mask = |v: &Vec<Step>| {
            v.iter().find_map(|s| match s {
                Step::Buttons { mask, .. } if *mask != MASK_NONE => Some(*mask),
                _ => None,
            })
        };
        assert_eq!(mask(&up), Some(MASK_WHEEL_UP));
        assert_eq!(mask(&down), Some(MASK_WHEEL_DOWN));
        assert_ne!(mask(&up), mask(&down));
    }

    #[test]
    fn shell_stays_refused_on_this_transport_too() {
        let err = steps_for(&Action::Shell { cmd: "id".into() }).unwrap_err();
        assert!(err.contains("shell is not exposed"), "{err}");
    }
}

/// How the guest's framebuffer relates to the frame the agent is shown.
///
/// macOS renders at a backing scale it chooses per resolution: a 1024x768
/// display came back as a 1920x1440 framebuffer (1.875x) and a 1280x800 one as
/// 2048x1280 (1.6x). Both measured over the wire. So the factor cannot be
/// hardcoded -- it has to be derived from the `SetResolution` the server sends.
///
/// Berth shows every agent a [`FRAME_WIDTH`]x[`FRAME_HEIGHT`] frame regardless,
/// the same as a Linux guest, so a coordinate the agent picked off a frame has
/// to be scaled up before it reaches the digitizer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backing {
    pub fb_width: u16,
    pub fb_height: u16,
}

impl Backing {
    pub fn new(fb_width: u16, fb_height: u16) -> Self {
        Self {
            fb_width,
            fb_height,
        }
    }

    /// Scale a frame coordinate up to a framebuffer coordinate.
    ///
    /// Rounded rather than truncated: at 1.6x, truncating puts a click up to a
    /// whole frame-pixel short, which near a control's edge is a miss.
    pub fn to_framebuffer(&self, x: u16, y: u16) -> (u16, u16) {
        let sx = f64::from(self.fb_width) / f64::from(crate::action::FRAME_WIDTH as u16);
        let sy = f64::from(self.fb_height) / f64::from(crate::action::FRAME_HEIGHT as u16);
        (
            (f64::from(x) * sx)
                .round()
                .min(f64::from(self.fb_width - 1)) as u16,
            (f64::from(y) * sy)
                .round()
                .min(f64::from(self.fb_height - 1)) as u16,
        )
    }

    /// True when both axes scale by the same factor.
    ///
    /// If they ever diverge the frame would be distorted and every coordinate
    /// subtly wrong, so this is worth asserting rather than assuming. Both
    /// resolutions measured so far are uniform.
    pub fn is_uniform(&self) -> bool {
        let sx = f64::from(self.fb_width) / f64::from(crate::action::FRAME_WIDTH as u16);
        let sy = f64::from(self.fb_height) / f64::from(crate::action::FRAME_HEIGHT as u16);
        (sx - sy).abs() < 0.01
    }
}

#[cfg(test)]
mod backing_tests {
    use super::*;
    use crate::action::{FRAME_HEIGHT, FRAME_WIDTH};

    #[test]
    fn the_measured_resolutions_scale_uniformly() {
        // Both taken off the wire from a real guest.
        assert!(Backing::new(2048, 1280).is_uniform(), "1280x800 display");
        // 1920x1440 is 4:3 against a 16:10 frame, so it is NOT uniform -- which
        // is exactly why the session VM is told to use 1280x800.
        assert!(!Backing::new(1920, 1440).is_uniform(), "1024x768 display");
    }

    #[test]
    fn frame_origin_and_extent_map_onto_the_framebuffer() {
        let b = Backing::new(2048, 1280);
        assert_eq!(b.to_framebuffer(0, 0), (0, 0));
        // The far corner must stay inside the buffer, never one past it.
        let (x, y) = b.to_framebuffer(FRAME_WIDTH as u16 - 1, FRAME_HEIGHT as u16 - 1);
        assert!(x < 2048 && y < 1280, "({x},{y}) escaped the framebuffer");
    }

    #[test]
    fn a_centre_click_lands_at_the_centre() {
        let b = Backing::new(2048, 1280);
        let (x, y) = b.to_framebuffer(FRAME_WIDTH as u16 / 2, FRAME_HEIGHT as u16 / 2);
        assert_eq!((x, y), (1024, 640));
    }

    #[test]
    fn scaling_rounds_rather_than_truncating() {
        // At 1.6x, truncation loses up to a whole frame pixel, which near the
        // edge of a control is a miss rather than a rounding detail.
        let b = Backing::new(2048, 1280);
        assert_eq!(b.to_framebuffer(1, 0).0, 2); // 1.6 -> 2, not 1
        assert_eq!(b.to_framebuffer(3, 0).0, 5); // 4.8 -> 5, not 4
    }
}

/// Accumulates the rects a VNC server sends into one image.
///
/// RFB delivers a frame as a series of rectangles, not a single buffer, and an
/// incremental refresh only sends what changed -- so the client has to keep the
/// whole surface and paint updates into it. Dropping that state and asking for
/// a full refresh every time would work but costs a full 2048x1280 transfer per
/// screenshot.
pub struct Framebuffer {
    width: u16,
    height: u16,
    /// RGBA, row-major.
    pixels: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; usize::from(width) * usize::from(height) * 4],
        }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// RGBA pixels, row-major. Exposed so a caller can compare regions between
    /// frames -- lume's server answers every request with the whole screen, so
    /// "which rectangle changed" tells you nothing about what the guest did.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Paint one rect. `data` is BGRA, which is what `PixelFormat::bgra` asks
    /// the server for.
    ///
    /// A rect that does not fit is rejected rather than clamped: it means the
    /// resolution changed under us, and painting it anywhere would smear the
    /// wrong pixels into the frame the agent then reasons about.
    pub fn paint(&mut self, x: u16, y: u16, w: u16, h: u16, data: &[u8]) -> Result<(), String> {
        if usize::from(w) * usize::from(h) * 4 > data.len() {
            return Err(format!(
                "vnc: rect {w}x{h} larger than its {} bytes",
                data.len()
            ));
        }
        if x.saturating_add(w) > self.width || y.saturating_add(h) > self.height {
            return Err(format!(
                "vnc: rect {w}x{h} at ({x},{y}) does not fit {}x{}",
                self.width, self.height
            ));
        }
        for row in 0..usize::from(h) {
            let src = row * usize::from(w) * 4;
            let dst = ((usize::from(y) + row) * usize::from(self.width) + usize::from(x)) * 4;
            for col in 0..usize::from(w) {
                let (s, d) = (src + col * 4, dst + col * 4);
                // BGRA on the wire, RGBA in the buffer.
                self.pixels[d] = data[s + 2];
                self.pixels[d + 1] = data[s + 1];
                self.pixels[d + 2] = data[s];
                self.pixels[d + 3] = 0xFF;
            }
        }
        Ok(())
    }

    /// Encode as a PNG at berth's frame size, box-averaging on the way down.
    ///
    /// The agent is shown the same frame size on every OS, so the guest's
    /// backing scale stays an implementation detail of this module rather than
    /// something every adapter has to know about.
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let (tw, th) = (
            crate::action::FRAME_WIDTH as u16,
            crate::action::FRAME_HEIGHT as u16,
        );
        let scaled = self.downscale(tw, th);
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, u32::from(tw), u32::from(th));
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().map_err(|e| format!("png header: {e}"))?;
            writer
                .write_image_data(&scaled)
                .map_err(|e| format!("png data: {e}"))?;
        }
        Ok(out)
    }

    /// Box-average down to `tw`x`th`.
    ///
    /// Averaging rather than nearest-neighbour: at 1.6x, nearest drops 3 of
    /// every 8 source pixels, and thin UI -- one-pixel borders, text stems --
    /// vanishes from the frame the agent is reading.
    fn downscale(&self, tw: u16, th: u16) -> Vec<u8> {
        let mut out = vec![0u8; usize::from(tw) * usize::from(th) * 4];
        let sx = f64::from(self.width) / f64::from(tw);
        let sy = f64::from(self.height) / f64::from(th);
        for ty in 0..usize::from(th) {
            for tx in 0..usize::from(tw) {
                let x0 = (tx as f64 * sx) as usize;
                let y0 = (ty as f64 * sy) as usize;
                let x1 = (((tx + 1) as f64 * sx) as usize)
                    .min(usize::from(self.width))
                    .max(x0 + 1);
                let y1 = (((ty + 1) as f64 * sy) as usize)
                    .min(usize::from(self.height))
                    .max(y0 + 1);
                let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = (y * usize::from(self.width) + x) * 4;
                        if i + 2 < self.pixels.len() {
                            r += u32::from(self.pixels[i]);
                            g += u32::from(self.pixels[i + 1]);
                            b += u32::from(self.pixels[i + 2]);
                            n += 1;
                        }
                    }
                }
                let n = n.max(1);
                let d = (ty * usize::from(tw) + tx) * 4;
                out[d] = (r / n) as u8;
                out[d + 1] = (g / n) as u8;
                out[d + 2] = (b / n) as u8;
                out[d + 3] = 0xFF;
            }
        }
        out
    }
}

#[cfg(test)]
mod framebuffer_tests {
    use super::*;
    use crate::action::{FRAME_HEIGHT, FRAME_WIDTH, PNG_MAGIC};

    #[test]
    fn a_painted_rect_lands_where_it_was_addressed() {
        let mut fb = Framebuffer::new(4, 4);
        // One red pixel (BGRA on the wire) at (2,1).
        fb.paint(2, 1, 1, 1, &[0x00, 0x00, 0xFF, 0xFF]).unwrap();
        let i = (4 + 2) * 4;
        assert_eq!(&fb.pixels[i..i + 4], &[0xFF, 0x00, 0x00, 0xFF]);
        // and nothing else moved
        assert_eq!(&fb.pixels[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn a_rect_that_does_not_fit_is_refused_not_clamped() {
        // Means the resolution changed underneath; painting it anywhere smears
        // wrong pixels into the frame the agent then reasons about.
        let mut fb = Framebuffer::new(4, 4);
        assert!(fb.paint(3, 3, 4, 4, &[0; 64]).is_err());
        assert!(fb.paint(0, 0, 4, 4, &[0, 0, 0, 0]).is_err(), "short data");
    }

    #[test]
    fn a_frame_encodes_as_a_png_at_berths_frame_size() {
        let fb = Framebuffer::new(2048, 1280);
        let png = fb.to_png().expect("encode");
        assert!(png.starts_with(PNG_MAGIC), "not a PNG");
        let dims = crate::action::png_dimensions(&png).expect("dimensions");
        assert_eq!(dims, (FRAME_WIDTH, FRAME_HEIGHT));
    }

    #[test]
    fn downscaling_averages_rather_than_dropping_pixels() {
        // A 2x2 block of one white pixel and three black must come back grey,
        // not white or black: nearest-neighbour would pick one and lose the
        // thin UI that berth's agents read.
        let mut fb = Framebuffer::new(2, 2);
        fb.paint(0, 0, 1, 1, &[0xFF, 0xFF, 0xFF, 0xFF]).unwrap();
        let out = fb.downscale(1, 1);
        assert_eq!(
            out[0], 63,
            "expected the average of one white and three black"
        );
    }
}
