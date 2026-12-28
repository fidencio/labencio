//! Wake-on-LAN through RouterOS or a VLAN relay over SSH.
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeSet;
use std::fs::{self, DirBuilder};
use std::io::{Read, Seek, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const DISCOVER: &str = include_str!("discover.sh");
const SETUP: &str = include_str!("setup.sh");
const INTERVAL: Duration = Duration::from_secs(30);

pub(crate) fn valid_host(s: &str) -> bool {
    s.len() <= 255
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
pub(super) fn valid_mac(s: &str) -> bool {
    s.len() == 17
        && s.split(':')
            .all(|v| v.len() == 2 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}
pub(super) fn directory() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("HOME").context("HOME is unset")?).join(".config/wake"))
}
pub fn registrations() -> Result<BTreeSet<String>> {
    let dir = directory()?;
    let mut hosts = BTreeSet::new();
    if dir.exists() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let s = item.file_name().to_string_lossy().to_string();
            if valid_host(&s) && item.file_type()?.is_file() {
                hosts.insert(s);
            }
        }
    }
    Ok(hosts)
}
fn ssh() -> Command {
    let mut c = Command::new("ssh");
    c.args(["-o", "StrictHostKeyChecking=yes"]);
    c
}
fn setup(dir: &Path, host: &str, cfg: &super::Config) -> Result<()> {
    let mut proc = ssh()
        .args([host, "sh", "-s"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    proc.stdin.take().unwrap().write_all(DISCOVER.as_bytes())?;
    let out = proc.wait_with_output()?;
    ensure!(out.status.success(), "Ethernet discovery failed");
    let raw = String::from_utf8(out.stdout)?;
    let fields: Vec<_> = raw.split_whitespace().collect();
    let [dev, mac] = fields.as_slice() else {
        bail!("Expected one interface and MAC address")
    };
    ensure!(
        valid_host(dev) && !dev.contains('.') && valid_mac(mac),
        "Invalid interface or MAC"
    );
    if cfg.inventory.is_some() {
        let saved = cfg.hosts.get(host).context("Run onboard first")?;
        ensure!(
            saved
                .ethernet_mac
                .as_deref()
                .is_none_or(|m| m.eq_ignore_ascii_case(mac)),
            "Inventory MAC mismatch"
        );
    }
    let script = SETUP.replace('\'', "'\\''");
    ensure!(
        ssh()
            .args([
                "-tt",
                host,
                &format!("sudo sh -ec '{script}' sh {dev} {mac}")
            ])
            .status()?
            .success(),
        "Remote setup failed. Registration unchanged."
    );
    if cfg.inventory.is_some() {
        let path = cfg.inventory_path()?;
        let old = fs::read_to_string(&path)?;
        let mut doc = old.parse::<toml_edit::DocumentMut>()?;
        doc["hosts"][host]["wake"] = toml_edit::value(true);
        doc["hosts"][host]["ethernet_mac"] = toml_edit::value(mac.to_ascii_lowercase());
        return super::onboard::save(&path, &old, &doc.to_string());
    }
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{}", mac.to_ascii_lowercase())?;
    file.persist(dir.join(host))?;
    println!("Registered {host} ({dev}, {mac}).");
    Ok(())
}
pub(super) struct Reply {
    pub success: bool,
    pub out: String,
    err: String,
}
fn batch(host: &str, command: &str, timeout: Duration) -> Result<Option<Reply>> {
    run_ssh(ssh(), host, command, timeout)
}

pub(super) fn run_ssh(
    mut client: Command,
    host: &str,
    command: &str,
    timeout: Duration,
) -> Result<Option<Reply>> {
    // A jump host may inherit SSH's pipes. Regular files keep the timeout bounded.
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    let start = Instant::now();
    let mut child = client
        .args(["-n", "-o", "BatchMode=yes", host, command])
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()?;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(80));
    };
    let read = |f: &mut fs::File| -> Result<String> {
        f.rewind()?;
        let mut bytes = Vec::new();
        f.take(65536).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
    };
    Ok(Some(Reply {
        success: status.success(),
        out: read(&mut out)?,
        err: read(&mut err)?,
    }))
}
pub(super) fn ssh_status(host: &str, via: Option<&str>) -> &'static str {
    if !valid_host(host) {
        return "INVALID HOST";
    }
    let first = probe(host, via);
    if first != "TIMEOUT" {
        return first;
    }
    // A transient timeout can coincide with the initial burst of fleet logins.
    // Retry just this read-only check, never a management operation.
    thread::sleep(Duration::from_millis(300));
    probe(host, via)
}

