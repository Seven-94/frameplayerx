//! Regression tests for TLS verification against the OS certificate store.

use base64::Engine;
use fp_sources::http::{HttpClient, HttpOptions};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Custom root CA (`FramePlayerX Test Root YR`, valid 2020..2120), absent from
/// `webpki-roots` and any real system store unless loaded via `SSL_CERT_FILE`.
#[cfg(all(unix, not(target_os = "android"), not(target_vendor = "apple")))]
const ROOT_CERT_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBxDCCAWmgAwIBAgICEAAwCgYIKoZIzj0EAwIwRjEgMB4GA1UECgwXRnJhbWVQ
bGF5ZXJYIFRlc3QgVHJ1c3QxIjAgBgNVBAMMGUZyYW1lUGxheWVyWCBUZXN0IFJv
b3QgWVIwIBcNMjAwMTAxMDAwMDAwWhgPMjEyMDAxMDEwMDAwMDBaMEYxIDAeBgNV
BAoMF0ZyYW1lUGxheWVyWCBUZXN0IFRydXN0MSIwIAYDVQQDDBlGcmFtZVBsYXll
clggVGVzdCBSb290IFlSMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEOYLi+bbB
UW4S1yBD5D/l/oRxrJocd7OMcv+ecY/m7IpiN253HxemcSGgUWIAyH0TCW57plYr
OZzwtzHykX1qkqNFMEMwEgYDVR0TAQH/BAgwBgEB/wIBATAOBgNVHQ8BAf8EBAMC
AQYwHQYDVR0OBBYEFK+dgC/P9A9GUT9O4tFQ0+h8mi+9MAoGCCqGSM49BAMCA0kA
MEYCIQD0F4bevES96wy4ch4VZf9aUqorqc3voyTtTaFqTqfM7QIhANuCFmqisQ8U
XV7l9uf6tUTreZDLdIlxYVJtKZtqugWj
-----END CERTIFICATE-----
";

/// Intermediate CA (`FramePlayerX Test Intermediate YR1`) signed by `ROOT_CERT_PEM`.
const INTER_CERT_DER_B64: &str = "MIIB7TCCAZOgAwIBAgICEAEwCgYIKoZIzj0EAwIwRjEgMB4GA1UECgwXRnJhbWVQbGF5ZXJYIFRlc3QgVHJ1c3QxIjAgBgNVBAMMGUZyYW1lUGxheWVyWCBUZXN0IFJvb3QgWVIwIBcNMjAwMTAxMDAwMDAwWhgPMjEyMDAxMDEwMDAwMDBaME8xIDAeBgNVBAoMF0ZyYW1lUGxheWVyWCBUZXN0IFRydXN0MSswKQYDVQQDDCJGcmFtZVBsYXllclggVGVzdCBJbnRlcm1lZGlhdGUgWVIxMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEJykYUhwvofB72QkFp2pH5LqmUjWS8/EPlimhR04cmm/zo8yxR5fNqV+EBRFKBjq+VsN4vNfwxvBZOyVqWn0/z6NmMGQwEgYDVR0TAQH/BAgwBgEB/wIBADAOBgNVHQ8BAf8EBAMCAQYwHQYDVR0OBBYEFNRVImklVqnHnWkQ/LfEt/NhHGX1MB8GA1UdIwQYMBaAFK+dgC/P9A9GUT9O4tFQ0+h8mi+9MAoGCCqGSM49BAMCA0gAMEUCIQDr7fkYWe2rq5NZvwpNWvew7TAOMGcmUriB6wGnT5XQlQIgPa+jbHFW5yv+hcPzmSEkyPOluiYQ5B81TrST3JMvLIk=";

