//! Set only UEFI BootNext on a running Linux machine.
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{self, Write},
    process::Command,
};

pub(crate) fn select(list: &str) -> Result<&str> {
    select_for(list, None)
}

pub(crate) fn select_for<'a>(list: &'a str, mac: Option<&str>) -> Result<&'a str> {
    let mac = mac.map(|s| s.replace(':', "").to_ascii_lowercase());
    ensure!(
        !list.lines().any(|l| l.starts_with("BootNext:")),
        "An existing BootNext is pending. Leave it intact"
    );
    let mut candidates = list.lines().filter(|l| {
        let Some(id) = l.strip_prefix("Boot").and_then(|s| s.get(..5)) else {
            return false;
        };
        if !id.ends_with('*') || !id[..4].bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let s = l[9..].to_ascii_lowercase();
        if let Some(ref expected) = mac {
            let path_mac = s
                .split_once("mac(")
                .map(|(_, tail)| tail.split([',', ')']).next().unwrap());
            let label_mac = s
                .split_once("mac:")
                .map(|(_, tail)| tail.split(')').next().unwrap());
            if [path_mac, label_mac]
                .into_iter()
                .flatten()
                .any(|m| m.replace(':', "") != *expected)
            {
                return false;
            }
        }
        !s.contains("ipv6")
            && !s.contains("http")
            && (s.split('\t').next().unwrap().trim() == "pci lan"
                || (s.contains("ipv4") || s.contains("pxev4"))
                    && (s.contains("pxe") || s.contains("lan") || s.contains("mac(")))
    });
    let entry = candidates
        .next()
        .context("No active IPv4 PXE or PCI LAN entry found")?;
    ensure!(
        candidates.next().is_none(),
        "Multiple network entries. No change made"
    );
    Ok(entry)
}
fn ssh(host: &str) -> Command {
    let mut c = Command::new("ssh");
    c.args([
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=8",
        host,
    ]);
    c
}
pub fn run(args: &[String]) -> Result<()> {
    let (host, check) = match args {
        [h] => (h, false),
        [flag, h] if flag == "--check" => (h, true),
        _ => bail!("Expected pxe [--check] HOST"),
    };
    ensure!(crate::wake::valid_host(host), "Invalid SSH host");
    crate::install::check_target(&crate::read_config(true)?, host)?;
    let output = ssh(host).arg("LC_ALL=C efibootmgr").output()?;
    ensure!(
        output.status.success(),
        "Cannot read UEFI entries via SSH. {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let list = String::from_utf8(output.stdout)?;
    let entry = select(&list)?;
    let id = &entry[4..8];
    println!(
        "{host} one-time boot candidate {}",
        entry.split('\t').next().unwrap().escape_default()
    );
    if check {
        return Ok(());
    }
    eprintln!("This schedules PXE on the next boot. It leaves boot order and VLANs unchanged. Isolate the target before restarting.");
    eprint!("Type 'pxe {host}' to confirm: ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    ensure!(line.trim() == format!("pxe {host}"), "Cancelled");
    let mut cmd = Command::new("ssh");
    let expected = entry.replace('\'', "'\\''");
    let remote=format!("export LC_ALL=C; before=$(efibootmgr) || exit 1; if printf '%s\\n' \"$before\" | grep -q '^BootNext:'; then exit 1; fi; printf '%s\\n' \"$before\" | grep -Fxq -- '{expected}' && sudo efibootmgr -n {id} && efibootmgr | grep -ix 'BootNext: {id}'");
    ensure!(
        cmd.args(["-tt", "-o", "StrictHostKeyChecking=yes", host, &remote])
            .status()?
            .success(),
        "BootNext unconfirmed. Inspect efibootmgr before restarting"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_wired_uefi_port() {
        let lines = "Boot0004* UEFI PXEv4 (MAC:001122334455)\tMAC(001122334455,0)/IPv4()\nBoot0008* UEFI PXEv4 (MAC:0011223344AA)\tMAC(0011223344aa,0)/IPv4()";
        assert!(select(lines).is_err());
        assert!(select_for(lines, Some("00:11:22:33:44:aa"))
            .unwrap()
            .starts_with("Boot0008"));
        assert!(select_for(lines, Some("00:11:22:33:44:ff")).is_err());
    }
    #[test]
    fn selects_network_only() {
        assert!(select("Boot001C* PCI LAN\tVenMsg(abc)").is_ok());
        assert_eq!(
            select("Boot0000* ubuntu\nBoot001A* PCI LAN\n").unwrap(),
            "Boot001A* PCI LAN"
        );
        assert!(select("Boot0002* UEFI PXE IPv4").is_ok());
        for v in [
            "Boot0001* IPv6 LAN",
            "Boot0001  PCI LAN",
            "Boot0001* HTTP IPv4",
            "BootNext: 0000\nBoot0002* PCI LAN",
            "Boot0000* PCI LAN\nBoot0001* PCI LAN",
        ] {
            assert!(select(v).is_err())
        }
    }
}