fn probe(host: &str, via: Option<&str>) -> &'static str {
    let mut client = ssh();
    client.args([
        "-S",
        "none",
        "-o",
        if via.is_some() {
            "ConnectTimeout=12"
        } else {
            "ConnectTimeout=6"
        },
        "-o",
        "ClearAllForwardings=yes",
    ]);
    if let Some(jump) = via {
        // Explicit proxy so the inner SSH also fails closed without prompting.
        client.arg("-o").arg(format!(
            "ProxyCommand=ssh -S none -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=8 -W %h:%p {jump}"
        ));
    } else {
        client.args(["-o", "ProxyCommand=none", "-o", "ProxyJump=none"]);
    }
    // The outer SSH deadline includes the bastion handshake and target login.
    let seconds = if via.is_some() { 16 } else { 9 };
    let reply = match run_ssh(client, host, "true", Duration::from_secs(seconds)) {
        Ok(Some(reply)) => reply,
        Ok(None) => return "TIMEOUT",
        Err(_) => return "CHECK FAILED",
    };
    if reply.success {
        return "UP";
    }
    let err = reply.err.to_ascii_lowercase();
    if err.contains("host key") || err.contains("identification has changed") {
        "HOST KEY ERROR"
    } else if err.contains("permission denied") || err.contains("authentication") {
        "AUTH ERROR"
    } else if err.contains("could not resolve") {
        "DNS ERROR"
    } else if err.contains("timed out") || err.contains("connection timeout") {
        "TIMEOUT"
    } else if err.contains("refused") {
        "SSH REFUSED"
    } else if err.contains("no route") || err.contains("unreachable") {
        "UNREACHABLE"
    } else {
        "SSH ERROR"
    }
}

pub(super) fn overview(
    names: BTreeSet<String>,
    wake: &BTreeSet<String>,
    cfg: &super::Config,
) -> Result<()> {
    if names.is_empty() {
        println!("No registered machines.");
        return Ok(());
    }
    let via = cfg.status_bastion.as_deref();
    if let Some(jump) = via {
        ensure!(valid_host(jump), "Invalid status_bastion SSH alias");
        println!("External SSH via {jump}");
    }
    let names: Vec<_> = names.into_iter().collect();
    let width = names.iter().map(String::len).max().unwrap_or(0).max(4);
    println!(
        "{:<width$}  {:<14}  {:<14}  {:<5}  {:<8}  {:<8}  {:<8}  {}",
        "HOST", "INTERNAL SSH", "EXTERNAL SSH", "WOL", "CONSOLE", "POWER", "BOOT", "AMT WEB (LAN)"
    );
    let provider = |route: Option<&String>| match route.and_then(|key| cfg.providers.get(key)) {
        Some(super::Provider::Amt {
            tls_spki_sha256: Some(_),
            ..
        }) => "AMT/TLS",
        Some(super::Provider::Amt { .. }) => "AMT",
        Some(super::Provider::External { .. }) => "external",
        None if route.is_some() => "missing",
        None => "-",
    };
    for group in names.chunks(6) {
        thread::scope(|scope| {
            let jobs: Vec<_> = group
                .iter()
                .map(|name| {
                    let lan = scope.spawn(move || ssh_status(name, None));
                    let remote = via.map(|jump| scope.spawn(move || ssh_status(name, Some(jump))));
                    (name, lan, remote)
                })
                .collect();
            for (name, lan, remote) in jobs {
                let inside = lan.join().unwrap_or("CHECK FAILED");
                let outside = remote
                    .map(|job| job.join().unwrap_or("CHECK FAILED"))
                    .unwrap_or("NOT CONFIGURED");
                let h = cfg.hosts.get(name);
                println!(
                    "{name:<width$}  {inside:<14}  {outside:<14}  {:<5}  {:<8}  {:<8}  {:<8}  {}",
                    if wake.contains(name) { "yes" } else { "-" },
                    provider(h.and_then(|v| v.console.as_ref())),
                    provider(h.and_then(|v| v.power.as_ref())),
                    provider(h.and_then(|v| v.boot.as_ref())),
                    cfg.amt_links(name)
                );
            }
        });
    }
    println!("SSH is tested live. WOL, console, power, boot and AMT URLs show configuration.");
    Ok(())
}

