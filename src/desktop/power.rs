//! Read capabilities from the inventory again at dispatch time.
use super::*;
use fleet::OsPower;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Wake,
    Shutdown,
    Reboot,
    ForceOff,
    ForceReboot,
    On,
    Cycle,
}
impl Op {
    pub fn title(self) -> &'static str {
        match self {
            Self::Wake => "Wake",
            Self::Shutdown => "Shutdown",
            Self::Reboot => "Reboot",
            Self::ForceOff => "Force off",
            Self::ForceReboot => "Force reboot",
            Self::On => "Power on",
            Self::Cycle => "Power cycle",
        }
    }
    pub fn hardware(self) -> bool {
        matches!(
            self,
            Self::ForceOff | Self::ForceReboot | Self::On | Self::Cycle
        )
    }
}
pub fn options(d: &Device, cfg: &Config) -> Vec<Op> {
    use Op::*;
    if d.kind == Kind::Local {
        return vec![Reboot, Shutdown];
    }
    if d.kind != Kind::Host {
        return vec![];
    }
    let Some(h) = cfg.hosts.get(&d.name).filter(|h| h.ip == d.ip) else {
        return vec![];
    };
    let mut ops = vec![];
    if h.wake && h.ethernet_mac.is_some() {
        ops.push(Wake)
    }
    let amt = matches!(
        h.power.as_ref().and_then(|k| cfg.providers.get(k)),
        Some(Provider::Amt { .. })
    );
    if d.ssh {
        match h.hardware.os_power {
            Some(OsPower::Systemd | OsPower::Macos) => ops.extend([Reboot, Shutdown]),
            Some(OsPower::Reboot) => ops.push(Reboot),
            _ => {}
        }
    } else if amt {
        ops.extend([ForceReboot, ForceOff, On]);
    }
    if amt {
        ops.push(Cycle)
    }
    ops
}

pub fn needs_input(d: &Device, cfg: &Config, op: Op) -> bool {
    if d.kind == Kind::Local || op == Op::Wake {
        return false;
    }
    let Some(h) = cfg.hosts.get(&d.name) else {
        return false;
    };
    if op.hardware() {
        return matches!(
            h.power.as_ref().and_then(|k| cfg.providers.get(k)),
            Some(Provider::Amt { keyring: None, .. })
        );
    }
    h.user.as_deref() != Some("root")
}

fn wake_host(name: &str) -> Result<()> {
    let mut child = Command::new(env::current_exe()?)
        .args(["wake", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "Could not verify wake. Check SSH and the wake relay."
            );
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Wake timed out. SSH not confirmed.")
        }
        thread::sleep(Duration::from_millis(300));
    }
}

