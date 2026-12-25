//! Copy only LAN shortcut metadata into the user's SSH config on each lab machine.
use super::*;
use std::collections::BTreeSet;

const START: &str = "# BEGIN Labencio workstation\n";
const END: &str = "# END Labencio workstation\n";

pub(super) fn workstation(old: &str, cfg: &Config, extra: &str) -> Result<String> {
    let net = cfg.net()?;
    let mut block = String::from(START);
    for (name, h) in &cfg.hosts {
        let user = h.user.as_deref().context("Missing user")?;
        let key = h.host_key_alias.as_deref().unwrap_or(name);
        block += &onboard::alias(name, user, h.ip.context("Missing IP")?, key, net);
    }
    block += extra;
    block += END;
    ensure!(
        old.matches(START).count() == old.matches(END).count() && old.matches(START).count() <= 1,
        "Invalid workstation section"
    );
    if let Some((before, rest)) = old.split_once(START) {
        let (_, after) = rest
            .split_once(END)
            .context("Invalid workstation markers")?;
        ensure!(
            before.is_empty() || before.ends_with('\n'),
            "Invalid workstation marker"
        );
        Ok(format!("{before}{block}{after}"))
    } else {
        Ok(format!("{old}\n{block}"))
    }
}

fn local(cfg: &Config, apply: bool) -> Result<()> {
    let path = PathBuf::from(env::var_os("HOME").context("Missing HOME")?).join(".ssh/config");
    let old = onboard::read_file(&path)?;
    let new = workstation(&old, cfg, "")?;
    if old == new {
        return Ok(());
    }
    if !apply {
        println!("Workstation: would update SSH shortcuts");
        return Ok(());
    }
    let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    staged.write_all(new.as_bytes())?;
    for (name, h) in &cfg.hosts {
        let out = Command::new("ssh")
            .args(["-G", "-F"])
            .arg(staged.path())
            .arg(name)
            .output()?;
        let text = String::from_utf8(out.stdout)?;
        let value = |k: &str| text.lines().find_map(|l| l.strip_prefix(k));
        ensure!(
            out.status.success()
                && value("hostname ") == Some(h.ip.unwrap().to_string().as_str())
                && value("user ") == h.user.as_deref()
                && value("hostkeyalias ") == Some(h.host_key_alias.as_deref().unwrap_or(name))
                && value("port ") == Some(cfg.net()?.ssh_port.to_string().as_str()),
            "Conflicting local SSH settings for {name}"
        );
    }
    onboard::save(&path, &old, &new)
}

pub(super) fn run(args: &[String], cfg: &Config) -> Result<()> {
    let local_only = args.iter().any(|a| a == "--local");
    let flags: Vec<_> = args
        .iter()
        .filter(|a| a.as_str() != "--local")
        .cloned()
        .collect();
    let args = flags.as_slice();
    let apply = match args {
        _ if args.is_empty() || args == ["--check"] => false,
        [flag] if flag == "--apply" => true,
        _ => bail!("Usage: labencio sync-ssh [--local] [--check|--apply]"),
    };
    let net = cfg.net()?;
    let names: BTreeSet<_> = cfg.hosts.keys().cloned().collect();
    ensure!(
        !names.is_empty() && cfg.inventory.is_some(),
        "Set up inventory.toml first"
    );
    let mut body = String::new();
    for (name, h) in &cfg.hosts {
        let ip = h.ip.context("Missing IP")?;
        let user = h.user.as_deref().context("Missing user")?;
        let key = h.host_key_alias.as_deref().unwrap_or(name);
        body+=&format!("Host {name}\n    HostName {ip}\n    User {user}\n    HostKeyAlias {key}\n    Port {}\n    ForwardAgent no\n    ConnectTimeout 8\n",net.ssh_port);
    }
    local(cfg, apply)?;
    if local_only {
        return Ok(());
    }
    let mut failed = Vec::new();
    for host in &names {
        match remote(host, &body, &names, apply) {
            Ok(msg) if msg.starts_with("OK ") => println!("{host}: {msg}"),
            result => {
                eprintln!("{host}: {}", result.unwrap_or_else(|e| e.to_string()));
                failed.push(host.as_str());
            }
        }
    }
    ensure!(
        failed.is_empty(),
        "SSH sync incomplete for {}. Retry labencio sync-ssh --apply when ready.",
        failed.join(", ")
    );
    Ok(())
}

