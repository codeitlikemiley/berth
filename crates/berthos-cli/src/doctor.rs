use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::Config;
use crate::error::{Error, Result};

/// Whether the operator is asking to participate as inventory.
///
/// Public intent is a *doctor* question. Listings and settlement live in
/// berth-market; this repo never takes payment. Fail closed: if chassis,
/// wired, or always-on cannot be proven, public is ineligible.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Intent {
    #[default]
    Private,
    Public,
}

/// Attested or observed chassis. Public intent refuses laptop and unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Chassis {
    Server,
    VmHost,
    Laptop,
    Unknown,
}

impl Chassis {
    fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "server" => Self::Server,
            "vm-host" | "vm_host" | "vmhost" => Self::VmHost,
            "laptop" | "notebook" | "portable" => Self::Laptop,
            _ => Self::Unknown,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::VmHost => "vm-host",
            Self::Laptop => "laptop",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug)]
struct Line {
    status: Status,
    detail: String,
}

#[derive(Debug)]
pub(crate) struct DoctorReport {
    lines: Vec<Line>,
}

impl DoctorReport {
    fn failed(&self) -> bool {
        self.lines.iter().any(|l| l.status == Status::Fail)
    }

    fn render(&self) -> String {
        self.lines
            .iter()
            .map(|l| {
                let tag = match l.status {
                    Status::Ok => "ok  ",
                    Status::Warn => "warn",
                    Status::Fail => "fail",
                };
                format!("{tag}  {}", l.detail)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(crate) struct DoctorProbes {
    pub docker: fn() -> std::result::Result<String, String>,
    pub image: fn(&str) -> std::result::Result<String, String>,
    pub cloudflared: fn() -> Option<String>,
    pub chassis: fn() -> Chassis,
    pub wired: fn() -> bool,
    pub always_on: fn() -> bool,
}

impl DoctorProbes {
    fn live() -> Self {
        Self {
            docker: probe_docker,
            image: probe_image,
            cloudflared: probe_cloudflared,
            chassis: probe_chassis,
            wired: probe_wired,
            always_on: probe_always_on,
        }
    }
}

pub(crate) fn run_doctor(home: &Path, intent: Intent) -> Result<String> {
    let image = berthos_node::image_from_env();
    let report = doctor_report(home, &image, intent, &DoctorProbes::live());
    let out = report.render();
    if report.failed() {
        Err(Error::Doctor(out))
    } else {
        Ok(out)
    }
}

pub(crate) fn doctor_report(
    home: &Path,
    image: &str,
    intent: Intent,
    probes: &DoctorProbes,
) -> DoctorReport {
    let mut lines = Vec::new();

    match (probes.docker)() {
        Ok(detail) => lines.push(Line {
            status: Status::Ok,
            detail,
        }),
        Err(detail) => lines.push(Line {
            status: Status::Fail,
            detail,
        }),
    }

    match (probes.image)(image) {
        Ok(detail) => lines.push(Line {
            status: Status::Ok,
            detail,
        }),
        Err(detail) => lines.push(Line {
            status: Status::Fail,
            detail,
        }),
    }

    match probe_home(home) {
        Ok(detail) => lines.push(Line {
            status: Status::Ok,
            detail,
        }),
        Err(detail) => lines.push(Line {
            status: Status::Fail,
            detail,
        }),
    }

    lines.push(probe_pair(home));

    match (probes.cloudflared)() {
        Some(path) => lines.push(Line {
            status: Status::Ok,
            detail: format!("cloudflared {path}"),
        }),
        None => lines.push(Line {
            status: Status::Warn,
            detail:
                "cloudflared not on PATH (optional; needed for berth node up --tunnel cloudflare)"
                    .into(),
        }),
    }

    lines.push(Line {
        status: Status::Ok,
        detail: "host desktop is never driven".into(),
    });

    let chassis = (probes.chassis)();
    let wired = (probes.wired)();
    let always_on = (probes.always_on)();
    lines.extend(public_intent_lines(intent, chassis, wired, always_on));

    DoctorReport { lines }
}

/// Public participation is fail-closed. Missing attestation is a failure, not
/// a skip. Private loopback on a laptop chassis that still leases an isolated
/// guest remains allowed.
fn public_intent_lines(
    intent: Intent,
    chassis: Chassis,
    wired: bool,
    always_on: bool,
) -> Vec<Line> {
    match intent {
        Intent::Private => vec![
            Line {
                status: Status::Ok,
                detail: match chassis {
                    Chassis::Laptop => {
                        "chassis laptop allowed only as a private loopback host; the leased thing is still an isolated guest".into()
                    }
                    Chassis::Unknown => {
                        "chassis unattested; acceptable for private loopback only".into()
                    }
                    Chassis::Server | Chassis::VmHost => {
                        format!("chassis {} (dedicated host, not a daily-driver)", chassis.as_str())
                    }
                },
            },
            Line {
                status: Status::Ok,
                detail: "private loopback does not require wired/always-on (still required to go public)".into(),
            },
        ],
        Intent::Public => {
            let mut lines = Vec::new();
            lines.push(match chassis {
                Chassis::Server | Chassis::VmHost => Line {
                    status: Status::Ok,
                    detail: format!(
                        "chassis {} (dedicated host, not a daily-driver)",
                        chassis.as_str()
                    ),
                },
                Chassis::Laptop => Line {
                    status: Status::Fail,
                    detail: "never accept a personal laptop or daily-driver as a public node"
                        .into(),
                },
                Chassis::Unknown => Line {
                    status: Status::Fail,
                    detail: "public participation requires an attested chassis (server or vm-host); unknown fails closed".into(),
                },
            });
            if always_on && wired {
                lines.push(Line {
                    status: Status::Ok,
                    detail: "advertised wired and always-on".into(),
                });
            } else {
                lines.push(Line {
                    status: Status::Fail,
                    detail: format!(
                        "public node must advertise wired+always-on (always_on={always_on}, wired={wired}); lid-close is not an SLA"
                    ),
                });
            }
            lines
        }
    }
}

fn probe_docker() -> std::result::Result<String, String> {
    match Command::new("docker")
        .args(["info", "-f", "{{.ServerVersion}}"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if v.is_empty() {
                Ok("docker".into())
            } else {
                Ok(format!("docker {v}"))
            }
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                Err("docker not reachable".into())
            } else {
                Err(format!("docker not reachable: {err}"))
            }
        }
        Err(_) => Err("docker not reachable; install Docker Desktop or OrbStack".into()),
    }
}

/// Existence is not the property that matters: an image built before the egress
/// filter landed inspects fine and applies no filter. Require the build label.
fn probe_image(name: &str) -> std::result::Result<String, String> {
    let rebuild = format!("docker build -t {name} images/linux-xfce");
    let out = match Command::new("docker")
        .args([
            "image",
            "inspect",
            "-f",
            &format!(
                "{{{{index .Config.Labels \"{}\"}}}}",
                berthos_node::EGRESS_LABEL
            ),
            name,
        ])
        .output()
    {
        Ok(out) if out.status.success() => out,
        _ => return Err(format!("image {name} not found; {rebuild}")),
    };
    // `docker inspect -f` prints "<no value>" for a missing label, not an error.
    match String::from_utf8_lossy(&out.stdout).trim() {
        v if v == berthos_node::EGRESS_VERSION => Ok(format!("image {name} (egress v{v})")),
        "" | "<no value>" => Err(format!(
            "image {name} predates the egress filter (no {} label); {rebuild}",
            berthos_node::EGRESS_LABEL
        )),
        v => Err(format!(
            "image {name} is egress v{v}, this berth expects v{}; {rebuild}",
            berthos_node::EGRESS_VERSION
        )),
    }
}

fn probe_cloudflared() -> Option<String> {
    if let Some(path) = std::env::var_os("BERTH_CLOUDFLARED") {
        let path = PathBuf::from(path);
        return path.is_file().then(|| path.display().to_string());
    }
    find_on_path("cloudflared").map(|p| p.display().to_string())
}

/// Chassis is attested (`BERTH_CHASSIS`) or observed (DMI). Missing is
/// `unknown`, which fails public intent rather than being skipped.
fn probe_chassis() -> Chassis {
    if let Ok(raw) = std::env::var("BERTH_CHASSIS") {
        return Chassis::parse(&raw);
    }
    read_dmi_chassis().unwrap_or(Chassis::Unknown)
}

fn read_dmi_chassis() -> Option<Chassis> {
    let raw = std::fs::read_to_string("/sys/class/dmi/id/chassis_type").ok()?;
    // SMBIOS chassis types: 8/9/10/14 are portable; 17/23 are servers.
    // Anything else stays unknown so public intent fails closed.
    match raw.trim() {
        "8" | "9" | "10" | "14" => Some(Chassis::Laptop),
        "17" | "23" => Some(Chassis::Server),
        _ => None,
    }
}

fn probe_wired() -> bool {
    env_flag("BERTH_WIRED").unwrap_or(false)
}

fn probe_always_on() -> bool {
    env_flag("BERTH_ALWAYS_ON").unwrap_or(false)
}

fn env_flag(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let candidate = dir.join(name);
        candidate.is_file().then_some(candidate)
    })
}

fn probe_home(home: &Path) -> std::result::Result<String, String> {
    fs::create_dir_all(home)
        .map_err(|e| format!("BERTH_HOME {} not writable: {e}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(home)
            .map_err(|e| format!("BERTH_HOME {} not writable: {e}", home.display()))?
            .permissions();
        perms.set_mode(0o700);
        fs::set_permissions(home, perms)
            .map_err(|e| format!("BERTH_HOME {} not writable: {e}", home.display()))?;
    }
    let probe = home.join(format!(".doctor-write.{}", std::process::id()));
    write_probe(&probe).map_err(|e| {
        let _ = fs::remove_file(&probe);
        format!("BERTH_HOME {} not writable: {e}", home.display())
    })?;
    let _ = fs::remove_file(&probe);
    Ok(format!("BERTH_HOME {} writable", home.display()))
}

fn write_probe(path: &Path) -> std::io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(path)?;
    file.write_all(b"ok\n")?;
    file.sync_all()
}

fn probe_pair(home: &Path) -> Line {
    match Config::load(home) {
        Err(err) => Line {
            status: Status::Fail,
            detail: format!("config.toml: {err}"),
        },
        Ok(cfg) if cfg.nodes.is_empty() => Line {
            status: Status::Warn,
            detail: "no paired node; run berth pair --url http://127.0.0.1:7432 --code <code>"
                .into(),
        },
        Ok(cfg) => {
            let mut names = Vec::new();
            for (name, node) in &cfg.nodes {
                if node.token.trim().is_empty() {
                    return Line {
                        status: Status::Fail,
                        detail: format!("node {name} has no token; run berth pair"),
                    };
                }
                names.push(name.as_str());
            }
            let label = if names.len() == 1 {
                "paired node"
            } else {
                "paired nodes"
            };
            Line {
                status: Status::Ok,
                detail: format!("{label} {}", names.join(", ")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::NodeConfig;

    fn docker_ok() -> std::result::Result<String, String> {
        Ok("docker 27.0".into())
    }
    fn docker_fail() -> std::result::Result<String, String> {
        Err("docker not reachable; install Docker Desktop or OrbStack".into())
    }
    fn image_ok(_: &str) -> std::result::Result<String, String> {
        Ok("image berthos-linux-xfce:dev".into())
    }
    fn image_fail(name: &str) -> std::result::Result<String, String> {
        Err(format!("image {name} not found"))
    }
    fn no_cf() -> Option<String> {
        None
    }
    fn cf_ok() -> Option<String> {
        Some("/usr/local/bin/cloudflared".into())
    }

    fn chassis_vm_host() -> Chassis {
        Chassis::VmHost
    }
    fn chassis_laptop() -> Chassis {
        Chassis::Laptop
    }
    fn chassis_unknown() -> Chassis {
        Chassis::Unknown
    }
    fn wired_yes() -> bool {
        true
    }
    fn wired_no() -> bool {
        false
    }
    fn always_on_yes() -> bool {
        true
    }
    fn always_on_no() -> bool {
        false
    }

    fn ok_probes() -> DoctorProbes {
        DoctorProbes {
            docker: docker_ok,
            image: image_ok,
            cloudflared: no_cf,
            chassis: chassis_vm_host,
            wired: wired_yes,
            always_on: always_on_yes,
        }
    }

    fn laptop_private_probes() -> DoctorProbes {
        DoctorProbes {
            docker: docker_ok,
            image: image_ok,
            cloudflared: no_cf,
            chassis: chassis_laptop,
            wired: wired_no,
            always_on: always_on_no,
        }
    }

    #[test]
    fn unpaired_is_warn_and_exit_ok() {
        let dir = tempfile::tempdir().unwrap();
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Private,
            &ok_probes(),
        );
        let out = report.render();
        assert!(!report.failed(), "{out}");
        assert!(out.contains("warn  no paired node"), "{out}");
        assert!(out.contains("ok    host desktop is never driven"), "{out}");
        assert!(out.contains("ok    docker 27.0"), "{out}");
        assert!(out.contains("cloudflared not on PATH"), "{out}");
        assert!(!out.contains("brt_"), "{out}");
    }

    #[test]
    fn paired_node_ok_does_not_print_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.nodes.insert(
            "home-nuc".into(),
            NodeConfig {
                url: "http://127.0.0.1:7432".into(),
                token: "brt_secret".into(),
            },
        );
        cfg.save(dir.path()).unwrap();
        let probes = DoctorProbes {
            docker: docker_ok,
            image: image_ok,
            cloudflared: cf_ok,
            chassis: chassis_vm_host,
            wired: wired_yes,
            always_on: always_on_yes,
        };
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Private,
            &probes,
        );
        let out = report.render();
        assert!(!report.failed(), "{out}");
        assert!(out.contains("ok    paired node home-nuc"), "{out}");
        assert!(
            out.contains("ok    cloudflared /usr/local/bin/cloudflared"),
            "{out}"
        );
        assert!(!out.contains("brt_secret"), "{out}");
    }

    #[test]
    fn empty_token_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.nodes.insert(
            "default".into(),
            NodeConfig {
                url: "http://127.0.0.1:7432".into(),
                token: "  ".into(),
            },
        );
        cfg.save(dir.path()).unwrap();
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Private,
            &ok_probes(),
        );
        assert!(report.failed());
        let out = report.render();
        assert!(out.contains("fail  node default has no token"), "{out}");
        assert!(!out.contains("brt_"), "{out}");
    }