pub fn execute(d: &Device, op: Op, mut secret: Zeroizing<String>) -> Result<()> {
    let cfg = read_config(false)?;
    ensure!(
        options(d, &cfg).contains(&op),
        "Inventory changed. Refresh first."
    );
    let reboot = op == Op::Reboot;
    if d.kind == Kind::Local {
        ensure!(settings()?.local.name == d.name, "Local device changed");
        ensure!(
            Command::new("systemctl")
                .arg(if reboot { "reboot" } else { "poweroff" })
                .status()?
                .success(),
            "Local operation declined"
        );
        return Ok(());
    }
    ensure!(
        local_route(cfg.net()?, &settings()?).is_some(),
        "Lab route unavailable"
    );
    let name = &d.name;
    let h = &cfg.hosts[name];
    if op == Op::Wake {
        return wake_host(name);
    }
    ensure!(!secret.chars().any(char::is_control), "Invalid input");
    if op.hardware() {
        let Some(Provider::Amt {
            address: addr,
            user,
            tls_spki_sha256: pin,
            allow_plaintext,
            keyring,
        }) = h.power.as_ref().and_then(|k| cfg.providers.get(k))
        else {
            bail!("AMT unavailable")
        };
        ensure!(
            *allow_plaintext != pin.is_some() && wake::valid_host(user),
            "Invalid AMT transport or user"
        );
        let ip = address(addr)?;
        ensure!(Some(ip) == d.ip, "AMT target does not match host");
        if keyring.is_some() {
            secret = password(user, keyring.as_deref())?;
        }
        ensure!(!secret.is_empty(), "AMT password required");
        let send = |a| wsman::execute(ip, *pin, user, &secret, a);
        return match op {
            Op::On => send(Action::PowerOn),
            Op::ForceOff => send(Action::PowerOff),
            Op::ForceReboot => send(Action::Reboot),
            Op::Cycle => {
                send(Action::PowerOff)?;
                thread::sleep(Duration::from_secs(5));
                ensure!(
                    wsman::is_off(ip, *pin, user, &secret)?,
                    "Off state unconfirmed. Verify power manually."
                );
                send(Action::PowerOn)
            }
            _ => bail!("Unknown power operation"),
        };
    }
    let command = match h.hardware.os_power {
        Some(OsPower::Macos) => {
            if reboot {
                "/sbin/shutdown -r now"
            } else {
                "/sbin/shutdown -h now"
            }
        }
        Some(OsPower::Systemd) => {
            if reboot {
                "systemctl reboot"
            } else {
                "systemctl poweroff"
            }
        }
        Some(OsPower::Reboot) if reboot => "reboot",
        _ => bail!("OS operation unavailable"),
    };
    let sudo = needs_input(d, &cfg, op);
    let cmd = if sudo {
        format!("sudo -S -p '' {command}")
    } else {
        command.into()
    };
    let mut ssh = ssh_command(&cfg, d)?;
    let mut child = ssh
        .args(["-oBatchMode=yes", "-T", name, &cmd])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().context("No input stream")?;
    if sudo {
        writeln!(input, "{}", &*secret)?;
    }
    drop(input);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("SSH timed out. Verify state before retrying.");
        }
        thread::sleep(Duration::from_millis(100));
    };
    ensure!(
        status.success(),
        "SSH closed or command declined. Verify state before retrying."
    );
    Ok(())
}

pub fn ssh_command(cfg: &Config, d: &Device) -> Result<Command> {
    let ip = d.ip.context("Missing IP")?;
    if d.kind == Kind::Host {
        let h = cfg.hosts.get(&d.name).context("Unknown host")?;
        ensure!(h.ip == Some(ip), "Host changed");
        return metrics::ssh_command(cfg, &d.name);
    }
    ensure!(d.kind == Kind::Router, "No SSH access");
    let mut c = Command::new("ssh");
    c.args([
        "-S",
        "none",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=5",
        "-oServerAliveInterval=10",
        "-oServerAliveCountMax=2",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oProxyJump=none",
        "-oProxyCommand=none",
    ]);
    c.arg(format!("-oHostName={ip}"));

    ensure!(cfg.net()?.gateway == ip, "Router changed");
    c.args(["-p", "22"]);

    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_bind_to_inventory_and_login() {
        let mut cfg: Config = toml::from_str(include_str!("../../inventory.example.toml")).unwrap();
        let mut d = Device {
            name: "node".into(),
            ip: cfg.hosts["node"].ip,
            ping: Some(true),
            ..Device::default()
        };
        assert_eq!(options(&d, &cfg), [Op::Wake]);
        cfg.hosts.get_mut("node").unwrap().hardware.os_power = Some(OsPower::Systemd);
        assert_eq!(options(&d, &cfg), [Op::Wake]);
        d.ssh = true;
        assert_eq!(options(&d, &cfg), [Op::Wake, Op::Reboot, Op::Shutdown]);
        assert!(needs_input(&d, &cfg, Op::Shutdown));
        d.ip = None;
        assert!(options(&d, &cfg).is_empty());
    }
    #[test]
    fn hardware_operations_require_an_amt_provider() {
        let cfg: Config = toml::from_str(
            r#"
 [hosts.node]
 ip="10.52.0.10"
 power="device"
 [providers.device]
 type="amt"
 address="ssh:node"
 allow_plaintext=true
 "#,
        )
        .unwrap();
        let mut d = Device {
            name: "node".into(),
            ip: cfg.hosts["node"].ip,
            ..Device::default()
        };
        assert_eq!(
            options(&d, &cfg),
            [Op::ForceReboot, Op::ForceOff, Op::On, Op::Cycle]
        );
        assert!(needs_input(&d, &cfg, Op::Cycle));
        d.ssh = true;
        assert_eq!(options(&d, &cfg), [Op::Cycle]);
        d.kind = Kind::Mesh;
        assert!(options(&d, &cfg).is_empty());
    }
}
