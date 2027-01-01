//! The whole bot against local mocks of Discord: no network, no credentials.

mod support;

use davey::MediaType;
use om_discord::rtp::{decrypt_rtp_frame, RtpFrame};
use om_discord::{BotPhase, BotStatus, DiscordError};
use serde_json::json;
use support::*;

fn rtp(discord: &mut Discord) -> RtpFrame {
    let packet = discord.expect("an RTP packet", |seen| match seen {
        Seen::Rtp(packet) => Some(packet.clone()),
        _ => None,
    });
    assert_eq!(packet[..2], [0x80, 0x78]);
    decrypt_rtp_frame(&KEY, &packet).expect("the packet decrypts with the session key")
}

fn join(discord: &mut Discord) -> Option<String> {
    discord.expect("a voice state update", |seen| match seen {
        Seen::Join(channel) => Some(channel.clone()),
        _ => None,
    })
}

fn phases(statuses: &[BotStatus]) -> Vec<BotPhase> {
    statuses.iter().map(|s| s.phase).collect()
}

#[test]
fn joins_the_channel_and_streams_encrypted_opus() {
    let mut discord = Discord::start(discord_api, Voice::Normal);
    let mut endpoints = discord.endpoints.clone();
    endpoints.voice_ws_override = Some(discord.voice_url.clone());
    let bot = Bot::start(endpoints);
    let sent: Vec<Vec<u8>> = vec![b"one".to_vec(), b"two two".to_vec(), vec![9; 300]];
    for packet in &sent {
        bot.packets.send(packet.clone()).unwrap();
    }

    let identify = discord.expect("identify", |s| match s {
        Seen::Identify(d) => Some(d.clone()),
        _ => None,
    });
    assert_eq!(identify["token"], TOKEN);
    assert_eq!(identify["intents"], 1);
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    let voice = discord.expect("voice identify", |s| match s {
        Seen::VoiceIdentify(d) => Some(d.clone()),
        _ => None,
    });
    assert_eq!(voice["server_id"], GUILD);
    assert_eq!(voice["channel_id"], CHANNEL);
    assert_eq!(voice["user_id"], BOT_USER);
    assert_eq!(voice["session_id"], "voice-session");
    assert_eq!(voice["token"], "voice-token");
    assert_eq!(voice["max_dave_protocol_version"], 1);
    let protocol = discord.expect("select protocol", |s| match s {
        Seen::SelectProtocol(d) => Some(d.clone()),
        _ => None,
    });
    assert_eq!(protocol["protocol"], "udp");
    assert_eq!(protocol["data"]["address"], "127.0.0.1");
    assert!(protocol["data"]["port"].as_u64().unwrap() > 0);
    assert_eq!(protocol["data"]["mode"], "aead_xchacha20_poly1305_rtpsize");
    let speaking = discord.expect("speaking", |s| match s {
        Seen::Speaking(d) => Some(d.clone()),
        _ => None,
    });
    assert_eq!(speaking["speaking"], 1);
    assert_eq!(speaking["ssrc"], SSRC);

    let frames: Vec<RtpFrame> = sent.iter().map(|_| rtp(&mut discord)).collect();
    for (index, (frame, payload)) in frames.iter().zip(&sent).enumerate() {
        let step = index as u32;
        assert_eq!(&frame.payload, payload);
        assert_eq!(frame.ssrc, SSRC);
        assert_eq!(frame.seq, frames[0].seq.wrapping_add(step as u16));
        assert_eq!(frame.counter, frames[0].counter.wrapping_add(step));
        assert_eq!(
            frame.timestamp,
            frames[0].timestamp.wrapping_add(960 * step)
        );
    }
    discord.expect("a gateway heartbeat", |s| {
        matches!(s, Seen::Heartbeat).then_some(())
    });
    let beat = discord.expect("a voice heartbeat", |s| match s {
        Seen::VoiceHeartbeat(d) => Some(d.clone()),
        _ => None,
    });
    assert!(beat["t"].as_u64().is_some() && beat["seq_ack"].as_i64().is_some());
    let lookup = discord.expect("the channel lookup", |s| match s {
        Seen::Http(request) => Some(request.clone()),
        _ => None,
    });
    assert_eq!(lookup.authorization, format!("Bot {TOKEN}"));

    let (result, statuses) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
    use BotPhase::*;
    assert_eq!(
        phases(&statuses),
        [Connecting, JoiningVoice, Streaming, Stopped]
    );
    assert_eq!(join(&mut discord), None, "leaves the channel on stop");
}

