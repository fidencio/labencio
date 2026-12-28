use super::*;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use std::process::Stdio;

pub(super) struct Switch {
    base: String,
    cookies: tempfile::NamedTempFile,
    pub started: Instant,
}

#[cfg(target_os = "linux")]
fn credential(p: &Pxe, save: Option<&str>) -> Result<Option<Zeroizing<String>>> {
    use secret_service::{blocking::SecretService, EncryptionType};
    let bus = SecretService::connect(EncryptionType::Dh)?;
    let service = format!("labencio-switch-{}", p.switch);
    let attrs = std::collections::HashMap::from([
        ("service", service.as_str()),
        ("user", p.username.as_str()),
        ("xdg:schema", "org.labencio.Switch"),
    ]);
    if let Some(password) = save {
        let collection = bus.get_default_collection()?;
        if collection.is_locked()? {
            collection.unlock()?;
        }
        collection.create_item(
            &format!("Labencio switch {}@{}", p.username, p.switch),
            attrs,
            password.as_bytes(),
            true,
            "text/plain",
        )?;
        return Ok(None);
    }
    let items = bus.search_items(attrs)?;
    let mut all = items.unlocked.into_iter().chain(items.locked);
    let Some(item) = all.next() else {
        return Ok(None);
    };
    ensure!(all.next().is_none(), "Multiple saved switch credentials");
    if item.is_locked()? {
        item.unlock()?
    }
    Ok(Some(Zeroizing::new(
        String::from_utf8(item.get_secret()?)
            .map_err(|_| anyhow::anyhow!("Invalid keyring entry"))?,
    )))
}
#[cfg(not(target_os = "linux"))]
fn credential(_: &Pxe, _: Option<&str>) -> Result<Option<Zeroizing<String>>> {
    bail!("Switch keyring requires Linux. Set switch_keyring=false to prompt.")
}

impl Switch {
    pub fn login(p: &Pxe) -> Result<Self> {
        let sw = Self {
            base: format!("http://{}/", p.switch),
            cookies: tempfile::NamedTempFile::new()?,
            started: Instant::now(),
        };
        let saved = if p.switch_keyring {
            credential(p, None)?
        } else {
            None
        };
        let store = p.switch_keyring && saved.is_none();
        let pw = match saved {
            Some(pw) => pw,
            None => Zeroizing::new(rpassword::prompt_password(format!(
                "{} switch password (HTTP, trusted LAN only): ",
                p.switch
            ))?),
        };
        ensure!(!pw.is_empty(), "Empty switch password");
        let body = Zeroizing::new(format!(
            "username={}&password={}&logon=Login",
            utf8_percent_encode(&p.username, NON_ALPHANUMERIC),
            utf8_percent_encode(&pw, NON_ALPHANUMERIC)
        ));
        let reply = sw.request("logon.cgi", Some(&body))?;
        let compact: String = reply.split_whitespace().collect();
        for field in ["logonInfo=newArray(", "errType="] {
            if let Some((_, tail)) = compact.split_once(field) {
                let code = tail.split(|c: char| !c.is_ascii_digit()).next().unwrap();
                ensure!(
                    code.is_empty() || code == "0",
                    "Switch rejected login (code {code})"
                );
            }
        }
        ensure!(
            fs::read_to_string(sw.cookies.path())?
                .lines()
                .any(|l| l.split('\t').count() == 7),
            "No switch session cookie"
        );
        if store {
            sw.read()?;
            credential(p, Some(&pw))?;
            println!("Switch password saved in GNOME Keyring.")
        }
        Ok(sw)
    }
    // Never pass credentials in argv, follow redirects, or use a configured proxy.
    fn request(&self, path: &str, body: Option<&str>) -> Result<String> {
        let mut cmd = Command::new("curl");
        cmd.args([
            "-q",
            "--noproxy",
            "*",
            "-fsS",
            "--max-time",
            "6",
            "--max-filesize",
            "200000",
            "--referer",
            &self.base,
            "--cookie",
        ])
        .arg(self.cookies.path())
        .arg("--cookie-jar")
        .arg(self.cookies.path());
        if body.is_some() {
            cmd.args(["--data-binary", "@-"]).stdin(Stdio::piped());
        }
        let mut child = cmd
            .arg(format!("{}{path}", self.base))
            .stdout(Stdio::piped())
            .spawn()?;
        if let Some(data) = body {
            child.stdin.take().unwrap().write_all(data.as_bytes())?;
        }
        let result = child.wait_with_output()?;
        ensure!(result.status.success(), "Switch request failed");
        Ok(String::from_utf8(result.stdout)?)
    }
    pub fn counters(&self) -> Result<Stats> {
        stats(&self.request("PortStatisticsRpm.htm", None)?)
    }
}

