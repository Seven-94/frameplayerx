//! TLS for sources: rustls with the ring provider, checking certificates
//! against the ones the system trusts, so new and withdrawn roots arrive with
//! system updates, and fetching a certificate a server's chain leaves out, as
//! browsers do. ureq can't take a verifier of our own, so this replaces the
//! TLS step of its default connector.

use fp_core::sync::lock;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore,
    SignatureScheme, StreamOwned,
};
use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;
use ureq::unversioned::transport::time;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, LazyBuffers, NextTimeout,
    TcpConnector, Transport, TransportAdapter,
};

/// Connections as ureq's default connector makes them (through a CONNECT
/// proxy when one is set), with this module's TLS. `insecure` accepts any
/// certificate, for servers the viewer allowed self-signed ones.
pub(crate) fn connector(insecure: bool) -> impl Connector<(), Out = Box<dyn Transport>> {
    ().chain(ConnectProxyConnector::default())
        .chain(TcpConnector::default())
        .chain(TlsConnector { insecure })
}

#[derive(Debug)]
struct TlsConnector {
    insecure: bool,
}

impl<In: Transport> Connector<In> for TlsConnector {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else {
            return Ok(None);
        };
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(transport.boxed()));
        }
        let config = client_config(self.insecure).ok_or(ureq::Error::Tls(
            "no trusted certificates found on this system",
        ))?;
        let host = details.uri.host().unwrap_or_default();
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| ureq::Error::Tls("invalid server name"))?;
        let mut conn = ClientConnection::new(config, name)?;
        let mut sock = TransportAdapter::new(transport.boxed(), details.current_time.clone());
        sock.set_timeout(remaining(details));
        conn.complete_io(&mut sock)?;
        let buffers = LazyBuffers::new(
            details.config.input_buffer_size(),
            details.config.output_buffer_size(),
        );
        Ok(Some(Box::new(TlsTransport {
            buffers,
            stream: StreamOwned::new(conn, sock),
        })))
    }
}

/// What is left of the connect deadline, which the handshake shares with the
/// TCP connect before it, as in ureq's own TLS.
fn remaining(details: &ConnectionDetails) -> NextTimeout {
    let after = match (details.timeout.after, (details.current_time)(), details.now) {
        (time::Duration::Exact(limit), time::Instant::Exact(now), time::Instant::Exact(start)) => {
            time::Duration::Exact(limit.saturating_sub(now.saturating_duration_since(start)))
        }
        (after, ..) => after,
    };
    NextTimeout {
        after,
        ..details.timeout
    }
}

struct TlsTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for TlsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsTransport").finish_non_exhaustive()
    }
}

impl Transport for TlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        self.stream.write_all(&self.buffers.output()[..amount])?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let input = self.buffers.input_append_buf();
        let amount = self.stream.read(input)?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

/// Built once per process for each mode, so the system's certificates are
/// read once; `None` when the system trusts none.
fn client_config(insecure: bool) -> Option<Arc<ClientConfig>> {
    static VERIFIED: OnceLock<Option<Arc<ClientConfig>>> = OnceLock::new();
    static INSECURE: OnceLock<Option<Arc<ClientConfig>>> = OnceLock::new();
    let slot = if insecure { &INSECURE } else { &VERIFIED };
    slot.get_or_init(|| build_config(insecure)).clone()
}

fn build_config(insecure: bool) -> Option<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .ok()?;
    let verifier: Arc<dyn ServerCertVerifier> = if insecure {
        Arc::new(AnyCertificate)
    } else {
        let roots = system_roots();
        if roots.is_empty() {
            log::error!("no trusted certificates found on this system");
            return None;
        }
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .ok()?;
        Arc::new(FillingVerifier { inner })
    };
    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Some(Arc::new(config))
}

fn system_roots() -> RootCertStore {
    let found = rustls_native_certs::load_native_certs();
    for error in &found.errors {
        log::warn!("reading the system's trusted certificates: {error}");
    }
    let mut roots = RootCertStore::empty();
    let (added, ignored) = roots.add_parsable_certificates(found.certs);
    log::debug!("{added} trusted certificates from the system, {ignored} unreadable");
    roots
}

/// How many missing certificates one connection may fetch.
const MAX_FETCHES: usize = 4;
/// How long fetching one may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Far more than a certificate takes.
const MAX_CERTIFICATE_BYTES: u64 = 64 * 1024;

