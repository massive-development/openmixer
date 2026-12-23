//! The REST client and the connector client against a local HTTP server.

mod support;

use om_discord::{connector, rest, DiscordError, OggPacketReader};
use std::sync::mpsc;
use support::*;

fn server(route: Route) -> (String, mpsc::Receiver<Seen>) {
    let (seen, log) = mpsc::channel();
    (http_server(route, seen), log)
}

fn request(log: &mpsc::Receiver<Seen>) -> Request {
    match log.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(Seen::Http(request)) => request,
        other => panic!("no request: {other:?}"),
    }
}

#[test]
fn rest_calls_carry_the_bot_token() {
    let (url, log) = server(discord_api);
    let client = rest::Client::new(TOKEN, &format!("{url}/api/"));
    assert_eq!(client.current_user().unwrap().username, "mixbot");
    assert_eq!(request(&log).authorization, format!("Bot {TOKEN}"));
    let channel = client.channel(CHANNEL).unwrap();
    assert_eq!(
        (channel.guild_id.as_deref(), channel.kind),
        (Some(GUILD), 2)
    );
    assert_eq!(request(&log).line, "GET /api/channels/200");

    client
        .create_message("201", "Now playing: \"@everyone\"")
        .unwrap();
    let posted = request(&log);
    assert_eq!(posted.line, "POST /api/channels/201/messages");
    assert_eq!(posted.authorization, format!("Bot {TOKEN}"));
    let body: serde_json::Value = serde_json::from_str(&posted.body).unwrap();
    assert_eq!(body["content"], "Now playing: \"@everyone\"");
    assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
}

#[test]
fn rest_errors_keep_the_status_and_message() {
    let (url, _log) = server(discord_api);
    let client = rest::Client::new(TOKEN, &format!("{url}/api"));
    let error = client.channel("999").unwrap_err();
    assert!(
        matches!(&error, DiscordError::Http { status: 404, message } if message == "Unknown Channel"),
        "{error:?}"
    );
    assert!(error.is_fatal());
}

#[test]
fn bad_input_never_reaches_the_server() {
    let (url, log) = server(discord_api);
    let client = rest::Client::new(TOKEN, &url);
    assert!(client.channel("../users").is_err());
    assert!(client.create_message("201", "").is_err());
    assert!(client.create_message("201", &"x".repeat(2001)).is_err());
    assert!(log.try_recv().is_err());
}

#[test]
fn connector_state_and_audio_use_a_bearer_token() {
    fn route(line: &str) -> (&'static str, String) {
        match line {
            "GET /state" => ("200 OK", r#"{"v":1}"#.into()),
            // One page holding one 5-byte packet.
            _ => (
                "200 OK",
                String::from_utf8([&b"OggS"[..], &[0; 22], &[1, 5], b"audio"].concat()).unwrap(),
            ),
        }
    }
    let (url, log) = server(route);
    assert_eq!(connector::open_state(&url, "local").unwrap()["v"], 1);
    assert_eq!(request(&log).authorization, "Bearer local");
    let audio = connector::open_audio(&url, "local").unwrap();
    assert_eq!(request(&log).line, "GET /audio.ogg");
    let packets: Vec<_> = OggPacketReader::new(audio)
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(packets, [b"audio".to_vec()]);
}

#[test]
fn a_busy_connector_reports_its_reason() {
    fn busy(_: &str) -> (&'static str, String) {
        (
            "503 Service Unavailable",
            r#"{"v":1,"error":"too many listeners"}"#.into(),
        )
    }
    let (url, _log) = server(busy);
    let error = connector::open_audio(&url, "local").err().unwrap();
    assert!(
        matches!(&error, DiscordError::Http { status: 503, message } if message == "too many listeners"),
        "{error:?}"
    );
}
