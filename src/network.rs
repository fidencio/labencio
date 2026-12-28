use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WakeRelay {
    pub host: String,
    pub interface: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Network {
    #[serde(default)]
    pub topology: fleet::Topology,
    pub subnet: String,
    #[serde(default)]
    pub routed_inventory: BTreeMap<String, Ipv4Addr>,
    #[serde(default)]
    pub wake_relays: BTreeMap<String, WakeRelay>,
    pub gateway: Ipv4Addr,
    pub router: String,
    pub bridge: String,
    pub bastion: String,
    pub firewall_list: String,
    pub wireguard: String,
    pub bastion_ip: Ipv4Addr,
    pub peer_ip: Ipv4Addr,
    pub pxe: Option<install::Pxe>,
    pub ssh_port: u16,
}

impl Network {
    fn bounds(&self) -> Result<(u32, u32)> {
        let (addr, bits) = self.subnet.split_once('/').context("Expected IPv4 CIDR")?;
        let bits = bits.parse::<u32>()?;
        ensure!((8..=30).contains(&bits), "Expected /8 through /30");
        let base = u32::from(addr.parse::<Ipv4Addr>()?);
        let mask = u32::MAX << (32 - bits);
        ensure!(
            base & !mask == 0 && self.gateway.is_private(),
            "Use a private LAN and canonical subnet"
        );
        Ok((base, base | !mask))
    }
    pub fn validate(&self) -> Result<()> {
        let (lo, hi) = self.bounds()?;
        ensure!(
            lo < u32::from(self.gateway)
                && u32::from(self.gateway) < hi
                && Ipv4Addr::from(lo).is_private()
                && Ipv4Addr::from(hi).is_private(),
            "Invalid private LAN"
        );
        ensure!(
            [
                &self.router,
                &self.bridge,
                &self.bastion,
                &self.firewall_list,
                &self.wireguard
            ]
            .iter()
            .all(|v| wake::valid_host(v))
                && self.wireguard.len() <= 15
                && self.ssh_port > 0
                && self.peer_ip != self.bastion_ip,
            "Invalid network settings"
        );
        self.topology.validate(self)?;
        for (name, relay) in &self.wake_relays {
            ensure!(
                self.routed_inventory.contains_key(name)
                    && wake::valid_host(name)
                    && wake::valid_host(&relay.host)
                    && wake::valid_host(&relay.interface)
                    && relay.interface.len() <= 15,
                "Invalid wake relay for {name}"
            );
        }
        Ok(())
    }
    pub fn client(&self, ip: Ipv4Addr) -> Result<()> {
        let (lo, hi) = self.bounds()?;
        ensure!(
            ip != self.gateway && lo < u32::from(ip) && u32::from(ip) < hi,
            "Invalid LAN client {ip}"
        );
        Ok(())
    }
}

impl Config {
    pub fn net(&self) -> Result<&Network> {
        self.network
            .as_ref()
            .context("Configure networks in config.toml")
    }
    pub fn inventory_path(&self) -> Result<PathBuf> {
        let path = config_path()?;
        Ok(self
            .inventory
            .as_ref()
            .map(|p| path.with_file_name(p))
            .unwrap_or(path))
    }
    pub fn wake_names(&self) -> Result<std::collections::BTreeSet<String>> {
        if self.inventory.is_none() {
            return wake::registrations();
        }
        Ok(self
            .hosts
            .iter()
            .filter(|(_, h)| h.wake)
            .map(|(k, _)| k.clone())
            .collect())
    }
    pub fn load_files(&mut self, path: &std::path::Path) -> Result<()> {
        if let Some(file) = &self.networks {
            let net: Network = toml::from_str(&fs::read_to_string(path.with_file_name(file))?)?;
            net.validate()?;
            self.external_router = Some(net.router.clone());
            self.status_bastion = Some(net.bastion.clone());
            self.network = Some(net);
        }
        if self.inventory.is_some() {
            ensure!(
                self.hosts.is_empty() && self.providers.is_empty() && self.aliases.is_empty(),
                "Move all host settings into inventory"
            );
            let inv: Config = toml::from_str(&fs::read_to_string(self.inventory_path()?)?)?;
            ensure!(
                inv.inventory.is_none()
                    && inv.networks.is_none()
                    && inv.external_router.is_none()
                    && inv.status_bastion.is_none(),
                "Unexpected inventory settings"
            );
            self.hosts = inv.hosts;
            self.providers = inv.providers;
            self.aliases = inv.aliases;
            let mut macs = std::collections::BTreeSet::new();
            let mut used = std::collections::BTreeSet::new();
            for (name, h) in &self.hosts {
                let ip = h.ip.context("Missing inventory IP")?;
                let net = self.net()?;
                // Allow explicit routed inventory entries only. Keep LAN-only operations scoped.
                if let Some(expected) = net.routed_inventory.get(name) {
                    ensure!(ip == *expected, "Routed address mismatch for {name}");
                    ensure!(
                        ip.is_private()
                            && ![net.gateway, net.bastion_ip, net.peer_ip].contains(&ip)
                            && !matches!(ip.octets()[3], 0 | 255),
                        "Invalid routed inventory address {ip}"
                    );
                } else {
                    net.client(ip)?;
                }
                ensure!(
                    name != &net.router && name != &net.bastion,
                    "Reserved infrastructure alias"
                );
                if let Some(mac) = &h.ethernet_mac {
                    ensure!(macs.insert(mac.to_lowercase()), "Duplicate MAC for {name}");
                }
                ensure!(
                    used.insert(ip)
                        && wake::valid_host(name)
                        && h.user.as_deref().is_some_and(wake::valid_host)
                        && h.host_key_alias.as_deref().is_none_or(wake::valid_host)
                        && h.ethernet_mac.as_deref().is_none_or(wake::valid_mac)
                        && (!h.wake || h.ethernet_mac.is_some()),
                    "Invalid or duplicate inventory entry for {name}"
                );
            }
        }
        Ok(())
    }
}
