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
pub const POINTER_SETTLE: Duration = Duration::from_millis(120);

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

/// Press a button at a position, having first let the pointer settle there.
fn press_release(x: u16, y: u16, mask: u8, steps: &mut Vec<Step>) {
    steps.push(Step::Move { x, y });
    steps.push(Step::Pause(POINTER_SETTLE));
    steps.push(Step::Buttons { x, y, mask });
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