const LAN_START: &str = "# BEGIN Labencio LAN shortcuts";
const LAN_END: &str = "# END Labencio LAN shortcuts";

fn merge(old: &str, block: &str, names: &BTreeSet<String>) -> Result<String> {
    ensure!(
        old.matches(LAN_START).count() == old.matches(LAN_END).count()
            && old.matches(LAN_START).count() <= 1,
        "Ambiguous managed section"
    );
    let (left, right) = if let Some((before, tail)) = old.split_once(LAN_START) {
        let (_, after) = tail
            .split_once(LAN_END)
            .context("Malformed managed section")?;
        ensure!(
            (before.is_empty() || before.ends_with('\n'))
                && tail.starts_with('\n')
                && (after.is_empty() || after.starts_with('\n')),
            "Malformed managed markers"
        );
        (before, after)
    } else {
        (old, "\n")
    };
    for line in left.lines().chain(right.lines()) {
        let text = line
            .split('#')
            .next()
            .unwrap()
            .replace('=', " ")
            .replace('"', "")
            .to_ascii_lowercase();
        let mut words = text.split_whitespace();
        if words.next() == Some("host") {
            ensure!(
                !words.any(|word| names.contains(word)),
                "An unmanaged Host entry conflicts with inventory"
            );
        }
    }
    let sep = if left.is_empty() || left.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    Ok(format!("{left}{sep}{LAN_START}\n{block}{LAN_END}{right}"))
}

fn remote(host: &str, block: &str, names: &BTreeSet<String>, apply: bool) -> Result<String> {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    // Keep the lock for the entire exchange. Keep the original file in memory and send updates only on stdin.
    let script = include_str!("sync.sh").replace('\'', "'\\''");
    let mode = if apply { "apply" } else { "check" };
    let cmd = format!("sh -ec '{script}' labencio-sync {mode} '{block}'");
    let mut child = Command::new("ssh")
        .args([
            "-T",
            "-S",
            "none",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=6",
            "-oServerAliveInterval=8",
            "-oServerAliveCountMax=2",
            host,
            &cmd,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let result = (|| -> Result<String> {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let size = header
            .trim()
            .strip_prefix("CONFIG ")
            .context("SSH config unavailable or unsafe")?
            .parse::<usize>()?;
        ensure!(size <= 8 * 1024 * 1024, "Unexpected SSH config size");
        let mut buf = Zeroizing::new(vec![0; size]);
        reader.read_exact(&mut buf)?;
        let old = std::str::from_utf8(&buf)?;
        let new = Zeroizing::new(merge(old, block, names)?);
        let op = if old == new.as_str() {
            "unchanged"
        } else if apply {
            "update"
        } else {
            "preview"
        };
        writeln!(input, "{op} {}", new.len())?;
        if op == "update" {
            input.write_all(new.as_bytes())?;
        }
        drop(input);
        let mut reply = String::new();
        reader.read_to_string(&mut reply)?;
        ensure!(reply.trim() == "OK", "SSH shortcut verification failed");
        Ok(format!(
            "OK {} {} shortcuts",
            match op {
                "preview" => "would update",
                "update" => "updated",
                _ => "unchanged",
            },
            names.len()
        ))
    })();
    drop(reader);
    let status = child.wait()?;
    ensure!(status.code() != Some(255), "SSH connection failed");
    let message = result?;
    ensure!(status.success(), "Remote SSH synchronization failed");
    Ok(message)
}
