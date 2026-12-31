//! Shared hyper clients for PVE HTTPS and Docker unix socket (avoids per-poll TLS setup).

use http_body_util::Empty;
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use std::sync::{Arc, OnceLock};

// Trust-all certificate verifier for loopback PVE :8006 only.
#[derive(Debug)]
pub(crate) struct NoVerifier;

impl rustls::client::danger::ServerCertVerifier for NoVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn pve_tls_config() -> rustls::ClientConfig {
    let insecure = std::env::var("AMUD_PVE_INSECURE")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let ca_path = std::env::var("AMUD_PVE_CA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/etc/pve/pve-root-ca.pem".to_string());
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Ok(pem) = std::fs::read(&ca_path) {
        let mut cursor = std::io::Cursor::new(pem);
        for cert in rustls_pemfile::certs(&mut cursor).flatten() {
            let _ = roots.add(cert);
        }
    }
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS protocol versions");
    if insecure || !std::path::Path::new(&ca_path).exists() {
        // Proxmox ships a private CA. Without that file, keep the previous
        // loopback behaviour and say so. Set AMUD_PVE_CA when the CA lives elsewhere.
        if !insecure {
            eprintln!(
                "PVE TLS: {ca_path} is missing, so the Proxmox certificate is not verified. Install the CA or set AMUD_PVE_INSECURE=0 after placing it."
            );
        }
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerifier))
            .with_no_client_auth()
    } else {
        builder.with_root_certificates(roots).with_no_client_auth()
    }
}

type PveHttpsClient = Client<
    hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
    Empty<Bytes>,
>;

static PVE_CLIENT: OnceLock<PveHttpsClient> = OnceLock::new();

pub(crate) fn pve_https_client() -> &'static PveHttpsClient {
    PVE_CLIENT.get_or_init(|| {
        let tls = pve_tls_config();

        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls)
            .https_or_http()
            .enable_http1()
            .build();

        Client::builder(TokioExecutor::new()).build(https)
    })
}

#[cfg(unix)]
use hyperlocal::UnixClientExt;

#[cfg(unix)]
type DockerUnixClient = Client<hyperlocal::UnixConnector, Empty<Bytes>>;

#[cfg(unix)]
static DOCKER_CLIENT: OnceLock<DockerUnixClient> = OnceLock::new();

#[cfg(unix)]
pub(crate) fn docker_unix_client() -> &'static DockerUnixClient {
    DOCKER_CLIENT.get_or_init(Client::unix)
}