/// Server leaf signed by `INTER_CERT_DER_B64` for `DNS:localhost` and
/// `DNS:os-root-test.invalid`.
const LEAF_CERT_DER_B64: &str = "MIICAzCCAamgAwIBAgICEAIwCgYIKoZIzj0EAwIwTzEgMB4GA1UECgwXRnJhbWVQbGF5ZXJYIFRlc3QgVHJ1c3QxKzApBgNVBAMMIkZyYW1lUGxheWVyWCBUZXN0IEludGVybWVkaWF0ZSBZUjEwIBcNMjAwMTAxMDAwMDAwWhgPMjEyMDAxMDEwMDAwMDBaMB8xHTAbBgNVBAMMFG9zLXJvb3QtdGVzdC5pbnZhbGlkMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEn27ix6Y45ZJB1e0t96h644vVphDNcrTc/8bdYuj1JA79z6dubNOyDrAm6eF4tv0zAKKqvd/06v4lRBYLFjMCuqOBojCBnzAMBgNVHRMBAf8EAjAAMA4GA1UdDwEB/wQEAwIHgDATBgNVHSUEDDAKBggrBgEFBQcDATAqBgNVHREEIzAhgglsb2NhbGhvc3SCFG9zLXJvb3QtdGVzdC5pbnZhbGlkMB0GA1UdDgQWBBQCTWpy/EO9HT7u/7R7kEw0fS+K1zAfBgNVHSMEGDAWgBTUVSJpJVapx51pEPy3xLfzYRxl9TAKBggqhkjOPQQDAgNIADBFAiEA88Yf6VtfqGUUbTir3ClIijiZE9y5Ar9ChBSQ3v5pQgwCIAEDs17iXlOf/hXVt4ccrELP6WNFB2XfGM7z5W+T/5m1";
const LEAF_KEY_DER_B64: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgS/f9BPNuhwbhQwlRmsP97jNnnrzDdeJsEohazqNL0ryhRANCAASfbuLHpjjlkkHV7S33qHrji9WmEM1ytNz/xt1i6PUkDv3Pp25s07IOsCbp4Xi2/TMAoqq93/Tq/iVEFgsWMwK6";

/// Separate self-signed certificate for `DNS:localhost` not signed by `ROOT_CERT_PEM`.
const UNTRUSTED_CERT_DER_B64: &str = "MIIBhTCCASqgAwIBAgICEAMwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTIwMDEwMTAwMDAwMFoYDzIxMjAwMTAxMDAwMDAwWjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARcpTsBj5oOVmQASKiOceOA+wCw6x4P9rWTrLi1XjZHO4UiOQai+lN120dNjFIoFBvnjWkQxLXfJHCP/LvTsViZo2owaDAMBgNVHRMBAf8EAjAAMA4GA1UdDwEB/wQEAwIHgDATBgNVHSUEDDAKBggrBgEFBQcDATAUBgNVHREEDTALgglsb2NhbGhvc3QwHQYDVR0OBBYEFMUPhhM/K+i/HiZ7aIuipxxMtjFEMAoGCCqGSM49BAMCA0kAMEYCIQDuswI17GkPrjszv6A1IjXX7nIaPvdqiUYimfbFjnb1jwIhAL368YjSbwwruKSMPaN504vYRfGGO40gw3crJOnpUA5X";
const UNTRUSTED_KEY_DER_B64: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg3Fod0BeZq20CQCcJ2rWS/4vva/XG+lBgxcuMYQ2hu1qhRANCAARcpTsBj5oOVmQASKiOceOA+wCw6x4P9rWTrLi1XjZHO4UiOQai+lN120dNjFIoFBvnjWkQxLXfJHCP/LvTsViZ";

fn decode_cert(b64: &str) -> CertificateDer<'static> {
    CertificateDer::from(
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap(),
    )
}

fn decode_key(b64: &str) -> PrivatePkcs8KeyDer<'static> {
    PrivatePkcs8KeyDer::from(
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap(),
    )
}

fn test_options(insecure_tls: bool) -> HttpOptions {
    HttpOptions {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(2),
        max_retries: 0,
        retry_delay: Duration::from_millis(10),
        insecure_tls,
        ..HttpOptions::default()
    }
}

struct TlsTestServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    server_names: Arc<Mutex<Vec<Option<String>>>>,
    handle: Option<JoinHandle<()>>,
}

impl TlsTestServer {
    fn start(chain: Vec<CertificateDer<'static>>, key: PrivatePkcs8KeyDer<'static>) -> Self {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(chain, key.into())
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let server_names = Arc::new(Mutex::new(Vec::new()));
        let names_out = server_names.clone();
        let handle = std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut socket) = incoming else {
                    break;
                };
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
                let mut tls = rustls::ServerConnection::new(config.clone()).unwrap();
                if tls.complete_io(&mut socket).is_err() {
                    names_out
                        .lock()
                        .unwrap()
                        .push(tls.server_name().map(str::to_string));
                    continue;
                }
                names_out
                    .lock()
                    .unwrap()
                    .push(tls.server_name().map(str::to_string));
                let mut stream = rustls::StreamOwned::new(tls, socket);
                let mut buf = [0u8; 2048];
                let mut req = Vec::new();
                while !req.windows(4).any(|w| w == b"\r\n\r\n") && req.len() < 8192 {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        });
        Self {
            addr,
            stop,
            server_names,
            handle: Some(handle),
        }
    }

    fn take_server_names(&self) -> Vec<Option<String>> {
        std::mem::take(&mut *self.server_names.lock().unwrap())
    }
}

