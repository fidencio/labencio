use anyhow::{ensure, Context, Result};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};
use zeroize::Zeroizing;

fn read<const N: usize>(s: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    s.read_exact(&mut b)?;
    Ok(b)
}
fn fields(parts: &[&[u8]]) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    for p in parts {
        b.push(u8::try_from(p.len())?);
        b.extend_from_slice(p)
    }
    Ok(b)
}
fn take<'a>(s: &mut &'a [u8]) -> Result<&'a [u8]> {
    let (&n, rest) = s.split_first().context("Missing challenge field")?;
    ensure!(n as usize <= rest.len(), "Truncated challenge");
    let (v, r) = rest.split_at(n as usize);
    *s = r;
    Ok(v)
}
fn auth(s: &mut (impl Read + Write), method: u8, body: &[u8]) -> Result<(u8, Vec<u8>)> {
    let mut msg = vec![0x13, 0, 0, 0, method];
    msg.extend((body.len() as u32).to_le_bytes());
    msg.extend(body);
    s.write_all(&msg)?;
    let hdr = read::<9>(s)?;
    let len = u32::from_le_bytes(hdr[5..].try_into()?) as usize;
    ensure!(
        hdr[0] == 0x14 && hdr[4] == method && len <= 4096,
        "Unexpected AMT authentication reply"
    );
    let mut reply = vec![0; len];
    s.read_exact(&mut reply)?;
    Ok((hdr[1], reply))
}
// Intel AMT redirection Digest authentication, method 4.
fn greeting(s: &mut (impl Read + Write)) -> Result<()> {
    s.write_all(b"\x10\x01\0\0KVMR")?;
    ensure!(read::<4>(s)?[..2] == [0x11, 0], "KVM unavailable");
    Ok(())
}
fn login(s: &mut (impl Read + Write), user: &[u8], pw: &[u8]) -> Result<()> {
    greeting(s)?;
    let n = read::<9>(s)?[8] as usize;
    s.read_exact(&mut vec![0; n])?;
    ensure!(
        auth(s, 0, &[])?.1.contains(&4),
        "Digest with nonce unavailable"
    );
    let uri = b"/RedirectionService";
    let (status, data) = auth(s, 4, &fields(&[user, b"", b"", uri, b"", b"", b"", b""])?)?;
    ensure!(status == 1, "Missing AMT challenge");
    let mut parts = data.as_slice();
    let realm = take(&mut parts)?;
    let nonce = take(&mut parts)?;
    let qop = take(&mut parts)?;
    ensure!(
        qop == b"auth" && !nonce.is_empty(),
        "Unsupported AMT challenge"
    );
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("Random source unavailable"))?;
    let cnonce = format!("{:032x}", u128::from_be_bytes(random));
    let nc = b"00000001";
    let hash = |pieces: &[&[u8]]| {
        let buf = Zeroizing::new(pieces.join(&b':'));
        Zeroizing::new(format!("{:x}", md5::compute(&*buf)))
    };
    let a = hash(&[user, realm, pw]);
    let b = hash(&[b"POST", uri]);
    let response = hash(&[
        a.as_bytes(),
        nonce,
        nc,
        cnonce.as_bytes(),
        qop,
        b.as_bytes(),
    ]);
    let payload = fields(&[
        user,
        realm,
        nonce,
        uri,
        cnonce.as_bytes(),
        nc,
        response.as_bytes(),
        qop,
    ])?;
    ensure!(
        auth(s, 4, &payload)?.0 == 0,
        "AMT authentication failed. No retry."
    );
    s.write_all(b"\x40\0\0\0\0\0\0\0")?;
    let mut code = read::<1>(s)?[0];
    if code == 0xf0 {
        eprintln!("AMT reports session recording");
        code = read::<1>(s)?[0]
    }
    ensure!(
        code == 0x41 && read::<7>(s)?[0] == 0,
        "Cannot start AMT KVM"
    );
    let version = read::<12>(s)?;
    ensure!(
        &version == b"RFB 004.000\n" || &version == b"RFB 003.008\n",
        "Unsupported KVM version"
    );
    Ok(())
}

use crate::tls::{Pin, Stream};
fn open(ip: Ipv4Addr, pin: Option<Pin>) -> Result<Stream> {
    let port = if pin.is_some() { 16995 } else { 16994 };
    let stream = TcpStream::connect_timeout(&SocketAddr::from((ip, port)), Duration::from_secs(6))
        .with_context(|| format!("AMT listener on {port}"))?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    Stream::new(stream, ip, pin)
}
pub fn check(ip: Ipv4Addr, pin: Option<Pin>) -> Result<()> {
    greeting(&mut open(ip, pin)?)?;
    println!("AMT KVM greeting accepted.");
    Ok(())
}
pub fn connect(ip: Ipv4Addr, pin: Option<Pin>, user: &str, pw: &str) -> Result<Stream> {
    let mut stream = open(ip, pin)?;
    login(&mut stream, user.as_bytes(), pw.as_bytes())?;
    Ok(stream)
}
