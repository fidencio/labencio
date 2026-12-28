//! Authenticate self-signed AMT endpoints by a configured SHA-256 SPKI pin.
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::{Arc, Mutex},
};

// These AMT generations use conventional TLS 1.2/1.3 cipher suites.
#[allow(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(try_from = "String")]
pub struct Pin([u8; 32]);
impl TryFrom<String> for Pin {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<Self> {
        let bytes = STANDARD.decode(s)?;
        ensure!(bytes.len() == 32, "Expected base64 SHA-256 SPKI pin");
        Ok(Self(bytes.try_into().unwrap()))
    }
}
impl Pin {
    pub fn encoded(self) -> String {
        STANDARD.encode(self.0)
    }
    pub fn curl(self, cmd: &mut std::process::Command) {
        // The pinned key authenticates this self-signed endpoint instead of a CA.
        cmd.args([
            "--insecure",
            "--pinnedpubkey",
            &format!("sha256//{}", self.encoded()),
            "--tlsv1.2",
        ]);
    }
}
impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let leaf = webpki::EndEntityCert::try_from(cert)
            .map_err(|_| Error::General("Invalid AMT certificate".into()))?;
        if Sha256::digest(leaf.subject_public_key_info().as_ref()).as_slice() != self.0 {
            return Err(Error::General(
                "AMT public key does not match configured pin".into(),
            ));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            msg,
            cert,
            sig,
            &provider().signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            msg,
            cert,
            sig,
            &provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

// One framebuffer reader and a concurrent keyboard/pointer writer share TLS state.
pub struct Stream {
    socket: TcpStream,
    tls: Option<Arc<Mutex<ClientConnection>>>,
}
impl Stream {
    pub fn new(mut socket: TcpStream, ip: Ipv4Addr, pin: Option<Pin>) -> Result<Self> {
        let tls = if let Some(pin) = pin {
            let config = ClientConfig::builder_with_provider(Arc::new(provider()))
                .with_safe_default_protocol_versions()?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(pin))
                .with_no_client_auth();
            let mut session =
                ClientConnection::new(Arc::new(config), ServerName::IpAddress(ip.into()))?;
            while session.is_handshaking() {
                session.complete_io(&mut socket)?;
            }
            Some(Arc::new(Mutex::new(session)))
        } else {
            None
        };
        Ok(Self { socket, tls })
    }
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            socket: self.socket.try_clone()?,
            tls: self.tls.clone(),
        })
    }
    pub fn shutdown(&self, how: std::net::Shutdown) -> io::Result<()> {
        self.socket.shutdown(how)
    }
    pub fn set_read_timeout(&self, t: Option<std::time::Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(t)
    }
}
fn send_pending(conn: &mut ClientConnection, socket: &mut TcpStream) -> io::Result<()> {
    while conn.wants_write() {
        if conn.write_tls(socket)? == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
    }
    Ok(())
}
impl Read for Stream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let Some(shared) = &self.tls else {
            return self.socket.read(out);
        };
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let mut conn = shared
                .lock()
                .map_err(|_| io::Error::other("TLS session closed"))?;
            match conn.reader().read(out) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                other => return other,
            }
            // Wait outside the lock so an idle screen cannot block user input.
            drop(conn);
            self.socket.peek(&mut [0])?;
            let mut conn = shared
                .lock()
                .map_err(|_| io::Error::other("TLS session closed"))?;
            conn.read_tls(&mut self.socket)?;
            conn.process_new_packets().map_err(io::Error::other)?;
            send_pending(&mut conn, &mut self.socket)?;
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(shared) = &self.tls else {
            return self.socket.write(buf);
        };
        let mut conn = shared
            .lock()
            .map_err(|_| io::Error::other("TLS session closed"))?;
        let n = conn.writer().write(buf)?;
        send_pending(&mut conn, &mut self.socket)?;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}
