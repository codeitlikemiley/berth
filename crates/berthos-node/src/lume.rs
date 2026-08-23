//! macOS guests through `lume`, which drives Apple's Virtualization.framework.
//!
//! The shape deliberately mirrors [`crate::docker`]: a VM per session, a
//! host directory per workspace, and a name derived from the session id. What
//! does *not* carry over is density. Apple's framework refuses a third
//! concurrent macOS guest -- `VZErrorDomain` code 6, the kernel enforcing
//! EULA 2.B(iii) -- so a Mac node serves at most [`MACOS_MAX_CONCURRENT`]
//! leases no matter how much silicon it has. Scale comes from more Macs, not
//! more guests per Mac.

use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::error::{Error, Result};

/// Apple's hard ceiling on concurrent macOS guests, enforced in the kernel.
///
/// Berth checks this itself so an over-subscribed node answers with an error
/// naming the real limit, instead of a `VZErrorDomain` code surfacing from
/// somewhere deep inside a start that already half-happened.
pub const MACOS_MAX_CONCURRENT: usize = 2;

/// The base image every session VM is cloned from. Pulled once, never run.
pub const BASE_VM: &str = "berth-macos-base";

const LUME_BIN: &str = "lume";

/// How long a single `lume ssh` command may take.
const SSH_TIMEOUT_SECS: u32 = 120;

/// A `lume` invocation with telemetry off.
///
/// Every lume operation POSTs to `eu.i.posthog.com` unless this variable is
/// set -- verified against 0.5.3, where `LUME_TELEMETRY_DEBUG=1` logs
/// `Event sent: lume_operation_completed` on an unset run and nothing on a
/// disabled one. Note `lume config get` reports `Telemetry enabled: true`
/// either way, so the config output is not evidence that it is off.
///
/// Without this, berth would emit an event to a third party on every lease
/// start and stop -- leaking lease cadence from a product whose entire pitch
/// is isolation. Construct every lume command through here.
fn lume() -> Command {
    let mut cmd = Command::new(LUME_BIN);
    cmd.env("LUME_TELEMETRY_ENABLED", "false");
    cmd
}

/// `$BERTH_HOME`, or `~/.berth`.
///
/// The same directory the node keeps its database and rclone config in, so a
/// macOS workspace lives beside everything else a node owns.
pub fn berth_home() -> PathBuf {
    match std::env::var_os("BERTH_HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".berth"),
    }
}

/// VM name for a session, e.g. `berth-s_01H...`.
///
/// Apple VM names are a filesystem directory under `~/.lume`, so the same
/// sanitizing concern as Docker applies: anything that is not clearly safe
/// gets replaced rather than passed through.
pub fn vm_name(session_id: &str) -> String {
    namespaced("berth-", session_id)
}

/// Host directory shared into the guest, one per workspace.
///
/// The Linux path uses a named Docker volume; there is no equivalent for a
/// VM, so a workspace is a real directory under `$BERTH_HOME`. It persists
/// across leases for the same reason the volume does.
pub fn workspace_dir(home: &Path, workspace_id: &str) -> PathBuf {
    home.join("macos-workspaces")
        .join(namespaced("ws-", workspace_id))
}

fn namespaced(prefix: &str, id: &str) -> String {
    let safe = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.');
    if safe && !id.is_empty() && id.len() <= 64 {
        return format!("{prefix}{id}");
    }
    let mut body: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    body.push('-');
    body.push_str(&short_hash(id.as_bytes()));
    format!("{prefix}{body}")
}

/// Distinguishes two ids that sanitize to the same body.
fn short_hash(bytes: &[u8]) -> String {
    // FNV-1a: the only requirement is that different ids land on different
    // names, not that it resists anything.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:08x}")
}