/// Certificates fetched for chains that left them out, by address.
static FETCHED: LazyLock<Mutex<HashMap<String, CertificateDer<'static>>>> =
    LazyLock::new(Default::default);

/// Checks a server's chain against the system's certificates and, when its
/// issuer is unknown, fetches what the chain leaves out from the addresses
/// its certificates give for their issuers, as browsers do. Some Plex
/// servers send a Let's Encrypt chain ending at YR1 without the copy of
/// Root YR that ISRG Root X1 signed, and no system trusts Root YR itself yet.
/// A fetched certificate is only a link: the chain must still end at one the
/// system trusts.
#[derive(Debug)]
struct FillingVerifier {
    inner: Arc<WebPkiServerVerifier>,
}

impl ServerCertVerifier for FillingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verify = |chain: &[CertificateDer<'_>]| {
            self.inner
                .verify_server_cert(end_entity, chain, server_name, ocsp_response, now)
        };
        let first = verify(intermediates);
        if !unknown_issuer(&first) {
            return first;
        }
        let mut chain = intermediates.to_vec();
        // The top of the chain first, where a link is usually missing.
        let mut todo: Vec<CertificateDer<'_>> = std::iter::once(end_entity)
            .chain(intermediates)
            .cloned()
            .collect();
        let mut fetches = 0;
        while let Some(cert) = todo.pop() {
            for address in issuer_addresses(&cert) {
                if fetches == MAX_FETCHES {
                    return first;
                }
                fetches += 1;
                let Some(issuer) = fetch_certificate(&address) else {
                    continue;
                };
                if issuer.as_ref() == cert.as_ref()
                    || chain.iter().any(|c| c.as_ref() == issuer.as_ref())
                {
                    continue;
                }
                chain.push(issuer.clone());
                let result = verify(&chain);
                if !unknown_issuer(&result) {
                    if result.is_ok() {
                        log::info!(
                            "{}: its chain left out the certificate at {address}",
                            server_name.to_str()
                        );
                    }
                    return result;
                }
                todo.push(issuer);
            }
        }
        first
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn unknown_issuer(result: &Result<ServerCertVerified, rustls::Error>) -> bool {
    matches!(
        result,
        Err(rustls::Error::InvalidCertificate(
            CertificateError::UnknownIssuer
        ))
    )
}

/// The certificate at `address`, fetched once per process.
fn fetch_certificate(address: &str) -> Option<CertificateDer<'static>> {
    if let Some(cert) = lock(&FETCHED).get(address) {
        return Some(cert.clone());
    }
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(FETCH_TIMEOUT))
        .build()
        .new_agent();
    let bytes = match agent.get(address).call().and_then(|mut r| {
        r.body_mut()
            .with_config()
            .limit(MAX_CERTIFICATE_BYTES)
            .read_to_vec()
    }) {
        Ok(bytes) => bytes,
        Err(e) => {
            log::warn!("fetching the certificate at {address}: {e}");
            return None;
        }
    };
    let cert = if bytes.starts_with(b"-----BEGIN") {
        CertificateDer::from_pem_slice(&bytes).ok()
    } else {
        Some(CertificateDer::from(bytes))
    }
    .filter(|c| element(c).is_some_and(|(tag, _, rest)| tag == SEQUENCE && rest.is_empty()));
    let Some(cert) = cert else {
        log::warn!("{address} gave no certificate");
        return None;
    };
    lock(&FETCHED).insert(address.to_string(), cert.clone());
    Some(cert)
}

const SEQUENCE: u8 = 0x30;
const OID: u8 = 0x06;
const OCTET_STRING: u8 = 0x04;
/// `[3]`, a certificate's extensions.
const EXTENSIONS: u8 = 0xa3;
/// `[6]`, a name that is a URI.
const URI: u8 = 0x86;
/// id-pe-authorityInfoAccess, 1.3.6.1.5.5.7.1.1.
const AUTHORITY_INFO_ACCESS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01];
/// id-ad-caIssuers, 1.3.6.1.5.5.7.48.2.
const CA_ISSUERS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02];

