//! The other side of DAVE for tests: the gateway as MLS external sender, and a second member of the
//! call. Modelled on davey's own `tests/unit/session.rs`.

#![allow(dead_code)]

use davey::DaveSession;
use openmls::prelude::{tls_codec::Serialize, *};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use std::num::NonZeroU16;

pub struct Gateway {
    provider: OpenMlsRustCrypto,
    group_id: GroupId,
    signer: SignatureKeyPair,
    external_sender: ExternalSender,
}

impl Gateway {
    pub fn new(channel_id: u64) -> Self {
        let ciphersuite = Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256;
        let signer = SignatureKeyPair::new(ciphersuite.signature_algorithm()).unwrap();
        let credential = BasicCredential::new(vec![0, 1, 1, 0]);
        let external_sender = ExternalSender::new(signer.public().into(), credential.into());
        Self {
            provider: OpenMlsRustCrypto::default(),
            group_id: GroupId::from_slice(&channel_id.to_be_bytes()),
            signer,
            external_sender,
        }
    }

    /// The payload of opcode 25.
    pub fn external_sender(&self) -> Vec<u8> {
        self.external_sender.tls_serialize_detached().unwrap()
    }

    /// The payload of an append opcode 27, without its operation byte.
    pub fn propose_add(&self, key_package: &[u8]) -> Vec<u8> {
        let key_package = KeyPackageIn::tls_deserialize_exact_bytes(key_package)
            .unwrap()
            .validate(self.provider.crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let message = ExternalProposal::new_add::<OpenMlsRustCrypto>(
            key_package,
            self.group_id.clone(),
            GroupEpoch::from(0),
            &self.signer,
            SenderExtensionIndex::new(0),
        )
        .unwrap();
        VLBytes::new(message.tls_serialize_detached().unwrap())
            .tls_serialize_detached()
            .unwrap()
    }

    /// Another member's session, ready to take proposals or a welcome.
    pub fn member(&self, user_id: u64, channel_id: u64) -> DaveSession {
        let version = NonZeroU16::new(1).unwrap();
        let mut session = DaveSession::new(version, user_id, channel_id, None).unwrap();
        session
            .set_external_sender(&self.external_sender())
            .unwrap();
        session
    }
}

/// Splits the body of opcode 28 into the commit and the welcome that follows it.
pub fn split_commit_welcome(body: &[u8]) -> (&[u8], &[u8]) {
    let (_, welcome) = MlsMessageIn::tls_deserialize_bytes(body).unwrap();
    body.split_at(body.len() - welcome.len())
}

/// A binary frame as the voice gateway sends it.
pub fn server_frame(seq: u16, opcode: u8, parts: &[&[u8]]) -> Vec<u8> {
    let mut frame = seq.to_be_bytes().to_vec();
    frame.push(opcode);
    parts.iter().for_each(|part| frame.extend_from_slice(part));
    frame
}
