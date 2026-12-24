//! Onboard a wired Linux host into the existing home lab.
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const USAGE: &str =
    "labencio onboard [--check|--apply] [--passwordless-sudo] [--no-wake] [--external] [USER@]HOST.local";
fn simple(s: &str) -> bool {
    wake::valid_host(s) && !s.contains('.') && s.len() <= 63
}

pub(super) fn read_file(path: &Path) -> Result<String> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(
                m.is_file(),
                "Refusing to replace non-regular {}",
                path.display()
            );
            Ok(fs::read_to_string(path)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn save(path: &Path, old: &str, updated: &str) -> Result<()> {
    if old == updated {
        return Ok(());
    }
    let parent = path.parent().context("Missing parent")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(updated.as_bytes())?;
    file.as_file().sync_all()?;
    ensure!(
        read_file(path)? == old,
        "Concurrent change to {}",
        path.display()
    );
    if !old.is_empty() {
        let mut backup = tempfile::Builder::new()
            .prefix(".labencio-backup-")
            .tempfile_in(parent)?;
        backup.write_all(old.as_bytes())?;
        let (_, saved) = backup.keep()?;
        println!("Backup: {}", saved.display());
    }
    file.persist(path)?;
    Ok(())
}

fn configured(name: &str) -> Result<String> {
    let r = Command::new("ssh").args(["-G", name]).output()?;
    ensure!(
        r.status.success(),
        "Cannot read SSH configuration for {name}"
    );
    Ok(String::from_utf8(r.stdout)?
        .lines()
        .find_map(|s| s.strip_prefix("hostname "))
        .context("No SSH hostname")?
        .to_owned())
}

fn matches_login(name: &str, user: &str, key: Option<&str>, port: u16) -> bool {
    Command::new("ssh")
        .args(["-G", name])
        .output()
        .is_ok_and(|r| {
            let cfg = String::from_utf8_lossy(&r.stdout);
            let value = |k: &str| cfg.lines().find_map(|l| l.strip_prefix(k));
            r.status.success()
                && value("user ") == Some(user)
                && value("port ") == Some(port.to_string().as_str())
                && key.is_none_or(|k| value("hostkeyalias ") == Some(k))
        })
}

pub(super) fn alias(
    name: &str,
    user: &str,
    ip: Ipv4Addr,
    key: &str,
    net: &network::Network,
) -> String {
    let jump = &net.bastion;
    let subnet = &net.subnet;
    let gateway = net.gateway;
    let port = net.ssh_port;
    format!(
        r#"
# Labencio: {name}
Host {name}
    HostName {ip}
    HostKeyAlias {key}
    Port {port}
    User {user}
    ForwardAgent no
    StrictHostKeyChecking yes
    ConnectTimeout 12
Match originalhost {name} localnetwork {subnet} exec "ssh -n -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=2 {gateway} ':put 1' >/dev/null 2>&1"
    ProxyJump none
Host {name}
    ProxyJump {jump}
"#
    )
}

fn amt(ip: Ipv4Addr) -> bool {
    Command::new("curl")
        .args([
            "-q",
            "--noproxy",
            "*",
            "-s",
            "--max-time",
            "3",
            "-D",
            "-",
            "-o",
            "/dev/null",
            &format!("http://{ip}:16992/wsman"),
        ])
        .output()
        .is_ok_and(|r| {
            r.status.success()
                && String::from_utf8_lossy(&r.stdout).lines().any(|s| {
                    s.to_lowercase()
                        .starts_with("server: intel(r) active management technology")
                })
        })
}

pub(super) fn run(args: &[String], cfg: &Config) -> Result<()> {
    let mut target = None;
    let mut provision = false;
    let (mut apply, mut check, mut grant, mut wol) = (false, false, false, true);
    for a in args {
        match a.as_str() {
            "--apply" => apply = true,
            "--check" => check = true,
            "--passwordless-sudo" => grant = true,
            "--external" => provision = true,
            "--no-wake" => wol = false,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if !a.starts_with('-') && target.is_none() => target = Some(a.as_str()),
            _ => bail!("{USAGE}"),
        }
    }
    ensure!(!(check && apply), "{USAGE}");
    let target = target.context(USAGE)?;
    let (login, host) = target
        .split_once('@')
        .map_or((None, target), |(u, h)| (Some(u), h));
    let name = host.strip_suffix(".local").unwrap_or(host);
    ensure!(
        simple(name) && login.is_none_or(simple),
        "Use a simple Linux hostname and username"
    );
    ensure!(cfg.inventory.is_some(), "Configure inventory.toml first");
    let net = cfg.net()?;
    let router = cfg
        .external_router
        .as_deref()
        .context("Set external_router")?;
    let jump = cfg
        .status_bastion
        .as_deref()
        .context("Set status_bastion")?;
    ensure!(
        wake::valid_host(router) && wake::valid_host(jump) && name != router && name != jump,
        "Invalid host or infrastructure alias"
    );
    let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
    let path = home.join(".ssh/config");
    let orig = read_file(&path)?;
    let current = configured(name)?;
    let existing = current != name;
    if !existing {
        ensure!(
            !orig.lines().any(|l| {
                let mut fields = l.split_whitespace();
                fields
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("host"))
                    && fields.any(|s| s.eq_ignore_ascii_case(name))
            }),
            "Existing SSH alias has no fixed address. Resolve it first."
        );
    }
    let local = format!("{name}.local");
    let dest = if existing {
        name.to_owned()
    } else {
        local.clone()
    };
    let mut ssh = Command::new("ssh");
    ssh.args([
        "-n",
        "-S",
        "none",
        "-4",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ProxyCommand=none",
        "-o",
        "ProxyJump=none",
        "-o",
        "ConnectTimeout=6",
    ]);
    ssh.args(["-p", &net.ssh_port.to_string()]);
    if let Some(user) = login {
        ssh.args(["-l", user]);
    }
    let script = format!("{}\necho \"$3 $(hostname -s) $(id -un)\"\nif sudo -kn true 2>/dev/null; then echo yes; else echo no; fi",include_str!("discover.sh"));
    let out = ssh.args([&dest, &script]).output()?;
    ensure!(
        out.status.success(),
        "Discovery failed. Verify SSH key login to {dest}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = String::from_utf8(out.stdout)?;
    let parts: Vec<_> = data.split_whitespace().collect();
    let [dev, mac, addr, actual, user, sudo] = parts.as_slice() else {
        bail!("Unexpected discovery output")
    };
    ensure!(
        *actual == name && simple(user) && simple(dev) && wake::valid_mac(mac),
        "Host identity mismatch"
    );
    let ip = addr.parse::<Ipv4Addr>()?;
    net.client(ip)?;
    if existing {
        ensure!(
            matches_login(name, user, None, net.ssh_port),
            "SSH alias user or port mismatch"
        );
        ensure!(
            address(&format!("ssh:{name}"))? == ip,
            "SSH alias address mismatch"
        );
    }
    let mac = mac.to_uppercase();
    let registered = if cfg.inventory.is_some() {
        String::new()
    } else {
        read_file(&wake::directory()?.join(name))?
    };
    ensure!(
        registered.is_empty() || registered.trim().eq_ignore_ascii_case(&mac),
        "Wake MAC mismatch"
    );
    let profile = cfg.hosts.get(name);
    if let Some(saved) = profile.and_then(|h| h.ethernet_mac.as_deref()) {
        ensure!(saved.eq_ignore_ascii_case(&mac), "Registered MAC mismatch");
    }
    if cfg.inventory.is_some() {
        ensure!(
            !cfg.hosts.iter().any(|(n, h)| n != name
                && (h.ip == Some(ip)
                    || h.ethernet_mac
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case(&mac)))),
            "IP or MAC already assigned"
        );
        if let Some(h) = profile {
            ensure!(
                h.ip == Some(ip) && h.user.as_deref() == Some(*user),
                "Inventory mismatch"
            );
        }
    }
    let filter =
        format!("address={ip} and mac-address=\"{mac}\" and status=\"bound\" and disabled=no");
    let state = |dynamic: &str| {
        format!("[:len [/ip dhcp-server lease find where {filter} and dynamic={dynamic}]]")
    };
    let res = external::ssh(
        router,
        &format!(":put {}; :put {}", state("no"), state("yes")),
    )?;
    let dynamic = match res.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["1", "0"] => false,
        ["0", "1"] => true,
        _ => bail!("No unique matching DHCP lease"),
    };
    let detected = amt(ip);
    let config_file = cfg.inventory_path()?;
    let old = read_file(&config_file)?;
    let mut new = old.clone();
    if profile.is_none() {
        new += &format!("\n[hosts.{name}]\nethernet_mac = \"{mac}\"\n");
        if cfg.inventory.is_some() {
            new += &format!("ip = \"{ip}\"\nuser = \"{user}\"\nhost_key_alias = \"{local}\"\n");
        }
        if detected {
            let key = format!("{name}-amt");
            ensure!(!cfg.providers.contains_key(&key), "Provider already exists");
            new += &format!("console = \"{key}\"\npower = \"{key}\"\nboot = \"{key}\"\n\n[providers.{key}]\ntype = \"amt\"\naddress = \"ssh:{name}\"\nallow_plaintext = true\n");
        }
        toml::from_str::<Config>(&new)?;
    }
    println!("{name}  {ip}  {dev}  {mac}  login={user}");
    println!(
        "SSH alias: {}   DHCP: {}   AMT: {}",
        if existing { "preserve" } else { "add" },
        if dynamic { "reserve" } else { "static" },
        if detected {
            "detected (non-TLS LAN)"
        } else {
            "not detected"
        }
    );
    let access = if provision {
        format!("verify/provision via {jump}")
    } else {
        "unchanged".into()
    };
    println!(
        "Wake: {}   Passwordless sudo: {}   External SSH: {access}",
        if wol { "configure" } else { "skip" },
        if *sudo == "yes" {
            "available"
        } else if grant {
            "GRANT ALL"
        } else {
            "unchanged"
        }
    );
    println!("Refresh LAN SSH shortcuts on all registered machines.");
    if check {
        return Ok(());
    }
    if !apply {
        print!("Type 'onboard {name}' to proceed: ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        ensure!(answer.trim() == format!("onboard {name}"), "Cancelled");
    }
    if dynamic {
        let cmd=format!(":if ({} = 1) do={{ /ip dhcp-server lease make-static [find where {filter} and dynamic=yes] }}; :put {}",state("yes"),state("no"));
        ensure!(
            external::ssh(router, &cmd)? == "1",
            "Could not verify DHCP reservation"
        );
    }
    if !existing {
        let extra = if profile.is_none() {
            alias(name, user, ip, &local, net)
        } else {
            String::new()
        };
        let updated = sync::workstation(&orig, cfg, &extra)?;
        save(&path, &orig, &updated)?;
        if !matches_login(name, user, Some(&local), net.ssh_port)
            || address(&format!("ssh:{name}")).ok() != Some(ip)
            || wake::ssh_status(name, None) != "UP"
        {
            save(&path, &updated, &orig)?;
            bail!("SSH alias verification failed. Restored previous config.");
        }
    }
    if grant && *sudo != "yes" {
        let script = include_str!("onboard-sudo.sh").replace('\'', "'\\''");
        ensure!(
            Command::new("ssh")
                .args([
                    "-tt",
                    "-o",
                    "StrictHostKeyChecking=yes",
                    name,
                    &format!("sudo sh -ec '{script}' sh {user}")
                ])
                .status()?
                .success(),
            "sudo setup failed"
        );
    }
    save(&config_file, &old, &new)?;
    if wol {
        wake::run(&["setup".into(), name.into()])?;
    }
    if provision {
        external::run(&[name.into(), "on".into()], &read_config(false)?)?;
    }
    sync::run(&["--apply".into()], &read_config(false)?)?;
    println!("Onboarded {name}. Run labencio status to view the fleet.");
    Ok(())
}
