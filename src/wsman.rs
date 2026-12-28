//! WS-Management using the system curl's HTTP Digest support.
use super::*;
use roxmltree::{Document, Node};
use std::process::Stdio;
const CIM: &str = "http://schemas.dmtf.org/wbem/wscim/1/cim-schema/2/";
const ENUM: &str = "http://schemas.xmlsoap.org/ws/2004/09/enumeration";
const AMT: &str = "http://intel.com/wbem/wscim/1/amt-schema/1/";
const IPS: &str = "http://intel.com/wbem/wscim/1/ips-schema/1/";
const TRANSFER: &str = "http://schemas.xmlsoap.org/ws/2004/09/transfer";
struct Client<'a> {
    url: String,
    pin: Option<tls::Pin>,
    user: &'a str,
    pw: &'a str,
}
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn find<'a>(doc: &'a Document, key: &str) -> Result<&'a str> {
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == key)
        .and_then(|n| n.text())
        .with_context(|| format!("Missing {key}"))
}
fn property(obj: Node, key: &str) -> Option<String> {
    obj.children()
        .find(|n| n.is_element() && n.tag_name().name() == key)
        .and_then(|n| n.text())
        .map(str::to_owned)
}
fn resource(class: &str) -> String {
    format!(
        "{}{class}",
        if class.starts_with("AMT_") {
            AMT
        } else if class.starts_with("IPS_") {
            IPS
        } else {
            CIM
        }
    )
}
fn selectors(pairs: &[(&str, &str)]) -> String {
    let mut s = String::from("<w:SelectorSet>");
    for (k, v) in pairs {
        s += &format!(r#"<w:Selector Name="{k}">{}</w:Selector>"#, xml(v));
    }
    s + "</w:SelectorSet>"
}
fn reference(class: &str, keys: &[(&str, &str)]) -> String {
    format!("<a:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing</a:Address><a:ReferenceParameters><w:ResourceURI>{CIM}{class}</w:ResourceURI>{}</a:ReferenceParameters>",selectors(keys))
}
impl Client<'_> {
    fn send(&self, class: &str, action: &str, select: &str, body: &str) -> Result<String> {
        let uri = resource(class);
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Random source unavailable"))?;
        bytes[6] = bytes[6] & 15 | 64;
        bytes[8] = bytes[8] & 63 | 128;
        let id = format!("{:032x}", u128::from_be_bytes(bytes));
        let id = format!(
            "{}-{}-{}-{}-{}",
            &id[..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..]
        );
        let req = format!(
            r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" xmlns:n="{ENUM}" xmlns:p="{uri}"><s:Header><a:To>{}</a:To><w:ResourceURI s:mustUnderstand="true">{uri}</w:ResourceURI><a:ReplyTo><a:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo><a:Action s:mustUnderstand="true">{action}</a:Action><a:MessageID>uuid:{id}</a:MessageID>{select}</s:Header><s:Body>{body}</s:Body></s:Envelope>"#,
            self.url
        );
        let mut curl = Command::new("curl");
        curl.arg("-q");
        if let Some(pin) = self.pin {
            pin.curl(&mut curl);
        }
        let mut cmd = curl
            .args([
                "--noproxy",
                "*",
                "--digest",
                "-sS",
                "--max-time",
                "15",
                "--max-filesize",
                "1048576",
                "-K",
                "-",
                "-H",
                "Content-Type: application/soap+xml;charset=UTF-8",
                "--data-binary",
                &req,
                "-w",
                "%{http_code}",
                &self.url,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Start curl")?;
        let mut cfg = Zeroizing::new(format!("user = \"{}:", self.user));
        for c in self.pw.chars() {
            if c == '\\' || c == '"' {
                cfg.push('\\')
            }
            cfg.push(c)
        }
        cfg.push_str("\"\n");
        cmd.stdin.take().unwrap().write_all(cfg.as_bytes())?;
        let out = cmd.wait_with_output()?;
        ensure!(out.status.success(), "WS-Man transport failed");
        let raw = String::from_utf8(out.stdout)?;
        ensure!(raw.len() >= 3, "No response from AMT");
        let (text, status) = raw.split_at(raw.len() - 3);
        ensure!(status != "401", "AMT login refused. Stopping.");
        if let Ok(doc) = Document::parse(text) {
            if doc.descendants().any(|n| n.tag_name().name() == "Fault") {
                bail!(
                    "{class} fault: {:?}",
                    find(&doc, "Text").unwrap_or("unknown")
                )
            }
        }
        ensure!(status == "200", "{class} returned HTTP {status}");
        Ok(text.to_string())
    }
    fn enumerate(&self, class: &str) -> Result<String> {
        let result = self.send(class, &format!("{ENUM}/Enumerate"), "", "<n:Enumerate/>")?;
        let doc = Document::parse(&result)?;
        if let Ok(ctx) = find(&doc, "EnumerationContext") {
            return self.send(class,&format!("{ENUM}/Pull"),"",&format!("<n:Pull><n:EnumerationContext>{}</n:EnumerationContext><n:MaxElements>8</n:MaxElements></n:Pull>",xml(ctx)));
        }
        Ok(result)
    }
    fn method(&self, class: &str, name: &str, params: &str) -> Result<()> {
        let r = self.send(
            class,
            &format!("{}/{name}", resource(class)),
            "",
            &format!("<p:{name}_INPUT>{params}</p:{name}_INPUT>"),
        )?;
        let doc = Document::parse(&r)?;
        let code = find(&doc, "ReturnValue")?;
        ensure!(
            code == "0",
            "{name} returned {code}. Verify status before retrying."
        );
        Ok(())
    }
    fn power(&self, state: u8) -> Result<()> {
        let target = reference(
            "CIM_ComputerSystem",
            &[
                ("CreationClassName", "CIM_ComputerSystem"),
                ("Name", "ManagedSystem"),
            ],
        );
        self.method(
            "CIM_PowerManagementService",
            "RequestPowerStateChange",
            &format!(
                "<p:PowerState>{state}</p:PowerState><p:ManagedElement>{target}</p:ManagedElement>"
            ),
        )
    }
    fn bios(&self) -> Result<()> {
        let class = "AMT_BootSettingData";
        let r = self.enumerate(class)?;
        let doc = Document::parse(&r)?;
        let obj = doc
            .descendants()
            .find(|n| n.tag_name().name() == class)
            .context("Boot settings unavailable")?;
        let id = property(obj, "InstanceID").context("Missing boot settings ID")?;
        let select = selectors(&[("InstanceID", &id)]);
        let body = bios_settings(obj)?;
        self.send(class, &format!("{TRANSFER}/Put"), &select, &body)?;
        let target = reference(
            "CIM_BootConfigSetting",
            &[("InstanceID", "Intel(r) AMT: Boot Configuration 0")],
        );
        self.method(
            "CIM_BootService",
            "SetBootConfigRole",
            &format!("<p:BootConfigSetting>{target}</p:BootConfigSetting><p:Role>1</p:Role>"),
        )
        .context("BIOS setting updated but one-time activation unconfirmed")?;

        Ok(())
    }
}
fn bios_settings(obj: Node) -> Result<String> {
    ensure!(
        property(obj, "BIOSSetup").is_some(),
        "BIOS setup flag unavailable"
    );
    let mut body = "<p:AMT_BootSettingData>".to_owned();
    for n in obj.children().filter(|n| n.is_element()) {
        ensure!(
            !n.children().any(|x| x.is_element()) && n.attributes().len() == 0,
            "Unsupported complex boot settings"
        );
        let k = n.tag_name().name();
        let v = if k == "BIOSSetup" {
            "true"
        } else {
            n.text().unwrap_or("")
        };
        body += &format!("<p:{k}>{}</p:{k}>", xml(v));
    }
    Ok(body + "</p:AMT_BootSettingData>")
}
fn client<'a>(ip: Ipv4Addr, pin: Option<tls::Pin>, user: &'a str, pw: &'a str) -> Client<'a> {
    Client {
        pin,
        url: if pin.is_some() {
            format!("https://{ip}:16993/wsman")
        } else {
            format!("http://{ip}:16992/wsman")
        },
        user,
        pw,
    }
}
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub(super) fn is_off(ip: Ipv4Addr, pin: Option<tls::Pin>, user: &str, pw: &str) -> Result<bool> {
    let state = client(ip, pin, user, pw).enumerate("CIM_AssociatedPowerManagementService")?;
    let doc = Document::parse(&state)?;
    Ok(find(&doc, "PowerState")? == "8")
}
pub fn execute(ip: Ipv4Addr, pin: Option<tls::Pin>, user: &str, pw: &str, a: Action) -> Result<()> {
    let c = client(ip, pin, user, pw);
    match a {
        Action::Status => {
            for (cls, keys) in [
                ("CIM_AssociatedPowerManagementService", &["PowerState"][..]),
                ("CIM_KVMRedirectionSAP", &["EnabledState"][..]),
                ("AMT_RedirectionService", &["ListenerEnabled"][..]),
                (
                    "IPS_OptInService",
                    &["OptInRequired", "CanModifyOptInPolicy"][..],
                ),
            ] {
                let r = c.enumerate(cls)?;
                let doc = Document::parse(&r)?;
                for &k in keys {
                    let raw = find(&doc, k)?;
                    let desc = match (k, raw) {
                        ("PowerState", "2") => "on",
                        ("PowerState", "8") => "off",
                        ("PowerState", "3" | "4") => "sleep",
                        ("PowerState", "7") => "hibernating",
                        ("EnabledState", "6") => "KVM enabled, idle",
                        ("EnabledState", "2") => "KVM active",
                        ("EnabledState", "3") => "KVM disabled",
                        ("OptInRequired", "0") => "no local consent required",
                        ("OptInRequired", "1") => "local KVM consent required",
                        _ => raw,
                    };
                    println!("{k:<22} {desc}");
                }
            }
            Ok(())
        }
        Action::PowerOn => c.power(2),
        Action::PowerOff => c.power(8),
        Action::Reboot => c.power(10),
        Action::Bios => {
            let state = c.enumerate("CIM_AssociatedPowerManagementService")?;
            ensure!(
                find(&Document::parse(&state)?, "PowerState")? == "2",
                "BIOS requires a powered-on host"
            );
            c.bios()?;
            c.power(10).context(
                "Firmware setup armed, reset unconfirmed. Check the console before retrying",
            )?;
            eprintln!("Reset accepted. Use the console to select boot options in firmware.");
            Ok(())
        }
        _ => bail!("Not a management operation"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve() {
        let d = Document::parse("<obj><BIOSSetup>false</BIOSSetup><Other>A&amp;B</Other></obj>")
            .unwrap();
        let b = bios_settings(d.root_element()).unwrap();
        assert!(b.contains(">true<"));
        assert!(b.contains(">A&amp;B<"));
    }
}