/// `lume clone <base> <name>` -- how a session VM comes into being.
///
/// Cloning rather than creating, because a fresh `lume create` installs macOS
/// from an IPSW and takes tens of minutes; a clone is a copy of a prepared
/// image. Note Apple requires concurrent guests to have *different* machine
/// ids, so two clones running at once is the case worth testing, not one.
pub fn clone_argv(base: &str, name: &str) -> Vec<String> {
    vec!["clone".into(), base.into(), name.into()]
}

/// `lume run --detach --display none --shared-dir <dir>:rw <name>`.
///
/// `--display none` still leaves the VNC server up, which is what the viewer
/// attaches to; it only suppresses a window on the node's own desktop. A node
/// that opened a window per lease would be driving the operator's screen,
/// which is the one thing berth promises never to do.
pub fn run_argv(name: &str, shared_dir: &Path) -> Vec<String> {
    vec![
        "run".into(),
        "--detach".into(),
        "--display".into(),
        "none".into(),
        "--shared-dir".into(),
        format!("{}:rw", shared_dir.display()),
        name.into(),
    ]
}

/// `lume ssh <name> <command...>` -- the macOS equivalent of `docker exec`.
pub fn ssh_argv(name: &str, command: &[&str]) -> Vec<String> {
    let mut argv = vec![
        "ssh".into(),
        name.into(),
        "--timeout".into(),
        SSH_TIMEOUT_SECS.to_string(),
        // Without this separator lume parses the command's own flags as its
        // own and answers with a usage message -- so the command never runs,
        // and the caller sees a timeout rather than an error.
        "--".into(),
    ];
    argv.extend(command.iter().map(|c| (*c).to_string()));
    argv
}

/// `lume get <name> --format json`.
pub fn get_argv(name: &str) -> Vec<String> {
    vec!["get".into(), name.into(), "--format".into(), "json".into()]
}

/// `lume stop <name>`.
///
/// Required before delete: lume refuses to remove a running VM with
/// "Stop it first", so a teardown that only deletes leaves the clone -- and its
/// whole disk -- behind, and counts against Apple's two-guest ceiling forever.
pub fn stop_argv(name: &str) -> Vec<String> {
    vec!["stop".into(), name.into()]
}

/// `lume delete <name> --force`.
pub fn delete_argv(name: &str) -> Vec<String> {
    vec!["delete".into(), name.into(), "--force".into()]
}

/// `lume ls --format json`.
pub fn ls_argv() -> Vec<String> {
    vec!["ls".into(), "--format".into(), "json".into()]
}