impl Drop for TlsTestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn os_certificate_store_trusts_custom_root_chain_and_rejects_unknown_issuers() {
    let chain_server = TlsTestServer::start(
        vec![
            decode_cert(LEAF_CERT_DER_B64),
            decode_cert(INTER_CERT_DER_B64),
        ],
        decode_key(LEAF_KEY_DER_B64),
    );

    if std::env::var_os("FP_TEST_SSL_CERT_FILE_CHILD").is_some() {
        let untrusted_server = TlsTestServer::start(
            vec![decode_cert(UNTRUSTED_CERT_DER_B64)],
            decode_key(UNTRUSTED_KEY_DER_B64),
        );

        // 1. Direct HTTPS connection succeeds when the custom root is in the OS
        //    store (`SSL_CERT_FILE`), even though `webpki-roots` lacks it.
        let strict = HttpClient::new(test_options(false), None);
        let body = strict
            .get_bytes(
                &format!("https://localhost:{}/identity", chain_server.addr.port()),
                64,
            )
            .expect("OS root store should validate leaf <- intermediate <- custom root");
        assert_eq!(body, b"ok");

        // 2. Scoped address fallback (`*.plex.direct` style) keeps SNI and
        //    validates against the same OS root store.
        let origin = format!("https://os-root-test.invalid:{}", chain_server.addr.port());
        let fallback_client = HttpClient::new(test_options(false), None)
            .scoped_to(&origin)
            .with_address_fallback(chain_server.addr);
        let body = fallback_client
            .get_bytes(&format!("{origin}/identity"), 64)
            .expect("address fallback should validate with OS root store");
        assert_eq!(body, b"ok");
        assert_eq!(
            chain_server.take_server_names(),
            vec![
                Some("localhost".to_string()),
                Some("os-root-test.invalid".to_string()),
            ]
        );

        // 3. A server signed by an issuer absent from `SSL_CERT_FILE` is still
        //    rejected unless `insecure_tls` is enabled.
        let untrusted_url = format!(
            "https://localhost:{}/identity",
            untrusted_server.addr.port()
        );
        let err = strict.get_bytes(&untrusted_url, 64).unwrap_err();
        assert!(
            err.to_string().contains("certificate"),
            "expected certificate rejection for untrusted issuer, got: {err}"
        );

        let insecure = HttpClient::new(test_options(true), None);
        let body = insecure
            .get_bytes(&untrusted_url, 64)
            .expect("insecure_tls should bypass verification");
        assert_eq!(body, b"ok");
        return;
    }

    // Without the custom root in the OS store, strict verification rejects the
    // chain while `insecure_tls` accepts it.
    let url = format!("https://localhost:{}/identity", chain_server.addr.port());
    let err = HttpClient::new(test_options(false), None)
        .get_bytes(&url, 64)
        .unwrap_err();
    assert!(
        err.to_string().contains("certificate"),
        "expected certificate error when custom root is absent from OS store, got: {err}"
    );
    let body = HttpClient::new(test_options(true), None)
        .get_bytes(&url, 64)
        .expect("insecure_tls should accept self-signed/custom chains");
    assert_eq!(body, b"ok");

    #[cfg(all(unix, not(target_os = "android"), not(target_vendor = "apple")))]
    {
        let dir = tempfile::tempdir().unwrap();
        let ca_path = dir.path().join("ca-certificates.crt");
        std::fs::write(&ca_path, ROOT_CERT_PEM).unwrap();

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("os_certificate_store_trusts_custom_root_chain_and_rejects_unknown_issuers")
            .arg("--nocapture")
            .env("SSL_CERT_FILE", &ca_path)
            .env_remove("SSL_CERT_DIR")
            .env("FP_TEST_SSL_CERT_FILE_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child test with SSL_CERT_FILE failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}
