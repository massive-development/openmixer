//! Discord's end-to-end encryption (DAVE) for the bot's own audio: which voice messages change the
//! MLS session, what to answer, and whether a frame goes out encrypted. No I/O, so it can be driven
//! without sockets. MLS itself is Discord's `davey`.

use crate::DiscordError;
use davey::{DaveSession, ProposalsOperationType};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU16;

#[cfg(test)]
#[path = "../tests/support/dave_peer.rs"]
mod dave_peer;

/// The newest DAVE version offered in the voice identify.
pub(crate) const MAX_VERSION: u16 = davey::DAVE_PROTOCOL_VERSION;

const CLIENTS_CONNECT: u64 = 11;
const CLIENT_DISCONNECT: u64 = 13;
const PREPARE_TRANSITION: u64 = 21;
const EXECUTE_TRANSITION: u64 = 22;
const TRANSITION_READY: u64 = 23;
const PREPARE_EPOCH: u64 = 24;
const EXTERNAL_SENDER: u8 = 25;
const KEY_PACKAGE: u8 = 26;
const PROPOSALS: u8 = 27;
const COMMIT_WELCOME: u8 = 28;
const ANNOUNCE_COMMIT: u8 = 29;
const WELCOME: u8 = 30;
const INVALID_COMMIT_WELCOME: u64 = 31;

/// A message to send back on the voice WebSocket.
#[derive(Debug, PartialEq)]
pub(crate) enum Reply {
    Json(Value),
    Binary(Vec<u8>),
}

/// A binary frame from the server: `[sequence: u16 BE][opcode: u8][payload]`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ServerFrame<'a> {
    pub seq: u16,
    pub opcode: u8,
    pub payload: &'a [u8],
}

impl<'a> ServerFrame<'a> {
    pub(crate) fn parse(data: &'a [u8]) -> Option<Self> {
        let (seq, rest) = data.split_first_chunk::<2>()?;
        let (&opcode, payload) = rest.split_first()?;
        Some(Self {
            seq: u16::from_be_bytes(*seq),
            opcode,
            payload,
        })
    }
}

// Client frames carry no sequence number.
fn client_frame(opcode: u8, parts: &[&[u8]]) -> Reply {
    let mut frame = vec![opcode];
    parts.iter().for_each(|part| frame.extend_from_slice(part));
    Reply::Binary(frame)
}

// Opcode 27: one operation byte, then the proposals.
fn proposals(payload: &[u8]) -> Option<(ProposalsOperationType, &[u8])> {
    let (&operation, rest) = payload.split_first()?;
    match operation {
        0 => Some((ProposalsOperationType::APPEND, rest)),
        1 => Some((ProposalsOperationType::REVOKE, rest)),
        _ => None,
    }
}

// Opcodes 29 and 30: the transition id, then the MLS message.
fn transition(payload: &[u8]) -> Option<(u16, &[u8])> {
    let (id, message) = payload.split_first_chunk::<2>()?;
    Some((u16::from_be_bytes(*id), message))
}

pub(crate) struct Dave {
    user_id: u64,
    channel_id: u64,
    /// The version in force; 0 means only the transport encryption is used.
    version: u16,
    session: Option<DaveSession>,
    pending: HashMap<u16, u16>,
    /// Everyone known to be in the call; MLS changes naming anyone else are refused.
    recognized: BTreeSet<u64>,
    // May arrive before the session description, so it is kept for the session.
    external_sender: Option<Vec<u8>>,
}

impl Dave {
    pub(crate) fn new(user_id: u64, channel_id: u64) -> Self {
        Self {
            user_id,
            channel_id,
            version: 0,
            session: None,
            pending: HashMap::new(),
            recognized: BTreeSet::from([user_id]),
            external_sender: None,
        }
    }

    /// Takes the version from the session description.
    pub(crate) fn start(&mut self, version: u16) -> Result<Vec<Reply>, DiscordError> {
        if version > MAX_VERSION {
            return Err(DiscordError::Protocol(format!(
                "unsupported DAVE protocol version {version}"
            )));
        }
        self.version = version;
        if version == 0 {
            return Ok(Vec::new());
        }
        self.new_key_package()
    }

