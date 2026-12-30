//! `https://` to a self-hosted server: a loopback TLS source server with a certificate made here.

mod support;

use om_broadcast::{BroadcastConfig, BroadcastState, Broadcaster};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use support::wait_state;

/// What the server presents, and the PEM a user would be given.
struct Identity {
    chain: Vec<CertificateDer<'static>>,
    key: KeyPair,
    pem: String,
}

fn params(name: &str, ca: bool) -> CertificateParams {
    let mut params = CertificateParams::new(vec![name.to_owned()]).unwrap();
    if ca {
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    }
    params
}

/// Like `openssl req -x509`: signed by itself and marked as an authority.
fn self_signed(name: &str) -> Identity {
    let key = KeyPair::generate().unwrap();
    let certificate = params(name, true).self_signed(&key).unwrap();
    Identity {
        chain: vec![certificate.der().clone()],
        pem: certificate.pem(),
        key,
    }
}

/// A server certificate issued by the user's own authority.
fn issued(name: &str) -> Identity {
    let authority =
        CertifiedIssuer::self_signed(params("my authority", true), KeyPair::generate().unwrap())
            .unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = params(name, false).signed_by(&key, &authority).unwrap();
    Identity {
        chain: vec![leaf.der().clone()],
        pem: authority.pem(),
        key,
    }
}

/// Takes one source, answers 200 and reads until it leaves.
fn server(identity: &Identity) -> String {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.serialize_der()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(identity.chain.clone(), key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let connection = ServerConnection::new(Arc::new(config)).unwrap();
        let mut tls = StreamOwned::new(connection, socket);
        let mut head = Vec::new();
        let mut byte = [0u8];
        while !head.ends_with(b"\r\n\r\n") && matches!(tls.read(&mut byte), Ok(1)) {
            head.push(byte[0]);
        }
        let _ = tls.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
        let _ = tls.flush();
        let mut chunk = [0u8; 4096];
        while matches!(tls.read(&mut chunk), Ok(n) if n > 0) {}
    });
    url
}

fn written(pem: &str, name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("om-broadcast-{}-{name}.pem", std::process::id()));
    std::fs::write(&path, pem).unwrap();
    path
}

/// The state a broadcast to `url` settles in, with the error if it failed.
fn outcome(url: String, certificate: Option<PathBuf>, wanted: BroadcastState) -> Option<String> {
    let mut config = BroadcastConfig::new(url, "/live");
    config.certificate_file = certificate;
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    control.start(&config).unwrap();
    wait_state(&control, wanted);
    let error = control.error_message();
    control.stop();
    error
}

#[test]
fn a_self_signed_certificate_chosen_by_the_user_is_trusted() {
    // The name does not match the address: the exact certificate is what is trusted.
    let identity = self_signed("radio.example");
    let file = written(&identity.pem, "own");
    outcome(
        server(&identity),
        Some(file.clone()),
        BroadcastState::Streaming,
    );
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_certificate_from_the_users_own_authority_is_trusted() {
    let identity = issued("127.0.0.1");
    let file = written(&identity.pem, "authority");
    outcome(
        server(&identity),
        Some(file.clone()),
        BroadcastState::Streaming,
    );
    std::fs::remove_file(file).unwrap();
}

#[test]
fn an_unknown_certificate_is_still_refused() {
    let identity = self_signed("127.0.0.1");
    let error = outcome(server(&identity), None, BroadcastState::Error).unwrap();
    assert!(error.to_lowercase().contains("certificate"), "{error}");

    let other = written(&self_signed("127.0.0.1").pem, "other");
    let error = outcome(
        server(&identity),
        Some(other.clone()),
        BroadcastState::Error,
    )
    .unwrap();
    assert!(error.to_lowercase().contains("certificate"), "{error}");
    std::fs::remove_file(other).unwrap();
}

#[test]
fn a_certificate_file_that_cannot_be_used_is_said() {
    let identity = self_signed("127.0.0.1");
    let missing = std::env::temp_dir().join("om-broadcast-no-such-file.pem");
    let error = outcome(server(&identity), Some(missing), BroadcastState::Error).unwrap();
    assert!(error.contains("trusted certificate file"), "{error}");

    let junk = written("not a certificate", "junk");
    let error = outcome(server(&identity), Some(junk.clone()), BroadcastState::Error).unwrap();
    assert!(error.contains("holds no certificate"), "{error}");
    std::fs::remove_file(junk).unwrap();
}
