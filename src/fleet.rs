//! Structured, deliberately limited public view of the local configuration.
use super::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hardware {
    pub model: String,
    pub ram: String,
    pub drives: String,
    pub runner: bool,
    pub os_power: Option<OsPower>,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OsPower {
    Systemd,
    Macos,
    Reboot,
    Disabled,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Topology {
    pub router_model: String,
    pub switches: BTreeMap<String, Switch>,
    pub mesh: BTreeMap<String, Mesh>,
    pub links: BTreeMap<String, Link>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    pub ip: Ipv4Addr,
    pub model: String,
    pub ports: u16,
    pub uplink: Option<u16>,
    pub via: Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mesh {
    pub ip: Ipv4Addr,
    pub mac: String,
    pub model: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub switch: Option<String>,
    pub port: Option<u16>,
    pub role: Option<String>,
    #[serde(default)]
    pub vlans: Vec<u16>,
}

impl Topology {
    pub fn validate(&self, net: &network::Network) -> Result<()> {
        let mut ips = BTreeSet::new();
        let mut ports = BTreeSet::new();
        let mut macs = BTreeSet::new();
        for (name, sw) in &self.switches {
            net.client(sw.ip)?;
            ensure!(
                !name.trim().is_empty()
                    && ips.insert(sw.ip)
                    && (1..=1024).contains(&sw.ports)
                    && sw.uplink.is_none_or(|p| (1..=sw.ports).contains(&p)),
                "Invalid switch {name}"
            );
        }
        for (name, ap) in &self.mesh {
            net.client(ap.ip)?;
            ensure!(
                !name.trim().is_empty()
                    && ips.insert(ap.ip)
                    && wake::valid_mac(&ap.mac)
                    && macs.insert(ap.mac.to_ascii_lowercase()),
                "Invalid mesh device {name}"
            );
        }
        for (host, link) in &self.links {
            ensure!(
                wake::valid_host(host) && link.vlans.iter().all(|n| (1..=4094).contains(n)),
                "Invalid link for {host}"
            );
            if let Some(name) = &link.switch {
                let sw = self.switches.get(name).context("Unknown switch")?;
                let port = link.port.context("Missing switch port")?;
                ensure!(
                    (1..=sw.ports).contains(&port)
                        && Some(port) != sw.uplink
                        && ports.insert((name, port)),
                    "Invalid or duplicate port for {host}"
                );
            } else {
                ensure!(link.port.is_none(), "Port without switch for {host}");
            }
        }
        Ok(())
    }
}

pub fn snapshot(cfg: &Config, status: bool) -> Result<Value> {
    let wake = cfg.wake_names()?;
    let mut names = wake.clone();
    names.extend(cfg.hosts.keys().cloned());
    let mut hosts = BTreeMap::new();
    let via = cfg.status_bastion.as_deref();
    if status {
        ensure!(via.is_none_or(wake::valid_host), "Invalid bastion");
    }
    for name in names {
        let h = cfg.hosts.get(&name);
        let route = |key: Option<&String>| match cfg.providers.get(key?)? {
            Provider::Amt {
                tls_spki_sha256, ..
            } => Some(if tls_spki_sha256.is_some() {
                "amt-tls"
            } else {
                "amt"
            }),
            Provider::External { .. } => Some("external"),
        };
        let mut host = json!({"ip":h.and_then(|h|h.ip),"wake":wake.contains(&name),
            "hardware":h.map(|h|&h.hardware),
            "console":route(h.and_then(|h|h.console.as_ref())),
            "power":route(h.and_then(|h|h.power.as_ref())),
            "boot":route(h.and_then(|h|h.boot.as_ref()))});
        if status {
            host["internal"] = json!(wake::ssh_status(&name, None));
            host["external"] = json!(via.map(|v| wake::ssh_status(&name, Some(v))));
        }
        hosts.insert(name, host);
    }
    let network = cfg.network.as_ref().map(|n| {
        json!({"subnet":n.subnet,"gateway":n.gateway,
        "router":n.router,"ssh_port":n.ssh_port,"topology":n.topology})
    });
    Ok(json!({"version":1,"hosts":hosts,"network":network}))
}