#[test]
fn ends_once_the_source_is_gone_and_played_out() {
    let mut discord = Discord::start(discord_api, Voice::Normal);
    let bot = Bot::start(discord.endpoints.clone());
    bot.packets.send(b"last".to_vec()).unwrap();
    let (result, statuses) = bot.end_source();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(phases(&statuses).last(), Some(&BotPhase::Stopped));
    assert_eq!(rtp(&mut discord).payload, b"last");
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    assert_eq!(join(&mut discord), None, "leaves the channel when done");
}

fn flip(flag: &std::sync::atomic::AtomicBool) {
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn resume(discord: &mut Discord) -> serde_json::Value {
    discord.expect("resume", |s| match s {
        Seen::Resume(d) => Some(d.clone()),
        _ => None,
    })
}

#[test]
fn keeps_streaming_while_the_gateway_resumes() {
    let (mut discord, bot) = streaming(Voice::Normal);
    flip(&discord.gateway.hold_resume);
    flip(&discord.gateway.drop);
    let asked = resume(&mut discord);
    assert_eq!(asked["session_id"], "session-1");
    assert!(asked["seq"].as_u64().unwrap() >= 3);
    // The gateway is still away; the music is not.
    bot.packets.send(b"during".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"during");
    discord
        .gateway
        .hold_resume
        .store(false, std::sync::atomic::Ordering::Relaxed);
    bot.packets.send(b"after".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"after");

    let (result, statuses) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
    use BotPhase::*;
    assert_eq!(
        phases(&statuses),
        [Connecting, JoiningVoice, Streaming, Stopped]
    );
}

#[test]
fn a_move_made_while_the_gateway_was_away_is_followed() {
    let (mut discord, bot) = streaming(Voice::Normal);
    flip(&discord.gateway.hold_resume);
    flip(&discord.gateway.drop);
    resume(&mut discord);
    *discord.move_bot.lock().unwrap() = Some(Some("250".into()));
    std::thread::sleep(std::time::Duration::from_millis(100));
    discord
        .gateway
        .hold_resume
        .store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(voice_identify(&mut discord)["channel_id"], "250");
    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_refused_gateway_resume_logs_in_and_joins_again() {
    let (mut discord, bot) = streaming(Voice::Normal);
    discord.expect("identify", |s| matches!(s, Seen::Identify(_)).then_some(()));
    flip(&discord.gateway.refuse_resume);
    flip(&discord.gateway.drop);
    resume(&mut discord);
    discord.expect("a fresh login", |s| {
        matches!(s, Seen::Identify(_)).then_some(())
    });
    assert_eq!(join(&mut discord), None, "leaves before joining again");
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    voice_identify(&mut discord);
    speaking(&mut discord);
    bot.packets.send(b"after".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"after");
    let (result, statuses) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
    assert!(phases(&statuses).contains(&BotPhase::Reconnecting));
}

#[test]
fn a_session_that_cannot_be_resumed_is_not_resumed() {
    let (mut discord, bot) = streaming(Voice::Normal);
    discord.expect("identify", |s| matches!(s, Seen::Identify(_)).then_some(()));
    flip(&discord.gateway.end_session);
    // The next thing sent is a login, never a resume.
    let first = discord.expect("a login or a resume", |s| match s {
        Seen::Identify(_) => Some("identify"),
        Seen::Resume(_) => Some("resume"),
        _ => None,
    });
    assert_eq!(first, "identify");
    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

fn voice_identify(discord: &mut Discord) -> serde_json::Value {
    discord.expect("voice identify", |s| match s {
        Seen::VoiceIdentify(d) => Some(d.clone()),
        _ => None,
    })
}

fn speaking(discord: &mut Discord) {
    discord.expect("speaking", |s| matches!(s, Seen::Speaking(_)).then_some(()));
}

// A bot that is up and has sent one packet.
fn streaming(voice: Voice) -> (Discord, Bot) {
    let mut discord = Discord::start(discord_api, voice);
    let bot = Bot::start(discord.endpoints.clone());
    bot.packets.send(b"before".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"before");
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    voice_identify(&mut discord);
    speaking(&mut discord);
    (discord, bot)
}

fn resumes_after(fault: Option<u16>) {
    let (mut discord, bot) = streaming(Voice::Normal);
    *discord.fail_voice.lock().unwrap() = Some(fault);
    let resume = discord.expect("a voice resume", |s| match s {
        Seen::VoiceResume(d) => Some(d.clone()),
        _ => None,
    });
    assert_eq!(resume["server_id"], GUILD);
    assert_eq!(resume["session_id"], "voice-session");
    assert_eq!(resume["token"], "voice-token");
    assert_eq!(resume["seq_ack"], 2);
    speaking(&mut discord);
    bot.packets.send(b"after".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"after");

    let (result, statuses) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
    use BotPhase::*;
    assert_eq!(
        phases(&statuses),
        [
            Connecting,
            JoiningVoice,
            Streaming,
            Reconnecting,
            Streaming,
            Stopped
        ]
    );
    // No second join: only the leave on the way out.
    assert_eq!(join(&mut discord), None);
}

#[test]
fn a_dropped_voice_link_is_resumed() {
    resumes_after(None);
}

#[test]
fn a_crashed_voice_server_is_resumed() {
    resumes_after(Some(4015));
}

#[test]
fn a_refused_resume_joins_again() {
    let (mut discord, bot) = streaming(Voice::RefusesResume);
    *discord.fail_voice.lock().unwrap() = Some(None);
    assert_eq!(join(&mut discord), None, "leaves before joining again");
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    voice_identify(&mut discord);
    speaking(&mut discord);
    bot.packets.send(b"after".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"after");
    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_moved_bot_follows_to_the_new_channel_and_stays_there() {
    let (mut discord, bot) = streaming(Voice::Normal);
    *discord.move_bot.lock().unwrap() = Some(Some("250".into()));
    assert_eq!(voice_identify(&mut discord)["channel_id"], "250");
    speaking(&mut discord);
    bot.packets.send(b"there".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"there");

    // A later rejoin goes to where the bot was put.
    flip(&discord.gateway.refuse_resume);
    flip(&discord.gateway.drop);
    assert_eq!(join(&mut discord), None);
    assert_eq!(join(&mut discord).as_deref(), Some("250"));
    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_disconnect_that_turns_out_to_be_a_move_is_followed() {
    let (mut discord, bot) = streaming(Voice::Normal);
    // The old link's close overtakes the news of where the bot went.
    *discord.fail_voice.lock().unwrap() = Some(Some(4014));
    std::thread::sleep(std::time::Duration::from_millis(300));
    *discord.move_bot.lock().unwrap() = Some(Some("250".into()));
    assert_eq!(voice_identify(&mut discord)["channel_id"], "250");
    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_kicked_bot_stops() {
    let (discord, bot) = streaming(Voice::Normal);
    *discord.move_bot.lock().unwrap() = Some(None);
    let (result, statuses) = bot.join();
    assert!(
        matches!(result, Err(DiscordError::Rejected { code: 4014, .. })),
        "{result:?}"
    );
    assert!(statuses.last().unwrap().message.contains("removed"));
}

fn a_new_voice_server_after(code: u16) {
    let (mut discord, bot) = streaming(Voice::Normal);
    // The old link closes before the gateway names the new server.
    *discord.fail_voice.lock().unwrap() = Some(Some(code));
    std::thread::sleep(std::time::Duration::from_millis(300));
    flip(&discord.gateway.new_server);
    assert_eq!(voice_identify(&mut discord)["token"], "voice-token-2");
    speaking(&mut discord);
    bot.packets.send(b"there".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"there");
    assert!(bot.stop().0.is_ok());
}

#[test]
fn a_new_voice_server_is_followed_after_a_4014() {
    a_new_voice_server_after(4014);
}

#[test]
fn a_new_voice_server_is_followed_after_a_4022() {
    a_new_voice_server_after(4022);
}

#[test]
fn an_unexplained_close_is_rejoined_once() {
    let (mut discord, bot) = streaming(Voice::Normal);
    *discord.fail_voice.lock().unwrap() = Some(Some(4022));
    assert_eq!(join(&mut discord), None, "leaves before joining again");
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    voice_identify(&mut discord);
    speaking(&mut discord);
    bot.packets.send(b"again".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"again");

    *discord.fail_voice.lock().unwrap() = Some(Some(4022));
    let (result, _) = bot.join();
    assert!(
        matches!(result, Err(DiscordError::Rejected { code: 4022, .. })),
        "{result:?}"
    );
}

#[test]
fn a_kick_announced_after_the_close_stops_the_bot() {
    let (discord, bot) = streaming(Voice::Normal);
    *discord.fail_voice.lock().unwrap() = Some(Some(4014));
    std::thread::sleep(std::time::Duration::from_millis(300));
    *discord.move_bot.lock().unwrap() = Some(None);
    let (result, statuses) = bot.join();
    assert!(
        matches!(result, Err(DiscordError::Rejected { code: 4014, .. })),
        "{result:?}"
    );
    assert!(statuses.last().unwrap().message.contains("removed"));
}

// Joins an encrypted call and streams: plain until the server says to switch, then end to end.
fn encrypted_call(voice: Voice) {
    let mut discord = Discord::start(discord_api, voice);
    let bot = Bot::start(discord.endpoints.clone());
    let ready = discord.expect("transition ready", |s| match s {
        Seen::TransitionReady(d) => Some(d.clone()),
        _ => None,
    });
    assert_eq!(ready["transition_id"], 1);
    assert_eq!(ready["protocol_version"], 1);
    bot.packets.send(b"before the switch".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"before the switch");

    discord
        .call
        .execute
        .store(true, std::sync::atomic::Ordering::Relaxed);
    discord.expect("the execute to be read", |s| match s {
        Seen::VoiceHeartbeat(d) => (d["seq_ack"] == EXECUTE_SEQ).then_some(()),
        _ => None,
    });
    bot.packets.send(b"after the switch".to_vec()).unwrap();
    let frame = rtp(&mut discord).payload;
    assert_ne!(frame, b"after the switch");
    assert_eq!(frame[frame.len() - 2..], [0xFA, 0xFA]);
    let plain = discord
        .call
        .peer
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .decrypt(BOT_USER.parse().unwrap(), MediaType::AUDIO, &frame)
        .expect("the other member can decrypt it");
    assert_eq!(plain, b"after the switch");

    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn streams_end_to_end_encrypted_after_being_welcomed() {
    encrypted_call(Voice::DaveWelcome);
}

#[test]
fn streams_end_to_end_encrypted_after_committing_a_newcomer() {
    encrypted_call(Voice::DaveCommit);
}

#[test]
fn a_rejected_token_stops_the_bot() {
    fn refuse(_: &str) -> (&'static str, String) {
        (
            "401 Unauthorized",
            r#"{"message":"401: Unauthorized"}"#.into(),
        )
    }
    let discord = Discord::start(refuse, Voice::Normal);
    let (result, statuses) = Bot::start(discord.endpoints.clone()).join();
    assert!(
        matches!(result, Err(DiscordError::Unauthorized)),
        "{result:?}"
    );
    assert_eq!(phases(&statuses), [BotPhase::Connecting, BotPhase::Stopped]);
    assert!(statuses[1].message.contains("token"));
    assert!(!statuses.iter().any(|s| s.message.contains(TOKEN)));
}

#[test]
fn a_channel_that_demands_end_to_end_encryption_stops_the_bot() {
    let mut discord = Discord::start(discord_api, Voice::RequiresE2ee);
    let (result, statuses) = Bot::start(discord.endpoints.clone()).join();
    assert!(
        matches!(result, Err(DiscordError::E2eeRequired)),
        "{result:?}"
    );
    assert!(!phases(&statuses).contains(&BotPhase::Reconnecting));
    assert!(statuses.last().unwrap().message.contains("DAVE"));
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    assert_eq!(join(&mut discord), None, "does not linger in the channel");
}

fn interaction(name: &str, options: serde_json::Value, permissions: &str) -> serde_json::Value {
    serde_json::json!({
        "type": 2,
        "id": "900",
        "token": "abc",
        "guild_id": GUILD,
        "member": { "permissions": permissions },
        "data": { "name": name, "options": options }
    })
}

fn http(discord: &mut Discord, line: &str) -> Request {
    discord.expect(line, |seen| match seen {
        Seen::Http(request) if request.line == line => Some(request.clone()),
        _ => None,
    })
}

fn reply(discord: &mut Discord) -> String {
    let request = http(discord, "POST /api/interactions/900/abc/callback");
    let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["type"], 4);
    assert_eq!(body["data"]["flags"], 64, "replies are ephemeral");
    body["data"]["content"].as_str().unwrap().to_owned()
}

#[test]
fn registers_admin_commands_and_answers_only_managers() {
    let mut discord = Discord::start(discord_api, Voice::Normal);
    let bot = Bot::start(discord.endpoints.clone());
    let registered = http(
        &mut discord,
        "PUT /api/applications/300/guilds/100/commands",
    );
    let commands: serde_json::Value = serde_json::from_str(&registered.body).unwrap();
    let names: Vec<&str> = commands
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["join", "leave", "stream", "status"]);
    for command in commands.as_array().unwrap() {
        assert_eq!(command["default_member_permissions"], "32");
    }

    *discord.interact.lock().unwrap() = Some(interaction("status", json!([]), "0"));
    assert!(reply(&mut discord).contains("Only server managers"));
    *discord.interact.lock().unwrap() = Some(interaction("status", json!([]), "32"));
    assert!(reply(&mut discord).contains(CHANNEL));

    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn admins_pause_and_resume_the_stream() {
    let (mut discord, bot) = streaming(Voice::Normal);
    *discord.interact.lock().unwrap() = Some(interaction(
        "stream",
        json!([{ "name": "state", "value": "off" }]),
        "32",
    ));
    assert!(reply(&mut discord).contains("paused"));
    for _ in 0..5 {
        discord.expect("a silence frame", |s| match s {
            Seen::Rtp(_) => Some(()),
            _ => None,
        });
    }
    discord.expect("speaking off", |s| match s {
        Seen::Speaking(d) if d["speaking"] == 0 => Some(()),
        _ => None,
    });
    bot.packets.send(b"while paused".to_vec()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    *discord.interact.lock().unwrap() = Some(interaction(
        "stream",
        json!([{ "name": "state", "value": "on" }]),
        "32",
    ));
    assert!(reply(&mut discord).contains("Streaming the mix"));
    bot.packets.send(b"after".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"after");

    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn admins_leave_and_join_voice() {
    let (mut discord, bot) = streaming(Voice::Normal);
    *discord.interact.lock().unwrap() = Some(interaction("leave", json!([]), "32"));
    assert!(reply(&mut discord).contains("Leaving"));
    assert_eq!(join(&mut discord), None, "leaves the channel");
    bot.packets.send(b"gone".to_vec()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));

    *discord.interact.lock().unwrap() = Some(interaction("join", json!([]), "32"));
    assert!(reply(&mut discord).contains("Joining"));
    assert_eq!(join(&mut discord).as_deref(), Some(CHANNEL));
    voice_identify(&mut discord);
    speaking(&mut discord);
    bot.packets.send(b"back".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"back");

    let (result, statuses) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
    assert!(phases(&statuses).contains(&BotPhase::Waiting));
}

#[test]
fn admins_join_another_voice_channel() {
    let (mut discord, bot) = streaming(Voice::Normal);
    *discord.interact.lock().unwrap() = Some(interaction(
        "join",
        json!([{ "name": "channel", "value": "250" }]),
        "32",
    ));
    assert!(reply(&mut discord).contains("Switching"));
    assert_eq!(join(&mut discord).as_deref(), Some("250"));
    assert_eq!(voice_identify(&mut discord)["channel_id"], "250");
    speaking(&mut discord);
    bot.packets.send(b"there".to_vec()).unwrap();
    assert_eq!(rtp(&mut discord).payload, b"there");

    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn stop_is_honoured_while_waiting_to_reconnect() {
    let discord = Discord::start(discord_api, Voice::Normal);
    let mut endpoints = discord.endpoints.clone();
    // Nothing listens on port 9.
    endpoints.gateway_url = "ws://127.0.0.1:9".into();
    let bot = Bot::start(endpoints);
    loop {
        let status = bot
            .statuses
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        if status.phase == BotPhase::Reconnecting {
            break;
        }
    }
    let (result, _) = bot.stop();
    assert!(result.is_ok(), "{result:?}");
}
