mod switch;
use super::*;
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};
use switch::{baseline, Plan, Stats, Switch, Vlan};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
fn check_interrupt() -> Result<()> {
    ensure!(
        !INTERRUPTED.swap(false, Ordering::SeqCst),
        "Installation interrupted"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pxe {
    server: String,
    switch: Ipv4Addr,
    vlan: u16,
    subnet: String,
    tree: String,
    #[serde(default = "admin")]
    username: String,
    #[serde(default)]
    switch_keyring: bool,
    #[serde(default)]
    excluded_hosts: Vec<String>,
    #[serde(default)]
    excluded_macs: Vec<String>,
    #[serde(default)]
    layout: switch::Layout,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Ports {
    port: u8,
    server_port: u8,
    uplink_port: u8,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Record {
    switch: Ipv4Addr,
    server: String,
    vlan: u16,
    target: String,
    mac: String,
    port: u8,
    server_port: u8,
    uplink_port: u8,
}
impl Record {
    fn new(p: &Pxe, target: &str, mac: &str, ports: Ports) -> Self {
        Self {
            switch: p.switch,
            server: p.server.clone(),
            vlan: p.vlan,
            target: target.into(),
            mac: mac.into(),
            port: ports.port,
            server_port: ports.server_port,
            uplink_port: ports.uplink_port,
        }
    }
    fn save(&self, path: &Path) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = path.parent().context("Missing recovery directory")?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut f, self)?;
        f.as_file().sync_all()?;
        f.persist_noclobber(path)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
    fn load(path: &Path, p: &Pxe, target: &str, mac: &str) -> Result<Ports> {
        let r: Self =
            serde_json::from_slice(&fs::read(path).context("No saved installation session")?)?;
        let ports = Ports {
            port: r.port,
            server_port: r.server_port,
            uplink_port: r.uplink_port,
        };
        ensure!(
            r == Self::new(p, target, mac, ports),
            "Recovery record belongs to a different target or switch configuration"
        );
        Ok(ports)
    }
}

pub(super) fn check_target(cfg: &Config, name: &str) -> Result<()> {
    let Some(p) = cfg.network.as_ref().and_then(|n| n.pxe.as_ref()) else {
        return Ok(());
    };
    let canonical = cfg.aliases.get(name).map(String::as_str).unwrap_or(name);
    let host = cfg.hosts.get(canonical);
    let excluded = |s: &str| {
        let s = s.trim_end_matches('.');
        let short = s.split('.').next().unwrap_or(s);
        p.excluded_hosts
            .iter()
            .any(|id| id.eq_ignore_ascii_case(s) || id.eq_ignore_ascii_case(short))
    };
    ensure!(
        !excluded(name)
            && !excluded(canonical)
            && !host.is_some_and(|h| {
                h.host_key_alias.as_deref().is_some_and(excluded)
                    || h.ip.is_some_and(|ip| excluded(&ip.to_string()))
                    || h.ethernet_mac.as_ref().is_some_and(|mac| {
                        p.excluded_macs.iter().any(|m| m.eq_ignore_ascii_case(mac))
                    })
            }),
        "{name} is excluded from PXE by networks.toml"
    );
    Ok(())
}

fn ssh() -> Command {
    let mut c = Command::new("ssh");
    c.args([
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=6",
        "-oServerAliveInterval=8",
        "-oServerAliveCountMax=2",
    ]);
    c
}
fn checked(c: &mut Command) -> Result<()> {
    ensure!(
        c.status()?.success(),
        "{} failed",
        c.get_program().to_string_lossy()
    );
    Ok(())
}
fn output(c: &mut Command) -> Result<String> {
    let out = c.output()?;
    ensure!(
        out.status.success(),
        "{} failed: {}",
        c.get_program().to_string_lossy(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}
fn remote(host: &str, script: &str) -> Result<String> {
    output(ssh().args([host, script]))
}
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
fn interface(host: &str, mac: &str) -> Result<String> {
    ensure!(wake::valid_mac(mac), "Invalid MAC");
    let nic = remote(
        host,
        &format!("grep -ilx {mac} /sys/class/net/*/address | cut -d/ -f5"),
    )?;
    ensure!(
        !nic.is_empty()
            && nic
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
        "{host} NIC does not match inventory"
    );
    Ok(nic)
}
fn infer(before: Stats, after: Stats, size: usize) -> Result<(u8, u8)> {
    let min = (size / 1500) as u64;
    let mut pair = [None; 2];
    for (i, ((link, rx, tx), (end, r, t))) in before.into_iter().zip(after).enumerate() {
        ensure!(
            link == end && r >= rx && t >= tx,
            "Link or counter reset during check"
        );
        for (slot, delta) in pair.iter_mut().zip([r - rx, t - tx]) {
            if delta >= min {
                ensure!(
                    link != 0 && delta <= min * 3 / 2 && slot.is_none(),
                    "Ambiguous switch traffic. Retry on a quiet LAN"
                );
                *slot = Some((i as u8 + 1, delta));
            }
        }
    }
    let [Some((src, rx)), Some((up, tx))] = pair else {
        bail!("Incomplete switch counters. Retry on a quiet LAN")
    };
    ensure!(
        src != up && rx.abs_diff(tx) <= min / 10,
        "Inconsistent switch path"
    );
    Ok((src, up))
}

fn discover(sw: &Switch, host: &str, mac: &str, nic: Option<&str>) -> Result<(u8, u8)> {
    ensure!(wake::valid_mac(mac), "Invalid Ethernet MAC");
    let guard = r#"set -e; set -- $SSH_CONNECTION; nic=$(ip -o -4 route get "$1" from "$3" | awk '{for(i=1;i<NF;i++) if($i=="dev") print $(i+1)}'); "#;
    let check = nic
        .map(|n| format!("test \"$nic\" = {}; ", quote(n)))
        .unwrap_or_default();
    let sample = |size: usize| -> Result<(u8, u8)> {
        check_interrupt()?;
        let before = sw.counters()?;
        let cmd=format!("{guard}test \"$(cat /sys/class/net/$nic/address)\" = {mac}; {check}head -c {size} /dev/zero");
        let o = ssh()
            .args(["-oCompression=no", "-oControlPath=none", host, &cmd])
            .output()?;
        ensure!(
            o.status.success() && o.stdout.len() == size,
            "{host}: incomplete SSH transfer or incorrect Ethernet interface"
        );
        sleep(Duration::from_millis(350));
        infer(before, sw.counters()?, size)
    };
    let pair = sample(524288)?;
    ensure!(pair == sample(1048576)?, "Inconsistent port for {host}");
    Ok(pair)
}

struct Session<'a> {
    p: &'a Pxe,
    target: &'a str,
    mac: &'a str,
    server_mac: &'a str,
    hostkey: &'a str,
    user: &'a str,
    record: &'a Path,
}
impl Session<'_> {
    fn ports(&self, sw: &Switch, nic: Option<&str>) -> Result<Ports> {
        let (port, uplink_port) = discover(sw, self.target, self.mac, None)?;
        let (server_port, other) = discover(sw, &self.p.server, self.server_mac, nic)?;
        let ports = Ports {
            port,
            server_port,
            uplink_port,
        };
        ensure!(other == uplink_port, "Expected a common uplink");
        Plan::new(ports, self.p.vlan, &self.p.layout)?;
        println!(
            "Detected {} on port {port}, {} on port {server_port}, uplink on port {uplink_port}",
            self.target, self.p.server
        );
        Ok(ports)
    }
    fn manual_ports(&self, sw: &Switch, device: &str, port: u8) -> Result<Ports> {
        let (server_port, uplink_port) =
            discover(sw, &self.p.server, self.server_mac, Some(device))?;
        let ports = Ports {
            port,
            server_port,
            uplink_port,
        };
        Plan::new(ports, self.p.vlan, &self.p.layout)?;
        println!("Manual target {} ({}) on port {port} (verify physically), detected {} on {server_port}, uplink on {uplink_port}", self.target, self.mac, self.p.server);
        Ok(ports)
    }
    fn isolated(&self, cmd: &str, tty: bool) -> Command {
        let mut c = ssh();
        if tty {
            c.arg("-tt");
        }
        c.args([
            "-oHostname=127.0.0.1",
            "-oProxyJump=none",
            "-oControlPath=none",
            &format!("-oHostKeyAlias={}", self.hostkey),
            "-p",
            "22022",
            "-l",
            self.user,
            self.target,
            cmd,
        ]);
        c
    }
    fn restore(&self) -> Result<()> {
        let ports = Record::load(self.record, self.p, self.target, self.mac)?;
        let plan = Plan::new(ports, self.p.vlan, &self.p.layout)?;
        let sw = Switch::login(self.p)?;
        println!(
            "Restoring {} port {} from VLAN {}",
            self.target, ports.port, self.p.vlan
        );
        confirm("restore", self.target)?;
        plan.transition(&sw, true)?;
        checked(ssh().args(["-tt",&self.p.server,"if systemctl is-active --quiet labencio-install.service; then sudo systemctl stop labencio-install.service; fi"]))?;
        fs::remove_file(self.record)?;
        Ok(())
    }
}
fn confirm(op: &str, target: &str) -> Result<()> {
    let expected = format!("{op} {target}");
    print!("Type '{expected}' to continue: ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    ensure!(line.trim() == expected, "Cancelled");
    Ok(())
}
fn subnet(pxe: &str, lan: &str) -> Result<(Ipv4Addr, Ipv4Addr)> {
    let base: Ipv4Addr = pxe
        .strip_suffix("/24")
        .context("Expected private /24")?
        .parse()?;
    let (addr, bits) = lan.split_once('/').context("Missing LAN subnet")?;
    let mask = u32::MAX << (32 - bits.parse::<u32>()?.min(24));
    let ip = u32::from(base);
    ensure!(
        base.is_private()
            && ip & 255 == 0
            && ip & mask != u32::from(addr.parse::<Ipv4Addr>()?) & mask,
        "Use a separate private /24"
    );
    Ok(((ip + 1).into(), (ip + 2).into()))
}

fn public_key(text: &str) -> Result<String> {
    ensure!(
        text.trim().lines().count() == 1,
        "Expected one SSH public key"
    );
    let mut fields = text.split_whitespace();
    let kind = fields.next().context("Missing key type")?;
    let data = fields.next().context("Missing public key")?;
    ensure!(
        matches!(
            kind,
            "ssh-rsa"
                | "ssh-ed25519"
                | "ecdsa-sha2-nistp256"
                | "ecdsa-sha2-nistp384"
                | "ecdsa-sha2-nistp521"
        ) && data.len() <= 16384
            && data
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)),
        "Invalid public key"
    );
    Ok(format!("{kind} {data}"))
}

pub fn run(args: &[String]) -> Result<()> {
    let manual = match args {
        [flag, arch, port, _, ..] if flag == "--manual" || flag == "--manual-check" => {
            ensure!(
                args.len() == 4 || (args.len() == 5 && flag == "--manual"),
                "Expected ARCH PORT HOST [KEY.pub]"
            );
            let machine = match arch.as_str() {
                "arm64" => "aarch64",
                "amd64" => "x86_64",
                _ => bail!("Expected arm64 or amd64"),
            };
            let n = port.parse::<u8>()?;
            ensure!((1..=8).contains(&n), "Expected switch port 1-8");
            Some((machine, n))
        }
        _ => None,
    };
    let (mode, name) = match args {
        [flag, _, _, name, ..] if manual.is_some() => (flag.as_str(), name),
        [flag, name, _] if flag == "--live-key" => ("--live-key", name),
        [name] if !name.starts_with('-') => ("install", name),
        [flag, name]
            if matches!(
                flag.as_str(),
                "--ports" | "--check-switch" | "--check" | "--restore" | "--test"
            ) =>
        {
            (flag.as_str(), name)
        }
        _ => bail!("Expected install [--ports|--check-switch|--check|--test|--restore] HOST"),
    };
    ensure!(wake::valid_host(name), "Invalid target");
    let cfg = read_config(false)?;
    check_target(&cfg, name)?;
    let host = cfg.hosts.get(name).context("Unknown target")?;
    let mac = host
        .ethernet_mac
        .as_deref()
        .context("Missing Ethernet MAC")?
        .to_lowercase();
    let net = cfg.net()?;
    let p = net
        .pxe
        .as_ref()
        .context("Configure [pxe] in networks.toml")?;
    net.client(p.switch)?;
    let expected = baseline(&p.layout, p.vlan)?;
    if let Some((_, port)) = manual {
        p.layout.check_port(port)?;
    }
    ensure!(
        p.switch.is_private()
            && wake::valid_host(&p.server)
            && &p.server != name
            && wake::valid_mac(&mac),
        "Invalid switch, server or MAC"
    );
    if mode == "--check-switch" {
        ensure!(
            Switch::login(p)?.read()? == expected,
            "Unexpected VLAN baseline"
        );
        println!("Switch matches saved baseline. No settings changed.");
        return Ok(());
    }
    let root = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .context("Missing state directory")?;
    let record = root.join(format!("labencio/install-{}.json", p.switch));
    let server = cfg.hosts.get(&p.server);
    let server_mac = server
        .and_then(|h| h.ethernet_mac.as_deref())
        .unwrap_or_default()
        .to_lowercase();
    let s = Session {
        p,
        target: name,
        mac: &mac,
        server_mac: &server_mac,
        hostkey: host.host_key_alias.as_deref().unwrap_or(name),
        user: host.user.as_deref().context("Missing SSH user")?,
        record: &record,
    };
    if mode == "--live-key" {
        let ports = Record::load(&record, p, name, &mac)?;
        let plan = Plan::new(ports, p.vlan, &p.layout)?;
        let (ip, client) = subnet(&p.subnet, &net.subnet)?;
        let keyfile = Path::new(&args[2]);
        ensure!(
            keyfile.extension().is_some_and(|ext| ext == "pub"),
            "Specify a public .pub file"
        );
        let text = fs::read_to_string(keyfile)?;
        let key = public_key(&text)?;
        checked(Command::new("ssh-keygen").args(["-l", "-f"]).arg(keyfile))?;
        ensure!(
            Switch::login(p)?.read()? == *plan.isolated(),
            "Unexpected switch state"
        );
        let script = quote(include_str!("install-live-key.sh"));
        let cmd = format!(
            "sudo /bin/bash -c {script} seed {ip} {client} {mac} {} {}",
            p.vlan,
            quote(&key)
        );
        return checked(ssh().args(["-tt", &p.server, &cmd]));
    }
    if mode == "--restore" {
        return s.restore();
    }
    ensure!(
        wake::valid_mac(&server_mac),
        "Missing or invalid server Ethernet MAC"
    );
    if mode == "--ports" {
        s.ports(&Switch::login(p)?, None)?;
        return Ok(());
    }
    ensure!(
        !record.try_exists()?,
        "Unfinished session. Inspect {} before --restore",
        record.display()
    );
    let original = server.and_then(|h| h.ip).context("Missing server IP")?;
    let (ip, client) = subnet(&p.subnet, &net.subnet)?;
    let tree = &p.tree;
    ensure!(
        tree.starts_with('/')
            && tree
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b)),
        "Invalid NAS path"
    );
    let device = interface(&p.server, &server_mac)?;
    let machine = match manual {
        Some((machine, _)) => machine.to_owned(),
        None => remote(name, "uname -m")?,
    };
    let (loader, grub, arch) = match machine.as_str() {
        "aarch64" => ("bootaa64.efi", "grubaa64.efi", "arm64"),
        "x86_64" => ("bootx64.efi", "grubx64.efi", "amd64"),
        other => bail!("Unsupported target architecture {other}"),
    };
    let console = host.console.as_ref().and_then(|id| cfg.providers.get(id));
    let amt = manual.is_none() && matches!(console, Some(Provider::Amt { .. }));
    let pin = match console {
        Some(Provider::Amt {
            tls_spki_sha256,
            allow_plaintext,
            ..
        }) if amt => {
            ensure!(
                *allow_plaintext != tls_spki_sha256.is_some(),
                "Choose one AMT transport"
            );
            *tls_spki_sha256
        }
        _ => None,
    };
    println!(
        "Target {arch}, {loader}, {} console",
        if amt { "AMT" } else { "local" }
    );
    remote(&p.server,&format!("set -e; test -r {tree}/tftp/{loader}; test -r {tree}/tftp/{grub}; test -r {tree}/tftp/grub/grub.cfg; test -d {tree}/http; test ! -e /run/labencio-install; test -x /usr/lib/systemd/systemd-socket-proxyd; for t in dnsmasq busybox grub-script-check setpriv curl ip systemd-socket-activate; do command -v \"$t\"; done"))?;
    let mut seed = String::new();
    if let Some(file) = args.get(4) {
        let file = Path::new(file);
        ensure!(
            file.extension().is_some_and(|ext| ext == "pub"),
            "Expected .pub file"
        );
        seed = public_key(&fs::read_to_string(file)?)?;
        checked(Command::new("ssh-keygen").args(["-l", "-f"]).arg(file))?;
    }
    let (iface, candidate) = if manual.is_none() {
        let iface = interface(name, &mac)?;
        let initial = remote(name, "LC_ALL=C efibootmgr")?;
        let candidate = pxe::select_for(&initial, Some(&mac))?;
        println!(
            "{name} one-time boot candidate {}",
            candidate.split('\t').next().unwrap().escape_default()
        );
        (iface, candidate.to_owned())
    } else {
        (String::new(), String::new())
    };
    let sw = Switch::login(p)?;
    ensure!(
        sw.read()? == expected,
        "Switch differs from configured VLAN baseline"
    );
    let detect = || match manual {
        Some((_, port)) => s.manual_ports(&sw, &device, port),
        None => s.ports(&sw, Some(&device)),
    };
    let ports = detect()?;
    let plan = Plan::new(ports, p.vlan, &p.layout)?;
    if mode == "--manual-check" {
        println!("Read-only server and switch checks passed. Target port supplied manually.");
        return Ok(());
    }
    if mode == "--check" {
        println!("Read-only checks passed. Port mappings match.");
        return Ok(());
    }
    let testing = mode == "--test";
    if testing {
        println!("Temporary loss of target LAN access. No reboot or PXE.");
    } else {
        println!("Keep this terminal open until the installer has finished.");
    }
    confirm(if testing { "test" } else { "install" }, name)?;
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::SeqCst))?;
    let tmp = tempfile::tempdir()?;
    let ctl = tmp.path().join("ssh");
    let token = format!(
        "{:016x}",
        getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))?
    );
    let path = format!("/run/labencio-install/{token}");
    let ids = remote(&p.server, "id -u; id -g")?;
    let (uid, gid) = ids.split_once('\n').context("Missing SSH identity")?;
    let uid = uid.parse::<u32>()?;
    let gid = gid.parse::<u32>()?;
    ensure!(uid > 0, "Expected non-root SSH identity");
    let (limit, action) = if testing {
        ("3min", "test")
    } else {
        ("3h", "install")
    };
    let script = quote(&format!(
        "live_key={}\n{}",
        quote(&seed),
        include_str!("install-server.sh")
    ));
    let cmd=format!("sudo systemd-run --expand-environment=no --collect --unit=labencio-install --property=RuntimeMaxSec={limit} /bin/bash -c {script} install {device} {} {ip} {client} {mac} {tree} {original} {token} {uid} {gid} {action} {loader}",p.vlan);
    check_interrupt()?;
    checked(ssh().args(["-tt", &p.server, &cmd]))?;
    let mut connected = false;
    let mut recorded = false;
    let mut armed = false;
    let result = (|| -> Result<()> {
        for i in 0..12 {
            check_interrupt()?;
            if remote(&p.server, &format!("test -f {path}/ready")).is_ok() {
                break;
            }
            ensure!(
                i < 11,
                "Isolated server failed startup. Check journalctl -u labencio-install"
            );
            sleep(Duration::from_secs(1));
        }
        let mut tunnel = ssh();
        tunnel
            .arg("-S")
            .arg(&ctl)
            .args(["-M", "-fNT", "-oExitOnForwardFailure=yes"]);
        let (web, kvm) = if pin.is_some() {
            (16993, 16995)
        } else {
            (16992, 16994)
        };
        for (local, dest) in [(22022, 22), (web, web), (kvm, kvm)] {
            if (!testing && amt) || dest == 22 {
                tunnel
                    .arg("-L")
                    .arg(format!("127.0.0.1:{local}:{path}/{dest}"));
            }
        }
        checked(tunnel.arg(&p.server))?;
        connected = true;
        ensure!(detect()? == ports, "Switch path moved after confirmation");
        check_interrupt()?;
        if manual.is_none() {
            checked(ssh().args([
                "-tt",
                name,
                &format!(
                    "sudo ip addr add {client}/24 dev {iface} valid_lft 180 preferred_lft 180"
                ),
            ]))?;
        }
        Record::new(p, name, &mac, ports).save(&record)?;
        recorded = true;
        check_interrupt()?;
        plan.transition(&sw, false)?;
        sleep(Duration::from_secs(2));
        if manual.is_some() {
            remote(&p.server, &format!("test -f {path}/ready"))?;
            ensure!(sw.read()? == *plan.isolated(), "Isolation changed");
            armed = true;
            println!("Isolated PXE ready. Power on {} and select UEFI IPv4 PXE for {}. No automatic reboot.", name, mac);
        } else {
            ensure!(
                output(&mut s.isolated(&format!("cat /sys/class/net/{iface}/address"), false))?
                    .eq_ignore_ascii_case(&mac),
                "Wrong machine in isolated network"
            );
            check_interrupt()?;
            ensure!(sw.read()? == *plan.isolated(), "Isolation changed");
            if testing {
                println!("Confirmed target SSH host key and NIC over isolated VLAN.");
                return Ok(());
            }
            let entry = output(&mut s.isolated("LC_ALL=C efibootmgr", false))?;
            ensure!(
                pxe::select_for(&entry, Some(&mac))? == candidate,
                "UEFI network entry changed"
            );
            let boot = &candidate[4..8];
            remote(&p.server, &format!("test -f {path}/ready"))?;
            ensure!(sw.read()? == *plan.isolated(), "Isolation changed");
            let reboot=format!("set -e; export LC_ALL=C; test \"$(efibootmgr)\" = {}; sudo efibootmgr -n {boot} >/dev/null; efibootmgr | grep -ix \"BootNext: {boot}\"; sudo systemctl reboot --no-block",quote(&entry));
            check_interrupt()?;
            // Losing SSH during reboot is expected. Never reconnect possible PXE traffic to the LAN.
            armed = true;
            if checked(&mut s.isolated(&reboot, true)).is_err() {
                eprintln!("Boot status uncertain. Check console and clear any pending BootNext before restoring LAN.");
            }
        }
        if amt {
            viewer(tmp.path(), name, pin)?;
        } else {
            println!("Use the local console. Keep this terminal open. Session limit 3 hours.");
            loop {
                print!(
                    "After PXE has ended and local boot is safe, type 'finish' to restore LAN: "
                );
                io::stdout().flush()?;
                let mut line = String::new();
                ensure!(io::stdin().read_line(&mut line)? > 0, "Terminal closed");
                if line.trim() == "finish" {
                    break;
                }
            }
        }
        armed = false;
        Ok(())
    })();
    if connected {
        let _ = ssh()
            .arg("-S")
            .arg(&ctl)
            .args(["-O", "exit", &p.server])
            .status();
    }
    if armed {
        bail!("Boot may still be in progress. Leaving VLAN isolated. After checking local boot, use labencio install --restore {name}. {}",result.unwrap_err());
    }
    let restore = (|| -> Result<()> {
        if recorded {
            println!("Restoring LAN. If interrupted, use labencio install --restore {name}");
            if sw.started.elapsed().as_secs() > 480 {
                plan.transition(&Switch::login(p)?, true)?
            } else {
                plan.transition(&sw, true)?
            }
            println!("Original VLAN and PVID verified");
        }
        Ok(())
    })();
    let stopped=remote(&p.server,&format!("if test -d {path}; then touch {path}/stop; for n in 1 2 3 4 5; do test -d {path} || exit 0; sleep 1; done; exit 1; fi"));
    restore.with_context(|| {
        format!("Automatic restore failed. Run labencio install --restore {name}")
    })?;
    stopped.context("Check labencio-install.service on server")?;
    if recorded {
        fs::remove_file(&record)?;
        if testing {
            checked(ssh().args(["-tt",name,&format!("sudo ip addr del {client}/24 dev {iface} && test \"$(cat /sys/class/net/{iface}/address)\" = {mac}")]))?;
            println!("Normal SSH verified and temporary address removed.");
        }
    }
    result
}
fn viewer(dir: &Path, target: &str, pin: Option<tls::Pin>) -> Result<()> {
    let config = dir.join("console.toml");
    let transport = match pin {
        Some(p) => format!("tls_spki_sha256=\"{}\"", p.encoded()),
        None => "allow_plaintext=true".to_owned(),
    };
    fs::write(&config,format!("[hosts.\"{target}\"]\nconsole=\"local\"\n[providers.local]\ntype=\"amt\"\naddress=\"127.0.0.1\"\n{transport}\n"))?;
    loop {
        println!("Close the viewer when the installation has finished. Session limit 3 hours.");
        for i in 0..16 {
            if INTERRUPTED.swap(false, Ordering::SeqCst) {
                break;
            }
            let mut probe = Command::new("curl");
            probe.arg("-q");
            let url = if let Some(pin) = pin {
                pin.curl(&mut probe);
                "https://127.0.0.1:16993/"
            } else {
                "http://127.0.0.1:16992/"
            };
            let status = output(probe.args([
                "--noproxy",
                "*",
                "-s",
                "-m",
                "4",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                url,
            ]));
            if matches!(status.as_deref(), Ok("200" | "301" | "302" | "303" | "401")) {
                Command::new(env::current_exe()?)
                    .args(["kvm", target])
                    .env("LABENCIO_CONFIG", &config)
                    .status()?;
                INTERRUPTED.store(false, Ordering::SeqCst);
                break;
            }
            if i < 15 {
                sleep(Duration::from_secs(3));
            }
        }
        print!("Enter to reconnect or type 'finish' to restore LAN: ");
        io::stdout().flush()?;
        let mut line = String::new();
        ensure!(io::stdin().read_line(&mut line)? > 0, "Terminal closed");
        if line.trim() == "finish" {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_public_keys() {
        assert_eq!(
            public_key("ssh-ed25519 abc+/= comment").unwrap(),
            "ssh-ed25519 abc+/="
        );
        assert!(public_key("-----BEGIN OPENSSH PRIVATE KEY-----").is_err());
        assert!(public_key("ssh-rsa AAA\nssh-rsa BBB").is_err());
    }
    #[test]
    fn noisy_counters() {
        let before = [(6, 10, 10); 8];
        let mut after = before;
        after[0] = (6, 80, 400);
        after[3] = (6, 391, 79);
        assert_eq!(infer(before, after, 524288).unwrap(), (4, 1));
        for bad in [
            (6, 390, 10),
            (6, 10, 399),
            (0, 10, 10),
            (6, 0, 0),
            (6, 1100, 10),
        ] {
            after[5] = bad;
            assert!(infer(before, after, 524288).is_err());
        }
        assert!(infer(before, before, 524288).is_err());
    }
    #[test]
    fn legacy_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record");
        fs::write(&path,r#"{"switch":"10.52.0.20","server":"nas","vlan":154,"target":"node","mac":"02:00:00:00:00:10","port":6,"server_port":8,"uplink_port":1}"#).unwrap();
        let p = toml::from_str::<network::Network>(include_str!("../networks.example.toml"))
            .unwrap()
            .pxe
            .unwrap();
        let mac = "02:00:00:00:00:10";
        let ports = Record::load(&path, &p, "node", mac).unwrap();
        assert_eq!(ports.port, 6);
        assert!(Record::load(&path, &p, "other", mac).is_err());
        let r = Record::new(&p, "node", mac, ports);
        assert!(r.save(&path).is_err());
        fs::remove_file(&path).unwrap();
        r.save(&path).unwrap();
        assert_eq!(Record::load(&path, &p, "node", mac).unwrap(), ports);
    }
    #[test]
    fn isolated_subnet() {
        for bad in [
            "10.1.1.0/24",
            "8.8.8.0/24",
            "192.168.10.1/24",
            "192.168.10.0/16",
        ] {
            assert!(subnet(bad, "10.0.0.0/8").is_err());
        }
        assert!(subnet("192.168.10.0/24", "10.0.0.0/8").is_ok());
    }
}
