//! Fixed read-only probes for the local machine and configured SSH aliases.
use super::*;
use serde_json::{json, Value};
use std::time::Duration;

fn number(s: &str, min: f64, max: f64) -> Option<f64> {
    s.trim_end_matches('%')
        .parse::<f64>()
        .ok()
        .filter(|x| (min..=max).contains(x))
}

fn decode(output: &str) -> Result<Value> {
    let mut result = json!({});
    let mut disks = Vec::new();
    for line in output.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("net") => {
                let fields: Vec<_> = words.collect();
                if let [iface, rx, tx] = fields.as_slice() {
                    result["interface"] = json!(iface);
                    result["rx_bytes_per_sec"] = json!(rx.parse::<u64>().ok());
                    result["tx_bytes_per_sec"] = json!(tx.parse::<u64>().ok());
                }
            }
            Some("usage") => {
                let fields: Vec<_> = words.collect();
                if let [kind, t, disk, up, cpu, mem] = fields.as_slice() {
                    result["temperature_source"] = json!(kind);
                    result["temperature_c"] = json!(number(t, 1., 150000.).map(|v| v / 1000.));
                    result["disk_percent"] = json!(number(disk, 0., 100.));
                    result["uptime_seconds"] = json!(up.parse::<u64>().ok());
                    result["cpu_percent"] = json!(number(cpu, 0., 100.));
                    result["memory_percent"] = json!(number(mem, 0., 100.));
                }
            }
            Some("runner") => {
                result["runner"] = json!(words
                    .next()
                    .filter(|x| matches!(*x, "IDLE" | "BUSY" | "OFFLINE")))
            }
            Some("disk") => disks.push(words.collect::<Vec<_>>().join(" ")),
            Some(
                key @ ("kernel" | "arch" | "os" | "cores" | "chip" | "load" | "tasks" | "MemTotal"
                | "MemAvailable" | "SwapFree" | "SwapTotal" | "Cached" | "address" | "mtu"
                | "operstate" | "speed" | "rxsum" | "txsum" | "errors"),
            ) => {
                result[key] = json!(words.collect::<Vec<_>>().join(" "));
            }
            _ => {}
        }
    }
    if !disks.is_empty() {
        result["disk"] = json!(disks);
    }
    ensure!(
        result["uptime_seconds"].is_number() || result["kernel"].is_string(),
        "No measurements"
    );
    Ok(result)
}

pub(super) fn ssh_command(cfg: &Config, name: &str) -> Result<Command> {
    let h = cfg.hosts.get(name).context("Unknown host")?;
    ensure!(wake::valid_host(name), "Invalid host");
    let mut ssh = Command::new("ssh");
    ssh.args([
        "-S",
        "none",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=4",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oProxyJump=none",
        "-oProxyCommand=none",
    ]);

    if let (Some(net), Some(ip), Some(user)) = (&cfg.network, h.ip, h.user.as_deref()) {
        ssh.arg(format!("-oHostName={ip}"))
            .arg(format!(
                "-oHostKeyAlias={}",
                h.host_key_alias.as_deref().unwrap_or(name)
            ))
            .args(["-p", &net.ssh_port.to_string(), "-l", user]);
    }
    Ok(ssh)
}

pub(super) fn sample(cfg: &Config, host: Option<&str>, details: bool) -> Result<Value> {
    let gateway = cfg
        .network
        .as_ref()
        .map(|n| n.gateway)
        .unwrap_or(Ipv4Addr::LOCALHOST);
    let probe = if details {
        include_str!("details.sh")
    } else {
        include_str!("metrics.sh")
    };
    let mut script = format!("target={gateway}\n{probe}");
    let out = if let Some(name) = host {
        let h = cfg.hosts.get(name).context("Unknown host")?;
        ensure!(wake::valid_host(name), "Invalid host");
        if h.hardware.runner && !details {
            script.push_str(
                r#"
if procs=$(ps -eo comm=); then
    if echo "$procs" | grep -qx Runner.Worker; then echo runner BUSY
    elif echo "$procs" | grep -qx Runner.Listener; then echo runner IDLE
    else echo runner OFFLINE; fi
fi
"#,
            );
        }
        let mut ssh = ssh_command(cfg, name)?;
        ssh.arg("-T");
        let command = format!("sh <<'LABENCIO_PROBE'\n{script}\nLABENCIO_PROBE");
        let reply =
            wake::run_ssh(ssh, name, &command, Duration::from_secs(10))?.context("Timeout")?;
        ensure!(reply.success, "SSH probe failed");
        reply.out
    } else {
        let output = Command::new("sh").args(["-c", &script]).output()?;
        ensure!(output.status.success(), "Local probe failed");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    decode(&out)
}

pub fn run(args: &[String], cfg: &Config) -> Result<()> {
    ensure!(
        args.first().is_some_and(|s| s == "--json"),
        "Usage: labencio metrics --json [HOST|--local] [--details]"
    );
    let details = args.last().is_some_and(|a| a == "--details");
    let selection = &args[1..args.len() - usize::from(details)];
    match selection {
        [] if !details => {
            let names: Vec<_> = cfg.hosts.keys().collect();
            let mut rows = BTreeMap::new();
            for batch in names.chunks(12) {
                std::thread::scope(|scope| {
                    let jobs: Vec<_> = batch
                        .iter()
                        .map(|name| (*name, scope.spawn(move || sample(cfg, Some(name), false))))
                        .collect();
                    for (name, job) in jobs {
                        rows.insert(name, job.join().ok().and_then(Result::ok));
                    }
                });
            }
            println!("{}", json!({"version":1,"hosts":rows}));
        }
        [name] => {
            let host = (name != "--local").then_some(name.as_str());
            println!("{}", sample(cfg, host, details)?);
        }
        _ => bail!("Select one machine for --details"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn readings() {
        let row = super::decode("net eth0 123 0\nusage CPU - 5% 1234 3.2 12\nrunner BUSY").unwrap();
        assert_eq!(row["rx_bytes_per_sec"], 123);
        assert!(row["temperature_c"].is_null());
        assert_eq!(row["disk_percent"], 5.);
        assert_eq!(row["runner"], "BUSY");
        assert!(super::decode("unrelated banner").is_err());
    }
}