pub(super) type Stats = [(u64, u64, u64); 8];
fn stats(page: &str) -> Result<Stats> {
    let s: String = page.split_whitespace().collect();
    ensure!(
        s.contains("varmax_port_num=8;"),
        "Expected eight switch ports"
    );
    let values = |key: &str| -> Result<Vec<u64>> {
        let (_, v) = s.split_once(key).context("Missing statistics")?;
        let (a, _) = v.split_once(']').context("Incomplete statistics")?;
        Ok(a.trim_end_matches(',')
            .split(',')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?)
    };
    let links = values("link_status:[")?;
    let data = values("pkts:[")?;
    ensure!(
        links.len() >= 8 && data.len() >= 32,
        "Incomplete statistics"
    );
    Ok(std::array::from_fn(|i| {
        (links[i], data[4 * i + 2], data[4 * i])
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    state: u8,
    port_num: u8,
    lag_ids: Vec<u8>,
    vids: Vec<u16>,
    count: usize,
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    tag_mbrs: Vec<u8>,
    #[serde(default)]
    untag_mbrs: Vec<u8>,
    #[serde(default)]
    mbrs: Vec<u8>,
    #[serde(default)]
    pvids: Vec<u16>,
}
fn table(page: &str, key: &str) -> Result<Table> {
    let (_, tail) = page
        .split_once(key)
        .context("Missing switch table. Check login and firmware")?;
    let object = tail
        .trim_start()
        .strip_prefix('=')
        .context("Invalid switch table")?
        .trim_start();
    let end = object.find('}').context("Truncated switch table")?;
    let t: Table = json5::from_str(&object[..=end])?;
    ensure!(
        t.state == 1 && t.port_num == 8 && t.lag_ids == [0; 8] && t.vids.len() == t.count,
        "Expected 802.1Q on eight ports without aggregation"
    );
    Ok(t)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    rows: BTreeMap<u16, (String, u8, u8)>,
    pvids: [u16; 8],
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layout {
    uplink: Option<u8>,
    #[serde(default)]
    reserved_ports: Vec<u8>,
    #[serde(default)]
    vlans: Vec<PermanentVlan>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermanentVlan {
    id: u16,
    name: String,
    access_port: Option<u8>,
}

impl Layout {
    pub(super) fn check_port(&self, port: u8) -> Result<()> {
        ensure!(
            !self.reserved_ports.contains(&port) && Some(port) != self.uplink,
            "Port {port} is reserved and cannot be used for PXE"
        );
        Ok(())
    }
}

pub(super) fn baseline(layout: &Layout, vid: u16) -> Result<State> {
    ensure!((2..=4094).contains(&vid), "Invalid PXE VLAN");
    let mut state = State {
        rows: BTreeMap::from([(1, ("Default".into(), 0, 255))]),
        pvids: [1; 8],
    };
    for &port in &layout.reserved_ports {
        ensure!((1..=8).contains(&port), "Invalid reserved port");
    }
    if let Some(up) = layout.uplink {
        ensure!(
            (1..=8).contains(&up) && !layout.reserved_ports.contains(&up),
            "Invalid VLAN uplink"
        );
    }
    for vlan in &layout.vlans {
        let up = layout.uplink.context("Permanent VLANs require an uplink")?;
        ensure!(
            (2..=4094).contains(&vlan.id)
                && vlan.id != vid
                && !state.rows.contains_key(&vlan.id)
                && !vlan.name.is_empty(),
            "Invalid or conflicting permanent VLAN"
        );
        let mut access = 0;
        if let Some(port) = vlan.access_port {
            ensure!(
                layout.reserved_ports.contains(&port),
                "Reserve VLAN access port {port}"
            );
            let pvid = &mut state.pvids[usize::from(port - 1)];
            ensure!(*pvid == 1, "Duplicate VLAN access port {port}");
            *pvid = vlan.id;
            access = 1 << (port - 1);
            state.rows.get_mut(&1).unwrap().2 &= !access;
        }
        state
            .rows
            .insert(vlan.id, (vlan.name.clone(), 1 << (up - 1), access));
    }
    Ok(state)
}
fn decode(q: &str, p: &str) -> Result<State> {
    let q = table(q, "var qvlan_ds")?;
    let p = table(p, "var pvid_ds")?;
    ensure!(
        q.vids == p.vids
            && [
                q.names.len(),
                q.tag_mbrs.len(),
                q.untag_mbrs.len(),
                p.mbrs.len()
            ] == [q.count; 4],
        "Inconsistent VLAN tables"
    );
    let mut rows = BTreeMap::new();
    for (i, id) in q.vids.into_iter().enumerate() {
        let (t, u) = (q.tag_mbrs[i], q.untag_mbrs[i]);
        ensure!(
            t | u == p.mbrs[i]
                && t & u == 0
                && rows.insert(id, (q.names[i].clone(), t, u)).is_none(),
            "Inconsistent VLAN membership"
        );
    }
    Ok(State {
        rows,
        pvids: p
            .pvids
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid PVID count"))?,
    })
}

pub(super) trait Vlan {
    fn read(&self) -> Result<State>;
    fn write(&self, path: &str) -> Result<()>;
}
impl Vlan for Switch {
    fn read(&self) -> Result<State> {
        decode(
            &self.request("Vlan8021QRpm.htm", None)?,
            &self.request("Vlan8021QPvidRpm.htm", None)?,
        )
    }
    fn write(&self, path: &str) -> Result<()> {
        self.request(path, None)?;
        Ok(())
    }
}
pub(super) struct Plan([State; 4]);
impl Plan {
    pub fn new(ports: Ports, vid: u16, layout: &Layout) -> Result<Self> {
        let Ports {
            port,
            server_port,
            uplink_port,
        } = ports;
        ensure!(
            [port, server_port, uplink_port]
                .iter()
                .all(|i| (1..=8).contains(i))
                && port != server_port
                && port != uplink_port
                && server_port != uplink_port
                && layout.uplink.is_none_or(|up| up == uplink_port)
                && !layout.reserved_ports.contains(&uplink_port),
            "Conflicting ports or unexpected uplink"
        );
        let mask = 1 << (port - 1);
        layout.check_port(port)?;
        layout.check_port(server_port)?;
        let base = baseline(layout, vid)?;
        let mut both = base.clone();
        both.rows
            .insert(vid, ("PXE".into(), 1 << (server_port - 1), mask));
        let mut pvid = both.clone();
        pvid.pvids[usize::from(port - 1)] = vid;
        let mut isolated = pvid.clone();
        isolated.rows.get_mut(&1).unwrap().2 ^= mask;
        Ok(Self([base, both, pvid, isolated]))
    }
    pub fn isolated(&self) -> &State {
        &self.0[3]
    }
    fn change(&self, from: usize, to: usize) -> String {
        let (a, b) = (&self.0[from], &self.0[to]);
        for i in 0..8 {
            if a.pvids[i] != b.pvids[i] {
                return format!("vlanPvidSet.cgi?pbm={}&pvid={}", 1 << i, b.pvids[i]);
            }
        }
        for (vid, (name, t, u)) in &b.rows {
            if a.rows.get(vid) != b.rows.get(vid) {
                let mut url = format!("qvlanSet.cgi?vid={vid}&vname={name}");
                for i in 0..8 {
                    let val = if t & (1 << i) != 0 {
                        1
                    } else if u & (1 << i) != 0 {
                        0
                    } else {
                        2
                    };
                    url += &format!("&selType_{}={val}", i + 1);
                }
                return url + "&qvlan_add=Add%2FModify";
            }
        }
        format!(
            "qvlanSet.cgi?selVlans={}&qvlan_del=Delete",
            a.rows.keys().find(|id| !b.rows.contains_key(id)).unwrap()
        )
    }
    pub fn transition(&self, sw: &impl Vlan, restore: bool) -> Result<()> {
        let state = sw.read()?;
        let mut i = self
            .0
            .iter()
            .position(|v| v == &state)
            .context("Switch outside expected session states")?;
        ensure!(restore || i == 0, "Unexpected switch baseline");
        while i != if restore { 0 } else { 3 } {
            ensure!(sw.read()? == self.0[i], "Switch changed concurrently");
            let next = if restore { i - 1 } else { i + 1 };
            sw.write(&self.change(i, next))?;
            ensure!(sw.read()? == self.0[next], "Switch did not confirm change");
            i = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    fn ports() -> Ports {
        Ports {
            port: 4,
            server_port: 8,
            uplink_port: 1,
        }
    }
    #[test]
    fn switch_tables() {
        let base = "state:1,portNum:8,vids:[1],count:1,lagIds:[0,0,0,0,0,0,0,0],";
        let q = format!("var qvlan_ds = {{{base}names:['Default'],tagMbrs:[0],untagMbrs:[0xFF]}};");
        let p = format!("var pvid_ds = {{{base}mbrs:[0xFF],pvids:[1,1,1,1,1,1,1,1]}};");
        assert_eq!(
            decode(&q, &p).unwrap(),
            baseline(&Layout::default(), 100).unwrap()
        );
        for bad in [
            q.replace("state:1", "state:0"),
            q.replace("0xFF", "0xFD"),
            q.replace("names:['Default']", "names:[]"),
            q.replace("lagIds:[0", "lagIds:[1"),
        ] {
            assert!(decode(&bad, &p).is_err());
        }
        let page = format!(
            "var max_port_num = 8; var all_info = {{link_status:[6,6,6,6,0,6,6,6,0,0],pkts:{:?}}};",
            (0..34).collect::<Vec<_>>()
        );
        assert_eq!(stats(&page).unwrap()[7], (6, 30, 28));
        assert!(stats(&page.replace("8;", "16;")).is_err());
    }
    #[test]
    fn ports_and_urls() {
        for (port, server_port, uplink_port) in
            [(0, 8, 1), (4, 9, 1), (4, 4, 1), (1, 8, 1), (4, 8, 8)]
        {
            assert!(Plan::new(
                Ports {
                    port,
                    server_port,
                    uplink_port
                },
                100,
                &Layout::default(),
            )
            .is_err());
        }
        let plan = Plan::new(ports(), 100, &Layout::default()).unwrap();
        let add = plan.change(0, 1);
        for part in ["selType_4=0", "selType_8=1", "selType_1=2"] {
            assert!(add.contains(part));
        }
        assert_eq!(plan.change(1, 2), "vlanPvidSet.cgi?pbm=8&pvid=100");
        assert!(plan.change(2, 3).contains("selType_4=2"));
        assert_eq!(
            plan.change(1, 0),
            "qvlanSet.cgi?selVlans=100&qvlan_del=Delete"
        );
    }
    struct Fake<'a> {
        plan: &'a Plan,
        index: Cell<usize>,
        ignore: bool,
    }
    impl Vlan for Fake<'_> {
        fn read(&self) -> Result<State> {
            Ok(self.plan.0[self.index.get()].clone())
        }
        fn write(&self, path: &str) -> Result<()> {
            let i = self.index.get();
            let next = if i < 3 && path == self.plan.change(i, i + 1) {
                i + 1
            } else {
                assert!(i > 0);
                assert_eq!(path, self.plan.change(i, i - 1));
                i - 1
            };
            if !self.ignore {
                self.index.set(next)
            }
            Ok(())
        }
    }
    #[test]
    fn permanent_vlans() {
        let mut layout: Layout = toml::from_str(
            r#"
            uplink = 1
            reserved_ports = [7, 8]
            vlans = [
                {id = 90, name = "active", access_port = 8},
                {id = 191, name = "staged"},
            ]
        "#,
        )
        .unwrap();
        let ports = Ports {
            server_port: 5,
            ..ports()
        };
        let plan = Plan::new(ports, 100, &layout).unwrap();
        assert_eq!(plan.0[0].rows[&1].2, 0x7f);
        assert_eq!(plan.isolated().rows[&1].2, 0x77);
        for state in &plan.0 {
            assert_eq!(state.rows[&90], ("active".into(), 1, 128));
            assert_eq!(state.rows[&191], ("staged".into(), 1, 0));
            assert_eq!(state.pvids[6..], [1, 90]);
        }
        assert_eq!(
            plan.change(1, 0),
            "qvlanSet.cgi?selVlans=100&qvlan_del=Delete"
        );
        let sw = Fake {
            plan: &plan,
            index: Cell::new(0),
            ignore: false,
        };
        plan.transition(&sw, false).unwrap();
        for i in 0..4 {
            sw.index.set(i);
            plan.transition(&sw, true).unwrap();
            assert_eq!(sw.read().unwrap(), plan.0[0]);
        }
        for port in [7, 8] {
            assert!(Plan::new(Ports { port, ..ports }, 100, &layout).is_err());
            assert!(Plan::new(
                Ports {
                    server_port: port,
                    ..ports
                },
                100,
                &layout
            )
            .is_err());
        }
        assert!(Plan::new(
            Ports {
                uplink_port: 2,
                ..ports
            },
            100,
            &layout
        )
        .is_err());
        assert!(Plan::new(ports, 90, &layout).is_err());
        layout.vlans[1].access_port = Some(7);
        assert!(Plan::new(ports, 100, &layout)
            .unwrap()
            .transition(&sw, false)
            .is_err());
        layout.vlans[1].access_port = Some(8);
        assert!(baseline(&layout, 100).is_err());
    }

    #[test]
    fn restore_every_partial_state() {
        let plan = Plan::new(ports(), 100, &Layout::default()).unwrap();
        let mut sw = Fake {
            plan: &plan,
            index: Cell::new(0),
            ignore: false,
        };
        plan.transition(&sw, false).unwrap();
        assert_eq!(sw.index.get(), 3);
        for i in 0..4 {
            sw.index.set(i);
            plan.transition(&sw, true).unwrap();
            assert_eq!(
                sw.read().unwrap(),
                baseline(&Layout::default(), 100).unwrap()
            );
        }
        sw.ignore = true;
        assert!(plan.transition(&sw, false).is_err());
    }
}
