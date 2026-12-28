//! Native lab snapshot, shared by the wallpaper and optional GTK application.
use super::*;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    net::TcpStream,
    os::unix::fs::DirBuilderExt,
    path::Path,
    process::Stdio,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(feature = "desktop")]
mod app;
mod draw;
#[cfg(feature = "desktop")]
mod power;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Local {
    name: String,
    ip: Option<Ipv4Addr>,
    model: String,
    ram: String,
    drives: String,
    role: String,
    port: String,
}
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    refresh_seconds: u64,
    local: Local,
    accent: String,
    show_free_ports: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            refresh_seconds: 30,
            local: Local::default(),
            accent: "#76f5bc".into(),
            show_free_ports: true,
        }
    }
}
fn settings() -> Result<Settings> {
    let path = config_path()?.with_file_name("desktop.toml");
    let mut s: Settings = match fs::read_to_string(path) {
        Ok(raw) => toml::from_str(&raw)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        (10..=300).contains(&s.refresh_seconds),
        "refresh_seconds must be 10–300"
    );
    if s.local.name.is_empty() {
        s.local.name = fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_else(|_| "Local".into())
            .trim()
            .into();
    }
    Ok(s)
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Host,
    Local,
    Router,
    Switch,
    Mesh,
}
#[derive(Default, Clone, Serialize, Deserialize)]
struct Device {
    name: String,
    ip: Option<Ipv4Addr>,
    kind: Kind,
    model: String,
    ram: String,
    drives: String,
    role: String,
    switch: String,
    port: Option<u16>,
    mac: String,
    ping: Option<bool>,
    ssh: bool,
    amt: bool,
    runner: bool,
    reading: Value,
    rect: Option<[i32; 4]>,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    at: u64,
    refresh: u64,
    online: bool,
    devices: Vec<Device>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn runtime() -> Result<PathBuf> {
    let root = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("GNOME session required")?)
        .join("labencio");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&root)?;
    Ok(root)
}
fn ip_json(args: &[&str]) -> Value {
    Command::new("ip")
        .args(["-j", "-4"])
        .args(args)
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or_default()
}
fn local_route(net: &network::Network, s: &Settings) -> Option<Ipv4Addr> {
    let route = ip_json(&["route", "get", &net.gateway.to_string()]);
    let source = route[0]["prefsrc"].as_str()?.parse().ok()?;
    if !route[0]["gateway"].is_null()
        || s.local.ip.is_some_and(|x| x != source)
        || net.client(source).is_err()
    {
        return None;
    }
    Some(source)
}
fn neighbors(net: &network::Network) -> BTreeMap<String, Ipv4Addr> {
    ip_json(&["neigh", "show"])
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let ip = row["dst"].as_str()?.parse().ok()?;
            net.client(ip).ok()?;
            Some((row["lladdr"].as_str()?.to_lowercase(), ip))
        })
        .collect()
}
fn inventory(cfg: &Config, s: &Settings, source: Option<Ipv4Addr>) -> Result<Vec<Device>> {
    let n = cfg.net()?;
    let t = &n.topology;
    let mut devices = vec![];
    for (name, h) in &cfg.hosts {
        let link = t.links.get(name);
        let mut role = link.and_then(|l| l.role.clone()).unwrap_or_default();
        if let Some(l) = link.filter(|l| !l.vlans.is_empty()) {
            let ids = l
                .vlans
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join("/");
            role = if role == "LAN" {
                format!("LAN + {ids}")
            } else if role.is_empty() {
                format!("VLAN {ids}")
            } else {
                format!("VLAN {ids} / {role}")
            };
        }
        devices.push(Device {
            name: name.clone(),
            ip: h.ip,
            model: h.hardware.model.clone(),
            ram: h.hardware.ram.clone(),
            drives: h.hardware.drives.clone(),
            runner: h.hardware.runner,
            role,
            switch: link.and_then(|l| l.switch.clone()).unwrap_or_default(),
            port: link.and_then(|l| l.port),
            ..Default::default()
        });
    }
    devices.sort_by_key(|d| {
        (
            d.switch.is_empty(),
            d.switch.clone(),
            d.port,
            d.name.clone(),
        )
    });
    devices.push(Device {
        name: n.router.clone(),
        ip: Some(n.gateway),
        kind: Kind::Router,
        model: t.router_model.clone(),
        role: "Router".into(),
        ..Default::default()
    });
    for (name, sw) in &t.switches {
        devices.push(Device {
            name: name.clone(),
            ip: Some(sw.ip),
            kind: Kind::Switch,
            model: sw.model.clone(),
            role: format!("{} ports", sw.ports),
            switch: sw.via.clone().unwrap_or_default(),
            port: sw.uplink,
            ..Default::default()
        });
    }
    let neighbors = if source.is_some() {
        neighbors(n)
    } else {
        BTreeMap::new()
    };
    for (name, m) in &t.mesh {
        let mac = m.mac.to_ascii_lowercase();
        let ip = neighbors
            .get(&mac)
            .copied()
            .filter(|ip| !devices.iter().any(|d| d.ip == Some(*ip)))
            .unwrap_or(m.ip);
        devices.push(Device {
            name: name.clone(),
            ip: Some(ip),
            kind: Kind::Mesh,
            model: m.model.clone(),
            role: "Mesh Wi-Fi".into(),
            mac,
            ..Default::default()
        });
    }
    let l = &s.local;
    devices.push(Device {
        name: l.name.clone(),
        ip: source.or(l.ip),
        kind: Kind::Local,
        model: l.model.clone(),
        ram: l.ram.clone(),
        drives: l.drives.clone(),
        role: l.role.clone(),
        switch: l.port.clone(),
        ..Default::default()
    });
    let mut names = BTreeSet::new();
    let mut ips = BTreeSet::new();
    for d in &devices {
        ensure!(
            names.insert(&d.name) && d.ip.is_none_or(|ip| ips.insert(ip)),
            "Duplicate device name or address for {}",
            d.name
        );
    }
    Ok(devices)
}
fn probe(d: &mut Device, cfg: &Config, online: bool) {
    if d.kind == Kind::Local {
        d.reading = metrics::sample(cfg, None, false).unwrap_or_default();
        return;
    }
    if !online {
        return;
    }
    let Some(ip) = d.ip else { return };
    d.ping = Command::new("ping")
        .args(["-n", "-c", "1", "-W", "1", &ip.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .and_then(|s| match s.code() {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        });
    if !matches!(d.kind, Kind::Host | Kind::Router) {
        return;
    }
    let port = if d.kind == Kind::Router {
        22
    } else {
        cfg.network.as_ref().unwrap().ssh_port
    };
    let timeout = Duration::from_millis(1500);
    let banner = TcpStream::connect_timeout(&(ip, port).into(), timeout)
        .ok()
        .is_some_and(|mut stream| {
            let mut bytes = [0; 4];
            stream.set_read_timeout(Some(timeout)).is_ok()
                && stream.read_exact(&mut bytes).is_ok()
                && &bytes == b"SSH-"
        });
    if banner {
        if d.kind == Kind::Router {
            let mut c = Command::new("ssh");
            c.args([
                "-oStrictHostKeyChecking=yes",
                "-oForwardAgent=no",
                "-oClearAllForwardings=yes",
                "-oProxyCommand=none",
                "-oProxyJump=none",
                "-oConnectTimeout=4",
            ]);
            d.ssh = matches!(wake::run_ssh(c,&ip.to_string(),":put 1",Duration::from_secs(6)),Ok(Some(r)) if r.success&&r.out.trim()=="1");
        } else if let Ok(row) = metrics::sample(cfg, Some(&d.name), false) {
            d.ssh = true;
            d.reading = row;
        }
    }
    if d.kind == Kind::Host && !d.ssh {
        if let Some(Provider::Amt {
            tls_spki_sha256,
            address,
            ..
        }) = cfg.hosts[&d.name]
            .power
            .as_ref()
            .and_then(|key| cfg.providers.get(key))
        {
            let target = address
                .strip_prefix("ssh:")
                .and_then(|alias| cfg.hosts.get(alias)?.ip)
                .or_else(|| address.parse().ok());
            if target != Some(ip) {
                return;
            }
            let url = if tls_spki_sha256.is_some() {
                format!("https://{ip}:16993/")
            } else {
                format!("http://{ip}:16992/")
            };
            // Credential-free identification only. Power commands use the configured TLS policy.
            d.amt = Command::new("curl")
                .args([
                    "-q",
                    "--noproxy",
                    "*",
                    "-ks",
                    "--max-time",
                    "2",
                    "-D",
                    "-",
                    "-o",
                    "/dev/null",
                    &url,
                ])
                .output()
                .is_ok_and(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .contains("Intel(R) Active Management Technology")
                });
        }
    }
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}
fn publish(folder: &Path, preview: bool, page: usize) -> Result<u64> {
    let cfg = read_config(false)?;
    let s = settings()?;
    let net = cfg.net()?;
    let source = if preview { None } else { local_route(net, &s) };
    let mut devices = inventory(&cfg, &s, source)?;
    if !preview {
        for chunk in devices.chunks_mut(16) {
            thread::scope(|scope| {
                for d in chunk {
                    scope.spawn(|| probe(d, &cfg, source.is_some()));
                }
            });
        }
        if source.is_some() {
            let table = neighbors(net);
            for d in &mut devices {
                if d.kind == Kind::Mesh
                    && d.ping == Some(true)
                    && table.get(&d.mac).copied() != d.ip
                {
                    d.ping = None;
                }
            }
        }
    }
    let mut snapshot = Snapshot {
        at: now(),
        refresh: s.refresh_seconds,
        devices,
        online: source.is_some(),
    };
    draw::render(folder, &s, net, &mut snapshot, page)?;
    atomic(&folder.join("status.json"), &serde_json::to_vec(&snapshot)?)?;
    let mut xml=String::from("<background><starttime><year>2025</year><month>1</month><day>1</day><hour>0</hour><minute>0</minute><second>0</second></starttime>");
    let dir = folder
        .to_str()
        .context("Non-UTF8 path")?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    for (a, b) in [("low", "high"), ("high", "low")] {
        xml+=&format!("<transition type=\"overlay\"><duration>4.0</duration><from>{dir}/{a}.png</from><to>{dir}/{b}.png</to></transition>");
    }
    xml += "</background>";
    let file = folder.join("live.xml");
    atomic(&file, xml.as_bytes())?;
    if !preview {
        if let Some(background) = env::var_os("LABENCIO_BACKGROUND") {
            atomic(Path::new(&background), xml.as_bytes())?;
        }
    }
    Ok(s.refresh_seconds)
}
pub fn launch(args: &[String]) -> Result<()> {
    if args[0] == "desktop" {
        #[cfg(feature = "desktop")]
        return app::run(&args[1..]);
        #[cfg(not(feature = "desktop"))]
        bail!("Enable the desktop feature");
    }
    if let [_, flag, path] = args {
        if flag == "--preview" {
            let dest = PathBuf::from(path);
            fs::create_dir_all(&dest)?;
            publish(&dest.canonicalize()?, true, 0)?;
            return Ok(());
        }
    }
    ensure!(
        args.len() == 1 || args[1..] == ["--once"],
        "Usage: labencio wallpaper [--once | --preview DIR]"
    );
    let folder = runtime()?;
    let mut page = 0;
    loop {
        let start = Instant::now();
        let seconds = publish(&folder, false, page)?;
        if args.len() > 1 {
            return Ok(());
        }
        page += 1;
        while start.elapsed() < Duration::from_secs(seconds) {
            if fs::remove_file(folder.join("refresh")).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
    }
}