fn ready(host: &str, timeout: Duration) -> Result<bool> {
    let Some(r) = batch(host, "true", timeout)? else {
        return Ok(false);
    };
    if r.success {
        return Ok(true);
    }
    let msg = r.err.to_ascii_lowercase();
    if [
        "permission denied",
        "host key verification failed",
        "identification has changed",
        "bad configuration",
        "too many authentication",
        "could not resolve hostname",
        "no matching host key",
        "bad owner or permissions",
    ]
    .iter()
    .any(|e| msg.contains(e))
    {
        bail!("SSH: {}", r.err)
    }
    Ok(false)
}
fn send<'a>(host: &str, mac: &str, net: &'a super::network::Network) -> Result<&'a str> {
    let mac = mac.to_ascii_uppercase();
    let (sender, cmd) = if let Some(relay) = net.wake_relays.get(host) {
        (
            &relay.host,
            format!(
                "etherwake -b -i {} {mac} && echo WAKE-SENT",
                relay.interface
            ),
        )
    } else {
        ensure!(
            !net.routed_inventory.contains_key(host),
            "Configure a wake relay for routed host {host}"
        );
        (
            &net.router,
            format!(
                "/tool wol interface={} mac={mac}; :put \"WAKE-SENT\"",
                net.bridge
            ),
        )
    };
    let r = batch(sender, &cmd, Duration::from_secs(25))?.context("Wake sender SSH timed out")?;
    ensure!(
        r.success && r.out.lines().last() == Some("WAKE-SENT"),
        "{sender} did not confirm wake packet. {}",
        r.err
    );
    Ok(sender)
}
pub fn run(args: &[String]) -> Result<()> {
    let cfg = super::read_config(true)?;
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h") {
        println!("labencio wake [setup] HOST\nRegistered machines:");
        for h in cfg.wake_names()? {
            println!("  {h}")
        }
        return Ok(());
    }
    let (register, host) = match args {
        [op, h] if op == "setup" => (true, h),
        [h] if h != "setup" => (false, h),
        _ => bail!("Usage: labencio wake [setup] HOST"),
    };
    ensure!(valid_host(host), "Invalid SSH host name");
    let dir = directory()?;
    if register {
        return setup(&dir, host, &cfg);
    }
    let raw = if cfg.inventory.is_some() {
        cfg.hosts
            .get(host)
            .filter(|h| h.wake)
            .and_then(|h| h.ethernet_mac.clone())
            .context("Wake is not registered")?
    } else {
        fs::read_to_string(dir.join(host))
            .with_context(|| format!("Run labencio wake setup {host} first"))?
    };
    let mac = raw.trim();
    ensure!(valid_mac(mac), "Invalid MAC in registration for {host}");
    let mut next = None::<Instant>;
    loop {
        let wait = next
            .map(|t| t.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::MAX);
        if !wait.is_zero() && ready(host, wait.min(Duration::from_secs(14)))? {
            println!("{host} is online and accepting SSH.");
            return Ok(());
        }
        if next.is_none_or(|t| Instant::now() >= t) {
            let net = cfg.net()?;
            let sender = send(host, mac, net)?;
            next = Some(Instant::now() + INTERVAL);
            println!(
                "{} sent a wake packet for {host}. Retrying in 30s if needed.",
                sender
            );
        }
        if let Some(t) = next {
            thread::sleep(
                t.saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(3)),
            )
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate() {
        assert!(valid_host("lab-1.local"));
        for h in ["", "../foo", "-v", "a;b", "x y"] {
            assert!(!valid_host(h))
        }
        assert!(valid_mac("00:11:AA:bb:22:ff"));
        for m in ["00:11:22:33:44:55;", "aabbccddeeff", "ff:ff:ff:ff:ff:zz"] {
            assert!(!valid_mac(m))
        }
    }
}
