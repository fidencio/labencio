//! Provision one registered SSH host through an existing home WireGuard tunnel.
use super::*;

pub(super) fn ssh(host: &str, cmd: &str) -> Result<String> {
    let output = Command::new("ssh")
        .args([
            "-n",
            "-S",
            "none",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=6",
            host,
            cmd,
        ])
        .output()?;
    ensure!(
        output.status.success(),
        "{host}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn tunnel(net: &network::Network, jump: &str, ip: Ipv4Addr, op: &str) -> Result<String> {
    let body = include_str!("external.sh")
        .replace("@WG@", &net.wireguard)
        .replace("@PEER@", &net.peer_ip.to_string())
        .replace('\'', "'\\''");
    ssh(
        jump,
        &format!("sudo -n bash -c '{body}' labencio {ip} {op}"),
    )
}

pub(super) fn run(args: &[String], cfg: &Config) -> Result<()> {
    const USAGE: &str = "labencio external HOST [status|on|off]";
    let (name, mode) = match args {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [name] => (name, "preview"),
        [flag, name] if flag == "--apply" => (name, "on"),
        [name, mode] if matches!(mode.as_str(), "status" | "on" | "off") => (name, mode.as_str()),
        _ => bail!("Usage: {USAGE}"),
    };
    let name = cfg.aliases.get(name).map(String::as_str).unwrap_or(name);
    let name = name
        .strip_suffix(".local")
        .filter(|short| cfg.hosts.contains_key(*short) && !cfg.hosts.contains_key(name))
        .unwrap_or(name);
    let apply = mode == "on";
    let jump = cfg
        .status_bastion
        .as_deref()
        .context("Set status_bastion")?;
    let router = cfg
        .external_router
        .as_deref()
        .context("Set external_router")?;
    ensure!(
        [name, jump, router].into_iter().all(wake::valid_host),
        "Invalid SSH alias"
    );
    let entry = cfg.hosts.get(name);
    ensure!(
        cfg.inventory.is_none() || entry.is_some(),
        "Host is not in the inventory"
    );
    let mac = match cfg.hosts.get(name).and_then(|h| h.ethernet_mac.as_deref()) {
        Some(mac) => mac.to_uppercase(),
        None => fs::read_to_string(wake::directory()?.join(name))
            .context("Missing Ethernet registration. Run labencio onboard first")?
            .trim()
            .to_uppercase(),
    };
    ensure!(wake::valid_mac(&mac), "Invalid registered MAC");
    let policy_only = matches!(mode, "status" | "off");
    let ip = if policy_only {
        entry
            .and_then(|h| h.ip)
            .context("This operation requires an inventory IP")?
    } else {
        address(&format!("ssh:{name}"))?
    };
    let net = cfg.net()?;
    net.client(ip)?;
    if let Some(expected) = cfg.hosts.get(name).and_then(|h| h.ip) {
        ensure!(expected == ip, "SSH address differs from inventory");
    }
    let list = &net.firewall_list;
    let wg = &net.wireguard;
    let port = net.ssh_port;
    let bound = if policy_only {
        ""
    } else {
        " and status=\"bound\""
    };
    let lease = format!("[:len [/ip dhcp-server lease find where address={ip} and mac-address=\"{mac}\" and dynamic=no and disabled=no{bound}]]");
    let entries =
        format!("[:len [/ip firewall address-list find where list=\"{list}\" and address={ip}]]");
    let rule = ssh(
        router,
        &format!(
            "/ip firewall filter print terse without-paging where dst-address-list=\"{list}\""
        ),
    )?;
    let expected = format!("chain=forward action=accept protocol=tcp src-address={} dst-address-list={list} in-interface={wg} out-interface={} dst-port={port}",net.bastion_ip,net.bridge);
    ensure!(
        rule.lines().count() == 1 && rule.ends_with(&expected) && !rule.contains(" X "),
        "Unexpected {list} policy"
    );
    let state = ssh(router, &format!(":put {lease}; :put {entries}"))?;
    let allowed = match state.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["1", "0"] => false,
        ["1", "1"] => true,
        _ => bail!("Check static lease or duplicate address-list entries: {state}"),
    };
    if policy_only {
        if mode == "off" && allowed {
            // Recheck identity and cardinality in the same RouterOS command.
            // Retain the WireGuard route so unrelated peer settings never change.
            let cmd=format!(":if (({lease} = 1) && ({entries} = 1)) do={{ /ip firewall address-list remove [find where list=\"{list}\" and address={ip} and dynamic=no] }}; :put {entries}");
            ensure!(
                ssh(router, &cmd)? == "0",
                "Could not confirm removal of {ip} from {list}"
            );
        }
        let state = if mode == "status" && allowed {
            "on"
        } else {
            "off"
        };
        println!("{name}: external SSH permission {state} ({router} {list}, {ip})");
        return Ok(());
    }
    let local = wake::ssh_status(name, None);
    ensure!(local == "UP", "Direct SSH check: {local}");
    let route = tunnel(net, jump, ip, "check")?;
    ensure!(
        matches!(route.as_str(), "present" | "missing"),
        "Unknown route state: {route}"
    );
    println!("{name}  {ip}  {mac}  direct SSH verified");
    println!("{jump} {wg} {ip}/32: {route}");
    println!(
        "{router} {list} TCP/{port}: {}",
        if allowed { "present" } else { "missing" }
    );
    if !apply && (!allowed || route == "missing") {
        println!("Preview only. Run labencio external {name} on to add missing entries.");
        return Ok(());
    }
    let backup = if route == "missing" {
        let result = tunnel(net, jump, ip, "apply")?;
        if result == "present" {
            None
        } else {
            ensure!(
                result.starts_with(&format!("{wg}.before-labencio.")) && wake::valid_host(&result),
                "Check route state: {result}"
            );
            println!("Bastion backup: /etc/wireguard/{result}");
            Some(result)
        }
    } else {
        None
    };
    let tag = format!("labencio-{name}-{}", std::process::id());
    let verify = || -> Result<()> {
        if !allowed {
            let cmd = format!(":if (({lease} = 1) && ({entries} = 0)) do={{ /ip firewall address-list add list={list} address={ip} comment=\"{tag}\" }}; :put {entries}");
            ensure!(ssh(router, &cmd)? == "1", "Router update failed");
        }
        let status = wake::ssh_status(name, Some(jump));
        ensure!(status == "UP", "External SSH: {status}");
        println!("Verified external SSH through {jump}.");
        Ok(())
    };
    if let Err(e) = verify() {
        if !allowed {
            let cmd = format!("/ip firewall address-list remove [find where list=\"{list}\" and address={ip} and comment=\"{tag}\"]; :put {entries}");
            if !matches!(ssh(router, &cmd).as_deref(), Ok("0")) {
                eprintln!("Check router rollback for {ip}");
            }
        }
        if let Some(file) = backup {
            tunnel(net, jump, ip, &format!("undo {file}"))
                .with_context(|| format!("{e}. Check bastion rollback"))?;
        }
        return Err(e);
    }
    Ok(())
}
