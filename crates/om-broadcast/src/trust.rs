//! Which server certificates an `https://` source accepts: the public roots, plus the user's own
//! certificate file for a self-hosted server.

use crate::BroadcastError;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// Far above any certificate bundle.
const MAX_FILE: u64 = 1024 * 1024;

pub(crate) fn client_config(file: Option<&Path>) -> Result<ClientConfig, BroadcastError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(tls_error)?;
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let Some(file) = file else {
        return Ok(builder.with_root_certificates(roots).with_no_client_auth());
    };
    let own = read_certificates(file)?;
    roots.add_parsable_certificates(own.iter().cloned());
    let verifier = OwnCertificate::new(own, roots, provider)?;
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, BroadcastError> {
    let unreadable = |reason: &str| {
        BroadcastError::Tls(format!("cannot use the trusted certificate file: {reason}"))
    };
    let metadata = std::fs::metadata(path).map_err(|e| unreadable(&e.to_string()))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return Err(unreadable("it is not a certificate file"));
    }
    let mut pem = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE).read_to_end(&mut pem))
        .map_err(|e| unreadable(&e.to_string()))?;
    let certificates: Vec<_> = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<_, _>>()
        .map_err(|_| unreadable("it is not valid PEM"))?;
    if certificates.is_empty() {
        return Err(unreadable("it holds no certificate"));
    }
    Ok(certificates)
}

/// Accepts exactly the certificate the user chose, whatever its name, dates or CA flag (the usual
/// self-signed `openssl req -x509` output is marked as a CA, which chain building refuses), and
/// otherwise verifies the chain as usual. The server must still prove it holds the key.
#[derive(Debug)]
struct OwnCertificate {
    pinned: Vec<CertificateDer<'static>>,
    chain: Arc<WebPkiServerVerifier>,
}

impl OwnCertificate {
    fn new(
        pinned: Vec<CertificateDer<'static>>,
        roots: RootCertStore,
        provider: Arc<CryptoProvider>,
    ) -> Result<Self, BroadcastError> {
        let chain = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .map_err(|e| BroadcastError::Tls(e.to_string()))?;
        Ok(Self { pinned, chain })
    }
}

impl ServerCertVerifier for OwnCertificate {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.pinned.iter().any(|own| own == end_entity) {
            return Ok(ServerCertVerified::assertion());
        }
        self.chain
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.chain.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.chain.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.chain.supported_verify_schemes()
    }
}

fn tls_error(error: rustls::Error) -> BroadcastError {
    BroadcastError::Tls(error.to_string())
}