/// Run a lume subcommand and return stdout, or the command's own stderr.
pub async fn run(argv: &[String]) -> Result<String> {
    let out = lume()
        .args(argv)
        .output()
        .await
        .map_err(|e| Error::Guest(format!("lume {}: {e}", argv.first().map_or("", |s| s))))?;
    if !out.status.success() {
        return Err(Error::Guest(format!(
            "lume {} failed: {}",
            argv.first().map_or("", |s| s),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// How many macOS guests are running right now.
///
/// Counted from lume rather than from berth's own table, so a VM someone
/// started by hand still counts against Apple's ceiling -- which it does, and
/// berth's table would not know about it.
pub async fn running_count() -> Result<usize> {
    Ok(count_running(&run(&ls_argv()).await?))
}

/// Running guests in `lume ls --format json` output.
///
/// The field is `status`, not `state`. Getting that wrong is silent: every VM
/// reads as not-running, the ceiling never trips, and the first symptom is
/// Apple refusing the third guest from inside a start. Tested against captured
/// output for exactly that reason.
fn count_running(listed: &str) -> usize {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(listed)
    else {
        return 0;
    };
    items
        .iter()
        .filter(|vm| {
            vm.get("status")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("running"))
        })
        .count()
}

/// Berth renders frames at a fixed size; a guest whose display differs would
/// silently return frames the console lays out wrongly. lume's default is
/// 1024x768, so a session VM has to be told otherwise.
pub fn display_argv(name: &str) -> Vec<String> {
    vec![
        "set".into(),
        name.into(),
        "--display".into(),
        format!(
            "{}x{}",
            crate::action::FRAME_WIDTH,
            crate::action::FRAME_HEIGHT
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_vm_is_named_after_its_session() {
        assert_eq!(vm_name("s_01HTEST"), "berth-s_01HTEST");
    }

    #[test]
    fn names_that_could_escape_the_vm_directory_are_replaced() {
        // ~/.lume/<name> is a real directory; a traversal in the id must not
        // reach outside it.
        let evil = vm_name("../../etc");
        assert!(!evil.contains(".."), "{evil}");
        assert!(!evil.contains('/'), "{evil}");
    }

    #[test]
    fn ids_that_sanitize_alike_still_get_different_names() {
        assert_ne!(vm_name("a/b"), vm_name("a:b"));
    }

    #[test]
    fn a_workspace_directory_is_stable_and_inside_berth_home() {
        let home = Path::new("/tmp/berth-home");
        let dir = workspace_dir(home, "ws_1");
        assert_eq!(dir, workspace_dir(home, "ws_1"));
        assert!(dir.starts_with(home), "{dir:?}");
        assert!(
            !workspace_dir(home, "../escape")
                .to_string_lossy()
                .contains("..")
        );
    }

    #[test]
    fn run_keeps_the_display_off_the_operators_desktop() {
        let argv = run_argv("berth-s_1", Path::new("/tmp/ws"));
        let joined = argv.join(" ");
        assert!(joined.contains("--display none"), "{joined}");
        assert!(joined.contains("--detach"), "{joined}");
        assert!(joined.contains("/tmp/ws:rw"), "{joined}");
    }

    #[test]
    fn ssh_separates_the_command_from_lume_s_own_flags() {
        // `pgrep -x Dock` without a separator makes lume read -x as its flag.
        let argv = ssh_argv("berth-s_1", &["pgrep", "-x", "Dock"]);
        let sep = argv.iter().position(|a| a == "--").expect("separator");
        let cmd = argv.iter().position(|a| a == "pgrep").expect("command");
        assert!(sep < cmd, "{argv:?}");
    }

    #[test]
    fn ssh_passes_the_command_as_separate_arguments() {
        // Not joined into a string: a workspace path with a space in it would
        // otherwise be re-split by the remote shell.
        let argv = ssh_argv("berth-s_1", &["ls", "/Users/lume/My Files"]);
        assert_eq!(argv.last().unwrap(), "/Users/lume/My Files");
    }

    #[test]
    fn running_guests_are_counted_from_real_lume_output() {
        let listed = include_str!("../tests/fixtures/lume_ls.json");
        // One stopped, one running, captured from lume 0.5.3.
        assert_eq!(count_running(listed), 1);
    }

    #[test]
    fn a_missing_or_unparsable_list_counts_as_none_running() {
        assert_eq!(count_running(""), 0);
        assert_eq!(count_running("[]"), 0);
        assert_eq!(count_running("Error: something"), 0);
    }

    #[test]
    fn the_status_field_is_not_called_state() {
        // Guards the exact mistake this had: `state` reads as absent on every
        // VM, so the ceiling silently never trips.
        let listed = include_str!("../tests/fixtures/lume_ls.json");
        let v: serde_json::Value = serde_json::from_str(listed).unwrap();
        let first = &v.as_array().unwrap()[0];
        assert!(first.get("status").is_some());
        assert!(first.get("state").is_none());
    }

    #[test]
    fn a_session_vm_is_told_to_match_berths_frame_size() {
        let argv = display_argv("berth-s_1");
        assert!(
            argv.join(" ").contains(&format!(
                "{}x{}",
                crate::action::FRAME_WIDTH,
                crate::action::FRAME_HEIGHT
            )),
            "{argv:?}"
        );
    }

    #[test]
    fn apples_ceiling_is_two() {
        // Named so that changing it is a deliberate act: the kernel enforces
        // this, and a larger number here just moves the failure later.
        assert_eq!(MACOS_MAX_CONCURRENT, 2);
    }
}