    /// Handles a JSON voice message; unrelated opcodes are ignored.
    pub(crate) fn on_json(&mut self, op: u64, data: &Value) -> Result<Vec<Reply>, DiscordError> {
        let id = |key: &str| data[key].as_u64().and_then(|n| u16::try_from(n).ok());
        match op {
            CLIENTS_CONNECT => self.connected(data),
            CLIENT_DISCONNECT => self.disconnected(data),
            PREPARE_TRANSITION => {
                if let (Some(id), Some(version)) = (id("transition_id"), id("protocol_version")) {
                    let ready = self.prepare(id, version);
                    // Other versions are answered once their commit or welcome is processed.
                    return Ok(if version == 0 { ready } else { Vec::new() });
                }
            }
            EXECUTE_TRANSITION => {
                if let Some(id) = id("transition_id") {
                    self.execute(id);
                }
            }
            // Epoch 1 starts a new MLS group; later epochs come as commits and transitions.
            PREPARE_EPOCH if data["epoch"].as_u64() == Some(1) => {
                if let Some(version) = id("protocol_version") {
                    return self.start(version);
                }
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    /// Handles a binary voice message.
    pub(crate) fn on_binary(
        &mut self,
        opcode: u8,
        payload: &[u8],
    ) -> Result<Vec<Reply>, DiscordError> {
        match opcode {
            EXTERNAL_SENDER => {
                self.external_sender = Some(payload.to_vec());
                self.apply_external_sender();
            }
            PROPOSALS => return Ok(self.on_proposals(payload)),
            ANNOUNCE_COMMIT | WELCOME => {
                if let Some((id, message)) = transition(payload) {
                    return self.on_group_change(opcode, id, message);
                }
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    /// The payload to put into the RTP packet, or `None` to drop the frame: once there is a key, a
    /// frame that cannot be encrypted must not go out in the clear.
    pub(crate) fn frame<'a>(&mut self, opus: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        // `can_encrypt`, not `is_ready`: a new group is ready before its first key is switched on.
        let session = self.session.as_mut().filter(|s| s.can_encrypt());
        match session {
            Some(session) if self.version != 0 => match session.encrypt_opus(opus) {
                Ok(frame) => Some(frame),
                Err(error) => {
                    tracing::warn!(%error, "dropped a frame that could not be encrypted");
                    None
                }
            },
            _ => Some(Cow::Borrowed(opus)),
        }
    }

    // A new session, or the old one emptied, and the key package that asks to be let in.
    fn new_key_package(&mut self) -> Result<Vec<Reply>, DiscordError> {
        let Some(version) = NonZeroU16::new(self.version) else {
            return Ok(Vec::new());
        };
        match &mut self.session {
            // Keeps the current key until the next transition replaces it.
            Some(session) => session
                .reinit(version, self.user_id, self.channel_id, None)
                .map_err(mls)?,
            None => {
                let session =
                    DaveSession::new(version, self.user_id, self.channel_id, None).map_err(mls)?;
                self.session = Some(session);
                self.apply_external_sender();
            }
        }
        let Some(session) = &mut self.session else {
            return Ok(Vec::new());
        };
        let package = session.create_key_package().map_err(mls)?;
        Ok(vec![client_frame(KEY_PACKAGE, &[&package])])
    }

    fn apply_external_sender(&mut self) {
        if let (Some(session), Some(sender)) = (&mut self.session, &self.external_sender) {
            if let Err(error) = session.set_external_sender(sender) {
                tracing::warn!(%error, "could not set the MLS external sender");
            }
        }
    }

    fn on_proposals(&mut self, payload: &[u8]) -> Vec<Reply> {
        let expected: Vec<u64> = self.recognized.iter().copied().collect();
        let (Some(session), Some((operation, proposals))) = (&mut self.session, proposals(payload))
        else {
            return Vec::new();
        };
        match session.process_proposals(operation, proposals, Some(&expected)) {
            Ok(Some(made)) => {
                let welcome = made.welcome.unwrap_or_default();
                vec![client_frame(COMMIT_WELCOME, &[&made.commit, &welcome])]
            }
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "could not process MLS proposals");
                Vec::new()
            }
        }
    }

    // A commit moves an existing member on; a welcome lets a new one in.
    fn on_group_change(
        &mut self,
        opcode: u8,
        id: u16,
        message: &[u8],
    ) -> Result<Vec<Reply>, DiscordError> {
        let expected: Vec<u64> = self.recognized.iter().copied().collect();
        let Some(session) = &mut self.session else {
            return Ok(Vec::new());
        };
        let applied = if opcode == ANNOUNCE_COMMIT {
            session.process_commit(message).map_err(|e| e.to_string())
        } else {
            session
                .process_welcome(message, Some(&expected))
                .map(|()| true)
                .map_err(|e| e.to_string())
        };
        match applied {
            // Not meant for us (we have no established group yet).
            Ok(false) => Ok(Vec::new()),
            Ok(true) => Ok(self.prepare(id, self.version)),
            Err(error) => {
                tracing::warn!(%error, "invalid MLS commit or welcome, asking to be added again");
                let report = json!({ "op": INVALID_COMMIT_WELCOME, "d": { "transition_id": id } });
                let mut replies = vec![Reply::Json(report)];
                replies.extend(self.new_key_package()?);
                Ok(replies)
            }
        }
    }

    // Transition 0 takes effect at once; any other waits for the server's go-ahead.
    fn prepare(&mut self, id: u16, version: u16) -> Vec<Reply> {
        if let Some(session) = &mut self.session {
            if let Err(error) = session.prepare_transition(id, version) {
                tracing::warn!(%error, "could not prepare a DAVE transition");
                return Vec::new();
            }
        }
        if id == 0 {
            self.version = version;
            return Vec::new();
        }
        self.pending.insert(id, version);
        if version == 0 {
            if let Some(session) = &mut self.session {
                session.set_passthrough_mode(true, Some(120));
            }
        }
        let ready = json!({ "op": TRANSITION_READY,
            "d": { "transition_id": id, "protocol_version": version } });
        vec![Reply::Json(ready)]
    }

    fn execute(&mut self, id: u16) {
        let Some(version) = self.pending.remove(&id) else {
            tracing::warn!(id, "execute for an unknown DAVE transition");
            return;
        };
        let upgraded = self.version == 0 && version != 0;
        self.version = version;
        let Some(session) = &mut self.session else {
            return;
        };
        // This is what switches the key frames are encrypted with.
        if let Err(error) = session.execute_transition(id) {
            tracing::warn!(%error, "could not execute a DAVE transition");
        }
        if upgraded {
            session.set_passthrough_mode(true, Some(10));
        }
    }

    fn connected(&mut self, data: &Value) {
        let ids = data["user_ids"].as_array();
        self.recognized
            .extend(ids.into_iter().flatten().filter_map(user_id));
    }

    fn disconnected(&mut self, data: &Value) {
        if let Some(id) = user_id(&data["user_id"]) {
            self.recognized.remove(&id);
        }
    }
}

// Discord sends ids as strings.
fn user_id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

fn mls(error: impl std::fmt::Display) -> DiscordError {
    DiscordError::Protocol(format!("DAVE: {error}"))
}

#[cfg(test)]
mod tests {
    use super::dave_peer::{split_commit_welcome, Gateway};
    use super::*;
    use davey::MediaType;

    const BOT: u64 = 300;
    const PEER: u64 = 400;
    const CHANNEL: u64 = 200;

    fn one(replies: Vec<Reply>) -> Reply {
        assert_eq!(replies.len(), 1, "{replies:?}");
        replies.into_iter().next().unwrap()
    }

    fn binary(reply: Reply) -> Vec<u8> {
        match reply {
            Reply::Binary(data) => data,
            Reply::Json(value) => panic!("expected binary, got {value}"),
        }
    }

    fn ready(id: u16, version: u16) -> Reply {
        Reply::Json(json!({ "op": 23, "d": { "transition_id": id, "protocol_version": version } }))
    }

    fn prepare(dave: &mut Dave, id: u16, version: u16) -> Vec<Reply> {
        let data = json!({ "transition_id": id, "protocol_version": version });
        dave.on_json(PREPARE_TRANSITION, &data).unwrap()
    }

    fn execute(dave: &mut Dave, id: u16) {
        let data = json!({ "transition_id": id });
        assert!(dave.on_json(EXECUTE_TRANSITION, &data).unwrap().is_empty());
    }

    fn sent(dave: &mut Dave, opus: &[u8]) -> Vec<u8> {
        dave.frame(opus).expect("a frame to send").into_owned()
    }

    // The bot joins a call that `peer` already holds, through a welcome.
    fn welcomed() -> (Dave, DaveSession) {
        let gateway = Gateway::new(CHANNEL);
        let mut peer = gateway.member(PEER, CHANNEL);
        let mut dave = Dave::new(BOT, CHANNEL);
        assert!(dave
            .on_binary(EXTERNAL_SENDER, &gateway.external_sender())
            .unwrap()
            .is_empty());
        dave.on_json(CLIENTS_CONNECT, &json!({ "user_ids": ["400"] }))
            .unwrap();
        let package = binary(one(dave.start(1).unwrap()));
        assert_eq!(package[0], KEY_PACKAGE);
        let proposal = gateway.propose_add(&package[1..]);
        let made = peer
            .process_proposals(
                ProposalsOperationType::APPEND,
                &proposal,
                Some(&[BOT, PEER]),
            )
            .unwrap()
            .unwrap();
        assert!(peer.process_commit(&made.commit).unwrap());
        peer.prepare_transition(1, 1).unwrap();
        let mut payload = 1u16.to_be_bytes().to_vec();
        payload.extend(made.welcome.unwrap());
        assert_eq!(one(dave.on_binary(WELCOME, &payload).unwrap()), ready(1, 1));
        (dave, peer)
    }

    #[test]
    fn server_and_client_binary_frames() {
        let frame = ServerFrame::parse(&[1, 2, 25, 9, 8]).unwrap();
        assert_eq!((frame.seq, frame.opcode), (0x0102, 25));
        assert_eq!(frame.payload, [9, 8]);
        assert_eq!(ServerFrame::parse(&[0, 1]), None);
        assert_eq!(ServerFrame::parse(&[]), None);
        assert_eq!(
            client_frame(COMMIT_WELCOME, &[b"ab", b"c"]),
            Reply::Binary(b"\x1cabc".to_vec())
        );
        assert_eq!(
            proposals(&[1, 7]).map(|(op, rest)| (op == ProposalsOperationType::REVOKE, rest)),
            Some((true, &[7u8][..]))
        );
        assert!(proposals(&[2, 7]).is_none() && proposals(&[]).is_none());
        assert_eq!(transition(&[0, 5, 9]), Some((5, &[9u8][..])));
        assert_eq!(transition(&[0]), None);
    }

    #[test]
    fn without_dave_frames_stay_plain() {
        let mut dave = Dave::new(BOT, CHANNEL);
        assert!(dave.start(0).unwrap().is_empty());
        assert_eq!(sent(&mut dave, b"opus"), b"opus");
        assert!(dave.on_binary(PROPOSALS, &[0]).unwrap().is_empty());
        assert!(dave.on_binary(WELCOME, &[0, 1, 2]).unwrap().is_empty());
        assert!(dave.start(2).is_err());
    }

    #[test]
    fn a_new_epoch_asks_for_a_fresh_key_package() {
        let mut dave = Dave::new(BOT, CHANNEL);
        let later = json!({ "epoch": 2, "protocol_version": 1 });
        assert!(dave.on_json(PREPARE_EPOCH, &later).unwrap().is_empty());
        let first = json!({ "epoch": 1, "protocol_version": 1 });
        let one_package = binary(one(dave.on_json(PREPARE_EPOCH, &first).unwrap()));
        let other_package = binary(one(dave.on_json(PREPARE_EPOCH, &first).unwrap()));
        assert_eq!(one_package[0], KEY_PACKAGE);
        assert_ne!(one_package, other_package);
        assert_eq!(sent(&mut dave, b"opus"), b"opus", "not ready yet");
    }

    #[test]
    fn a_bad_welcome_is_reported_and_answered_with_a_new_key_package() {
        let mut dave = Dave::new(BOT, CHANNEL);
        dave.start(1).unwrap();
        let replies = dave.on_binary(WELCOME, &[0, 7, 1, 2, 3]).unwrap();
        let report = json!({ "op": 31, "d": { "transition_id": 7 } });
        assert_eq!(replies[0], Reply::Json(report));
        assert!(matches!(&replies[1], Reply::Binary(data) if data[0] == KEY_PACKAGE));
    }

    #[test]
    fn only_a_downgrade_is_answered_at_prepare_time() {
        let mut dave = Dave::new(BOT, CHANNEL);
        dave.start(1).unwrap();
        assert!(prepare(&mut dave, 3, 1).is_empty());
        assert_eq!(prepare(&mut dave, 4, 0), [ready(4, 0)]);
        assert_eq!(dave.version, 1, "not before the execute");
        execute(&mut dave, 4);
        assert_eq!(dave.version, 0);
        assert!(prepare(&mut dave, 0, 0).is_empty());
        execute(&mut dave, 99);
    }

    #[test]
    fn frames_are_encrypted_only_once_the_transition_is_executed() {
        let (mut dave, mut peer) = welcomed();
        assert_eq!(sent(&mut dave, b"before"), b"before");
        execute(&mut dave, 1);
        peer.execute_transition(1).unwrap();

        let frame = sent(&mut dave, b"after the switch");
        assert_ne!(frame, b"after the switch");
        assert_eq!(frame[frame.len() - 2..], [0xFA, 0xFA]);
        let plain = peer.decrypt(BOT, MediaType::AUDIO, &frame).unwrap();
        assert_eq!(plain, b"after the switch");
        // Silence is never encrypted (part of the protocol).
        assert_eq!(sent(&mut dave, &[0xF8, 0xFF, 0xFE]), [0xF8, 0xFF, 0xFE]);
    }

    #[test]
    fn a_downgrade_returns_to_plain_frames() {
        let (mut dave, _) = welcomed();
        execute(&mut dave, 1);
        assert_eq!(prepare(&mut dave, 2, 0), [ready(2, 0)]);
        assert_ne!(sent(&mut dave, b"still"), b"still");
        execute(&mut dave, 2);
        assert_eq!(sent(&mut dave, b"plain"), b"plain");
    }

    #[test]
    fn a_newcomer_is_committed_only_when_the_call_announced_them() {
        let gateway = Gateway::new(CHANNEL);
        let mut peer = gateway.member(PEER, CHANNEL);
        let mut dave = Dave::new(BOT, CHANNEL);
        dave.on_binary(EXTERNAL_SENDER, &gateway.external_sender())
            .unwrap();
        dave.start(1).unwrap();
        let mut payload = vec![0];
        payload.extend(gateway.propose_add(&peer.create_key_package().unwrap()));
        assert!(dave.on_binary(PROPOSALS, &payload).unwrap().is_empty());

        dave.on_json(CLIENTS_CONNECT, &json!({ "user_ids": ["400", "x"] }))
            .unwrap();
        let body = binary(one(dave.on_binary(PROPOSALS, &payload).unwrap()));
        assert_eq!(body[0], COMMIT_WELCOME);
        let (commit, welcome) = split_commit_welcome(&body[1..]);
        peer.process_welcome(welcome, Some(&[BOT, PEER])).unwrap();
        let mut announce = vec![0, 0];
        announce.extend_from_slice(commit);
        // Transition 0 takes effect at once, without an answer.
        assert!(dave
            .on_binary(ANNOUNCE_COMMIT, &announce)
            .unwrap()
            .is_empty());
        peer.prepare_transition(0, 1).unwrap();
        let frame = sent(&mut dave, b"hello");
        assert_eq!(
            peer.decrypt(BOT, MediaType::AUDIO, &frame).unwrap(),
            b"hello"
        );

        dave.on_json(CLIENT_DISCONNECT, &json!({ "user_id": "400" }))
            .unwrap();
        assert_eq!(dave.recognized, BTreeSet::from([BOT]));
    }
}