/// The `http://` addresses `cert` gives for its issuer's certificate.
fn issuer_addresses(cert: &[u8]) -> Vec<String> {
    let first = |input, tag| {
        elements(input)
            .next()
            .filter(|&(t, _)| t == tag)
            .map(|(_, contents)| contents)
    };
    let Some(extensions) = first(cert, SEQUENCE)
        .and_then(|cert| first(cert, SEQUENCE))
        .and_then(|tbs| elements(tbs).find(|&(tag, _)| tag == EXTENSIONS))
        .and_then(|(_, extensions)| first(extensions, SEQUENCE))
    else {
        return Vec::new();
    };
    elements(extensions)
        .filter_map(|(_, extension)| {
            let mut fields = elements(extension);
            if fields.next()? != (OID, AUTHORITY_INFO_ACCESS) {
                return None;
            }
            // After an optional `critical` flag.
            let (_, value) = fields.find(|&(tag, _)| tag == OCTET_STRING)?;
            first(value, SEQUENCE)
        })
        .flat_map(elements)
        .filter_map(|(_, access)| {
            let mut fields = elements(access);
            if fields.next()? != (OID, CA_ISSUERS) {
                return None;
            }
            match fields.next()? {
                (URI, address) => std::str::from_utf8(address).ok(),
                _ => None,
            }
        })
        .filter(|address| address.starts_with("http://"))
        .map(str::to_string)
        .collect()
}

/// The DER elements one after another in `input`: tag and contents.
fn elements(mut input: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let (tag, contents, rest) = element(input)?;
        input = rest;
        Some((tag, contents))
    })
}

/// The DER element `input` starts with: its tag, its contents and what
/// follows it. Tags of one byte only, as in certificates.
fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&size, rest) = rest.split_first()?;
    let (size, rest) = match size {
        0..=0x7f => (usize::from(size), rest),
        0x81..=0x84 => {
            let (bytes, rest) = rest.split_at_checked(usize::from(size & 0x7f))?;
            (
                bytes.iter().fold(0, |n, &b| (n << 8) | usize::from(b)),
                rest,
            )
        }
        _ => return None,
    };
    let (contents, rest) = rest.split_at_checked(size)?;
    Some((tag, contents, rest))
}

/// Accepts every certificate and handshake signature, as ureq does when
/// verification is off.
#[derive(Debug)]
struct AnyCertificate;

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA1,
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
            SignatureScheme::ED448,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Public certificates from Let's Encrypt, in tests/data/tls.
    fn fixture(name: &str) -> CertificateDer<'static> {
        let path = format!("{}/tests/data/tls/{name}", env!("CARGO_MANIFEST_DIR"));
        CertificateDer::from_pem_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn issuer_addresses_come_from_authority_information_access() {
        assert_eq!(
            issuer_addresses(&fixture("yr1.pem")),
            ["http://yr.i.lencr.org/"]
        );
        assert_eq!(
            issuer_addresses(&fixture("yr-test-site.pem")),
            ["http://yr1.i.lencr.org/"]
        );
        assert!(issuer_addresses(&fixture("isrg-root-x1.pem")).is_empty());
        let cut = &fixture("yr1.pem")[..200];
        assert!(issuer_addresses(cut).is_empty());
    }

    /// Let's Encrypt's YR test site sends its certificate and YR1 only, as the
    /// Plex servers in #228 do, so ISRG Root X1 is reached only through the
    /// copy of Root YR that YR1's issuer address serves.
    #[test]
    fn a_chain_that_leaves_out_its_link_to_a_trusted_root_is_filled_in() {
        let mut roots = RootCertStore::empty();
        roots.add(fixture("isrg-root-x1.pem")).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap();
        let leaf = fixture("yr-test-site.pem");
        let sent = [fixture("yr1.pem")];
        let name = ServerName::try_from("valid.yr.test-certs.letsencrypt.org").unwrap();
        // When they were captured: the site's own certificate lasts a week.
        let now = UnixTime::since_unix_epoch(Duration::from_secs(1_796_040_732));
        let verify =
            |v: &dyn ServerCertVerifier| v.verify_server_cert(&leaf, &sent, &name, &[], now);

        assert!(unknown_issuer(&verify(inner.as_ref())));
        // What http://yr.i.lencr.org/ serves, without the network.
        lock(&FETCHED).insert(
            "http://yr.i.lencr.org/".into(),
            fixture("root-yr-by-x1.pem"),
        );
        assert!(verify(&FillingVerifier { inner }).is_ok());
    }
}
