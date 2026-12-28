//! Labencio: route each host operation to its configured provider.
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::PathBuf,
    process::Command,
};
use zeroize::Zeroizing;
mod copy;
#[cfg(all(target_os = "linux", feature = "wallpaper"))]
mod desktop;
mod external;
mod fleet;
mod install;
mod kvm;
mod metrics;
mod network;
mod onboard;
mod pxe;
mod rfb;
mod sync;
mod tls;
mod update;
mod viewer;
mod wake;
mod wsman;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Status,
    PowerOn,
    PowerOff,
    Reboot,
    Bios,
    Kvm,
}
impl Action {
    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "status" => Self::Status,
            "power-on" => Self::PowerOn,
            "power-off" => Self::PowerOff,
            "reboot" => Self::Reboot,
            "bios" => Self::Bios,
            "kvm" => Self::Kvm,
            _ => bail!("Unknown command {s}. See labencio --help"),
        })
    }
    fn mutates(self) -> bool {
        matches!(
            self,
            Self::PowerOn | Self::PowerOff | Self::Reboot | Self::Bios
        )
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    inventory: Option<PathBuf>,
    networks: Option<PathBuf>,
    #[serde(skip)]
    network: Option<network::Network>,
    status_bastion: Option<String>,
    external_router: Option<String>,
    #[serde(default)]
    aliases: BTreeMap<String, String>,
    #[serde(default)]
    hosts: BTreeMap<String, Host>,
    #[serde(default)]
    providers: BTreeMap<String, Provider>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    #[serde(default)]
    hardware: fleet::Hardware,
    ip: Option<Ipv4Addr>,
    user: Option<String>,
    host_key_alias: Option<String>,
    #[serde(default)]
    wake: bool,
    ethernet_mac: Option<String>,
    console: Option<String>,
    power: Option<String>,
    boot: Option<String>,
}
impl Host {
    fn route(&self, a: Action) -> Result<&str> {
        match a {
            Action::Kvm => &self.console,
            Action::Bios => &self.boot,
            _ => &self.power,
        }
        .as_deref()
        .context("No provider configured for this operation")
    }
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Provider {
    Amt {
        address: String,
        #[serde(default = "admin")]
        user: String,
        #[serde(default)]
        allow_plaintext: bool,
        tls_spki_sha256: Option<tls::Pin>,
        keyring: Option<String>,
    },
    External {
        program: PathBuf,
        target: String,
    },
}
fn admin() -> String {
    "admin".to_owned()
}
fn address(value: &str) -> Result<Ipv4Addr> {
    let ip = if let Some(alias) = value.strip_prefix("ssh:") {
        ensure!(
            !alias.is_empty()
                && !alias.starts_with('-')
                && alias
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
            "Invalid SSH alias"
        );
        let out = Command::new("ssh").args(["-G", alias]).output()?;
        ensure!(out.status.success(), "ssh -G failed");
        let raw = String::from_utf8(out.stdout)?;
        ensure!(
            !raw.lines()
                .any(|l| l.starts_with("proxyjump ") && l != "proxyjump none"
                    || l.starts_with("proxycommand ") && l != "proxycommand none"),
            "SSH proxy in use. AMT requires a direct trusted LAN route."
        );
        raw.lines()
            .find_map(|l| l.strip_prefix("hostname "))
            .context("SSH alias missing HostName")?
            .parse::<Ipv4Addr>()?
    } else {
        value.parse::<Ipv4Addr>()?
    };
    ensure!(
        ip.is_private() || ip.is_loopback(),
        "Only private IPv4 addresses supported"
    );
    Ok(ip)
}
impl Config {
    fn amt_links(&self, name: &str) -> String {
        let Some(h) = self.hosts.get(name) else {
            return "-".into();
        };
        let mut urls = std::collections::BTreeSet::new();
        let routes = [&h.console, &h.power, &h.boot];
        for route in routes
            .into_iter()
            .flatten()
            .collect::<std::collections::BTreeSet<_>>()
        {
            if let Some(Provider::Amt {
                address: target,
                allow_plaintext,
                tls_spki_sha256,
                ..
            }) = self.providers.get(route)
            {
                if !allow_plaintext && tls_spki_sha256.is_none() {
                    continue;
                }
                let ip = target
                    .strip_prefix("ssh:")
                    .and_then(|alias| self.hosts.get(alias)?.ip)
                    .or_else(|| address(target).ok());
                urls.insert(match ip {
                    Some(ip) if tls_spki_sha256.is_some() => format!("https://{ip}:16993/"),
                    Some(ip) => format!("http://{ip}:16992/"),
                    None => "unresolved".into(),
                });
            }
        }
        if urls.is_empty() {
            "-".into()
        } else {
            urls.into_iter().collect::<Vec<_>>().join(" ")
        }
    }
}

fn password(user: &str, keyring: Option<&str>) -> Result<Zeroizing<String>> {
    let pw = if let Some(service) = keyring {
        #[cfg(target_os = "macos")]
        let out = Command::new("security")
            .args(["find-generic-password", "-a", user, "-s", service, "-w"])
            .output()?;
        #[cfg(not(target_os = "macos"))]
        let out = Command::new("secret-tool")
            .args(["lookup", "service", service, "user", user])
            .output()?;
        ensure!(
            out.status.success(),
            "Credential lookup failed for {service}"
        );
        let mut pw = Zeroizing::new(
            String::from_utf8(out.stdout)
                .map_err(|_| anyhow::anyhow!("Invalid credential encoding"))?,
        );
        while pw.ends_with(['\n', '\r']) {
            pw.pop();
        }
        pw
    } else {
        Zeroizing::new(rpassword::prompt_password(format!(
            "AMT password for {user}: "
        ))?)
    };
    ensure!(
        !pw.is_empty() && !pw.chars().any(char::is_control),
        "Invalid password"
    );
    Ok(pw)
}
fn config_path() -> Result<PathBuf> {
    Ok(env::var_os("LABENCIO_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").unwrap_or_default())
                .join(".config/labencio/config.toml")
        }))
}
fn read_config(optional: bool) -> Result<Config> {
    let path = config_path()?;
    let mut cfg: Config = match fs::read_to_string(&path) {
        Ok(raw) => toml::from_str(&raw)?,
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                && optional
                && env::var_os("LABENCIO_CONFIG").is_none() =>
        {
            Config {
                inventory: None,
                networks: None,
                network: None,
                status_bastion: None,
                external_router: None,
                aliases: BTreeMap::new(),
                hosts: BTreeMap::new(),
                providers: BTreeMap::new(),
            }
        }
        Err(e) => return Err(e).with_context(|| format!("Read {}", path.display())),
    };
    cfg.load_files(&path)?;
    Ok(cfg)
}
fn run() -> Result<()> {
    let mut args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "update") {
        return update::run(&args[1..]);
    }
    if args.first().is_some_and(|s| s == "install") {
        return install::run(&args[1..]);
    }
    if args == ["--version"] || args == ["-V"] {
        println!("labencio {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.first().is_some_and(|s| s == "sync-ssh") {
        return sync::run(&args[1..], &read_config(true)?);
    }
    if args.first().is_some_and(|s| s == "onboard") {
        return onboard::run(&args[1..], &read_config(false)?);
    }
    let mut loaded = None;
    if let Some(name) = args.last_mut().filter(|n| n.ends_with(".local")) {
        let cfg = read_config(true)?;
        if let Some(target) = cfg.aliases.get(name) {
            ensure!(
                cfg.hosts.contains_key(target)
                    && !cfg.hosts.contains_key(name)
                    && wake::valid_host(target),
                "Invalid host alias {name}"
            );
            *name = target.clone();
        } else if !cfg.hosts.contains_key(name) {
            let short = name.trim_end_matches(".local");
            if cfg
                .hosts
                .get(short)
                .is_some_and(|h| h.ethernet_mac.is_some())
            {
                *name = short.to_owned();
            }
        }
        loaded = Some(cfg);
    }
    if std::env::args_os()
        .next()
        .and_then(|s| PathBuf::from(s).file_name().map(|n| n == "wake"))
        == Some(true)
    {
        return wake::run(&args);
    }
    if args.first().is_some_and(|s| s == "pxe") {
        return pxe::run(&args[1..]);
    }
    if args.first().is_some_and(|s| s == "wake") {
        return wake::run(&args[1..]);
    }
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h") {
        println!("Labencio — remote lab management\nlabencio update [--check]\nlabencio desktop\nlabencio wallpaper [--once]\nlabencio list [--json]\nlabencio status --json\nlabencio metrics --json [HOST|--local] [--details]\nlabencio sync-ssh [--local] [--check|--apply]\nlabencio onboard [--check|--apply] [--passwordless-sudo] [--no-wake] [--external] [USER@]HOST.local\nlabencio status [HOST]\nlabencio external HOST [status|on|off]\nlabencio install [--ports|--check-switch|--check|--test|--restore] HOST\nlabencio install --manual-check ARCH PORT HOST\nlabencio install --manual ARCH PORT HOST [KEY.pub]\nlabencio install --live-key HOST KEY.pub\nlabencio pxe [--check] HOST\nlabencio wake [setup] HOST\nlabencio kvm --check HOST\nlabencio kvm|power-on|power-off|reboot|bios HOST\nAMT bios opens KVM and resets into firmware setup. Power-off, reboot and bios are abrupt.");
        return Ok(());
    }
    if matches!(args[0].as_str(), "desktop" | "wallpaper") {
        #[cfg(all(target_os = "linux", feature = "wallpaper"))]
        return desktop::launch(&args);
        #[cfg(not(all(target_os = "linux", feature = "wallpaper")))]
        bail!("Build on Linux with --features desktop or --features wallpaper");
    }
    if args[0] == "metrics" {
        return metrics::run(&args[1..], &read_config(true)?);
    }
    if args == ["list", "--json"] || args == ["status", "--json"] {
        println!(
            "{}",
            fleet::snapshot(&read_config(true)?, args[0] == "status")?
        );
        return Ok(());
    }
    let inventory = args == ["list"] || args == ["status"];
    let cfg = match loaded {
        Some(c) => c,
        None => read_config(inventory)?,
    };
    if args[0] == "external" {
        return external::run(&args[1..], &cfg);
    }
    if inventory {
        let wake = cfg.wake_names()?;
        let mut names = wake.clone();
        names.extend(cfg.hosts.keys().cloned());
        if args == ["status"] {
            return wake::overview(names, &wake, &cfg);
        }
        for name in names {
            let h = cfg.hosts.get(&name);
            println!(
                "{name}  wake={}  console={}  power={}  boot={}  amt={}",
                if wake.contains(&name) { "yes" } else { "-" },
                h.and_then(|v| v.console.as_deref()).unwrap_or("-"),
                h.and_then(|v| v.power.as_deref()).unwrap_or("-"),
                h.and_then(|v| v.boot.as_deref()).unwrap_or("-"),
                cfg.amt_links(&name)
            );
        }
        return Ok(());
    }
    let check_kvm = matches!(args.as_slice(), [op,flag,_] if op=="kvm" && flag=="--check");
    ensure!(check_kvm || args.len() == 2, "Expected COMMAND HOST");
    let (op, host) = (&args[0], args.last().unwrap());
    let a = Action::parse(op)?;
    let route = cfg
        .hosts
        .get(host)
        .context("Unknown host. See labencio list")?
        .route(a)?;
    let provider = cfg.providers.get(route).context("Unknown provider")?;
    ensure!(
        !check_kvm || matches!(provider, Provider::Amt { .. }),
        "KVM check requires AMT"
    );
    if a == Action::Bios && matches!(provider, Provider::Amt { .. }) {
        let h = &cfg.hosts[host];
        ensure!(
            h.route(Action::Kvm)? == route && h.route(Action::Reboot)? == route,
            "BIOS requires the same AMT provider for console, boot and power"
        );
        eprintln!("BIOS opens KVM and immediately hard-resets {host} into firmware setup once video arrives. Save your work first.");
    }
    if a.mutates() {
        eprintln!(
            "Requested {op} on {host} via {route}. Power-off and reboot can lose unsaved data."
        );
        eprint!("Type '{op} {host}' to confirm: ");
        io::stderr().flush()?;
        let mut s = String::new();
        io::stdin().read_line(&mut s)?;
        ensure!(s.trim() == format!("{op} {host}"), "Cancelled");
    }
    match provider {
        Provider::External { program, target } => {
            ensure!(
                program.is_absolute(),
                "External provider path must be absolute"
            );
            ensure!(
                Command::new(program).args([op, target]).status()?.success(),
                "External provider failed"
            );
        }
        Provider::Amt {
            address: addr,
            user,
            allow_plaintext,
            keyring,
            tls_spki_sha256,
        } => {
            let pin = *tls_spki_sha256;
            ensure!(
                *allow_plaintext != pin.is_some(),
                "Choose exactly one of tls_spki_sha256 or allow_plaintext = true"
            );
            ensure!(
                !user.is_empty()
                    && user
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "Invalid AMT user"
            );
            let ip = address(addr)?;
            if pin.is_some() {
                eprintln!("{host} → https://{ip}:16993/ • pinned AMT TLS");
            } else {
                eprintln!("{host} → http://{ip}:16992/ • AMT without TLS, trusted LAN only");
            }
            if check_kvm {
                return kvm::check(ip, pin);
            }
            let pw = password(user, keyring.as_deref())?;
            match a {
                Action::Kvm | Action::Bios => {
                    let stream = kvm::connect(ip, pin, user, &pw)?;
                    let on_ready: Option<viewer::OnReady> = if a == Action::Bios {
                        let user = user.clone();
                        Some(Box::new(move || {
                            wsman::execute(ip, pin, &user, &pw, Action::Bios)?;
                            Ok(Box::new(move || kvm::connect(ip, pin, &user, &pw))
                                as viewer::Reconnect)
                        }))
                    } else {
                        drop(pw);
                        None
                    };
                    viewer::show(stream, host, on_ready)?
                }
                _ => wsman::execute(ip, pin, user, &pw, a)?,
            }
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("labencio: {e:#}");
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routes() {
        let h = Host {
            hardware: Default::default(),
            ip: None,
            user: None,
            host_key_alias: None,
            wake: false,
            ethernet_mac: None,
            console: Some("jet".into()),
            power: Some("bmc".into()),
            boot: None,
        };
        assert_eq!(h.route(Action::Kvm).unwrap(), "jet");
        assert_eq!(h.route(Action::Reboot).unwrap(), "bmc");
        assert!(h.route(Action::Bios).is_err());
    }
    #[test]
    fn guards() {
        assert!(address("8.8.8.8").is_err());
        assert!(address("ssh:-v").is_err());
        assert!(!Action::Kvm.mutates());
        assert!(Action::Bios.mutates());
    }
}
