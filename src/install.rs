use super::*;
use std::os::unix::process::CommandExt;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pxe {
    server: String,
    switch: Ipv4Addr,
    vlan: u16,
    subnet: String,
    tree: String,
    #[serde(default = "admin")]
    username: String,
    #[serde(default)]
    switch_keyring: bool,
}

#[derive(serde::Serialize)]
struct Session<'a> {
    #[serde(flatten)]
    pxe: &'a Pxe,
    lan: &'a str,
    original_ip: Option<Ipv4Addr>,
    server_mac: Option<&'a str>,
}

pub fn run(args: &[String]) -> Result<()> {
    let (mode, name) = match args {
        [name] => ("install", name),
        [flag, name]
            if flag == "--ports"
                || flag == "--check-switch"
                || flag == "--check"
                || flag == "--restore"
                || flag == "--test" =>
        {
            (flag.as_str(), name)
        }
        _ => bail!("Expected install [--ports|--check-switch|--check|--test|--restore] HOST"),
    };
    ensure!(wake::valid_host(name), "Invalid host");
    let cfg = read_config(false)?;
    let host = cfg.hosts.get(name).context("Unknown target")?;
    let mac = host
        .ethernet_mac
        .as_deref()
        .context("Missing Ethernet MAC")?;
    ensure!(wake::valid_mac(mac), "Invalid MAC");
    let net = cfg.net()?;
    let pxe = net
        .pxe
        .as_ref()
        .context("Configure [pxe] in networks.toml")?;
    net.client(pxe.switch)?;
    let server = cfg.hosts.get(&pxe.server);
    let session = Session {
        pxe,
        lan: &net.subnet,
        original_ip: server.and_then(|h| h.ip),
        server_mac: server.and_then(|h| h.ethernet_mac.as_deref()),
    };
    if !matches!(mode, "--restore" | "--check-switch") {
        ensure!(
            session.server_mac.is_some_and(wake::valid_mac),
            "Missing or invalid server Ethernet MAC"
        );
        session
            .original_ip
            .context("Missing PXE server inventory IP")?;
    }
    // Keep the session controller in the foreground on Ctrl+C.
    let error = Command::new("python3")
        .args(["-c", include_str!("install.py")])
        .arg(env::current_exe()?)
        .arg(toml::to_string(&session)?)
        .args([
            name.as_str(),
            mac,
            host.host_key_alias.as_deref().unwrap_or(name),
            host.user.as_deref().context("Missing SSH user")?,
            mode,
        ])
        .env("LABENCIO_SERVER_SCRIPT", include_str!("install-server.sh"))
        .exec();
    Err(error).context("Start installation controller")
}