    #[test]
    fn docker_or_image_fail_is_nonzero() {
        let dir = tempfile::tempdir().unwrap();
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Private,
            &DoctorProbes {
                docker: docker_fail,
                image: image_ok,
                cloudflared: no_cf,
                chassis: chassis_vm_host,
                wired: wired_yes,
                always_on: always_on_yes,
            },
        );
        assert!(report.failed());
        assert!(report.render().contains("fail  docker not reachable"));

        let report = doctor_report(
            dir.path(),
            "missing:tag",
            Intent::Private,
            &DoctorProbes {
                docker: docker_ok,
                image: image_fail,
                cloudflared: no_cf,
                chassis: chassis_vm_host,
                wired: wired_yes,
                always_on: always_on_yes,
            },
        );
        assert!(report.failed());
        assert!(
            report
                .render()
                .contains("fail  image missing:tag not found")
        );
    }

    #[cfg(unix)]
    #[test]
    fn unwritable_home_fails() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("locked");
        fs::create_dir(&parent).unwrap();
        let mut perms = fs::metadata(&parent).unwrap().permissions();
        perms.set_mode(0o500);
        fs::set_permissions(&parent, perms).unwrap();
        let home = parent.join("berth");
        let report = doctor_report(
            &home,
            "berthos-linux-xfce:dev",
            Intent::Private,
            &ok_probes(),
        );
        let mut perms = fs::metadata(&parent).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&parent, perms).unwrap();
        assert!(report.failed(), "{}", report.render());
        assert!(
            report.render().contains("not writable"),
            "{}",
            report.render()
        );
    }

    /// Negative control: the same laptop chassis that is allowed for a
    /// private loopback guest must fail closed when the operator asks for
    /// public participation.
    #[test]
    fn public_laptop_chassis_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let private = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Private,
            &laptop_private_probes(),
        );
        assert!(!private.failed(), "{}", private.render());
        assert!(
            private
                .render()
                .contains("chassis laptop allowed only as a private loopback host"),
            "{}",
            private.render()
        );

        let public = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Public,
            &laptop_private_probes(),
        );
        assert!(public.failed(), "{}", public.render());
        assert!(
            public
                .render()
                .contains("never accept a personal laptop or daily-driver as a public node"),
            "{}",
            public.render()
        );
    }

    #[test]
    fn public_unknown_chassis_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let probes = DoctorProbes {
            docker: docker_ok,
            image: image_ok,
            cloudflared: no_cf,
            chassis: chassis_unknown,
            wired: wired_yes,
            always_on: always_on_yes,
        };
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Public,
            &probes,
        );
        assert!(report.failed(), "{}", report.render());
        assert!(
            report.render().contains("unknown fails closed"),
            "{}",
            report.render()
        );
    }

    #[test]
    fn public_requires_wired_always_on() {
        let dir = tempfile::tempdir().unwrap();
        let probes = DoctorProbes {
            docker: docker_ok,
            image: image_ok,
            cloudflared: no_cf,
            chassis: chassis_vm_host,
            wired: wired_no,
            always_on: always_on_no,
        };
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Public,
            &probes,
        );
        assert!(report.failed(), "{}", report.render());
        assert!(
            report.render().contains("wired+always-on"),
            "{}",
            report.render()
        );
    }

    #[test]
    fn public_dedicated_host_passes_when_attested() {
        let dir = tempfile::tempdir().unwrap();
        let report = doctor_report(
            dir.path(),
            "berthos-linux-xfce:dev",
            Intent::Public,
            &ok_probes(),
        );
        let out = report.render();
        assert!(!report.failed(), "{out}");
        assert!(out.contains("advertised wired and always-on"), "{out}");
        assert!(out.contains("chassis vm-host"), "{out}");
    }

    #[test]
    fn chassis_parse_is_fail_closed() {
        assert_eq!(Chassis::parse("laptop"), Chassis::Laptop);
        assert_eq!(Chassis::parse("vm-host"), Chassis::VmHost);
        assert_eq!(Chassis::parse("server"), Chassis::Server);
        assert_eq!(Chassis::parse(""), Chassis::Unknown);
        assert_eq!(Chassis::parse("desktop"), Chassis::Unknown);
    }
}
