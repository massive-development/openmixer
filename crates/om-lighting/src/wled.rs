//! A small blocking client for WLED's JSON API. Control side only, never the audio thread.

use crate::{LightingError, SOUND_SYNC_PORT};
use serde_json::Value;
use std::io::Read;
use std::net::Ipv6Addr;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);
const INFO_CAP: u64 = 64 * 1024;
const STATE_CAP: u64 = 16 * 1024;
const CFG_CAP: u64 = 256 * 1024;
const MAX_HOST: usize = 253;
/// AudioReactive's "receive" sync mode.
const RECEIVE_MODE: u64 = 2;
const PIN_REFUSAL: &str = "HTTP 401: unlock the device with its settings PIN, then try again";

/// What `/json/info` says about a device. Missing fields are empty or zero.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WledInfo {
    pub name: String,
    pub version: String,
    pub led_count: u16,
    /// Someone is streaming to the device now.
    pub live: bool,
    pub live_mode: String,
    pub live_source: String,
    pub mac: String,
    /// The UDP notifier port, where realtime mode is ended; 0 when not said.
    pub udp_port: u16,
}

/// The parts of `/json/state` that matter here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WledState {
    pub on: bool,
    pub brightness: u8,
    pub live: bool,
}

/// One look at a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WledProbe {
    pub info: WledInfo,
    pub state: WledState,
    /// The AudioReactive usermod is installed.
    pub audio_reactive_supported: bool,
    /// It is switched on and listening for sound sync on the asked port.
    pub audio_reactive_ready: bool,
    /// `audio_reactive_ready` is an answer: the config was read, or a PIN blocks it. False
    /// after a passing failure, when an earlier answer is still the best one.
    pub audio_reactive_known: bool,
}

/// Talks to a WLED device over plain HTTP, two seconds per request.
pub struct WledClient {
    agent: ureq::Agent,
}

impl Default for WledClient {
    fn default() -> Self {
        Self::new()
    }
}

impl WledClient {
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(TIMEOUT)
            .timeout(TIMEOUT)
            // WLED never redirects, and a redirect must not carry a config write elsewhere.
            .redirects(0)
            .build();
        Self { agent }
    }

    /// Reads info, state and config. A config that cannot be read does not fail the probe: it
    /// reports audio sync as not ready, and `audio_reactive_known` says whether that is settled.
    pub fn probe(&self, host: &str, sync_port: u16) -> Result<WledProbe, LightingError> {
        let base = http_base(host)?;
        let info = self.get_json(&base, "/json/info", INFO_CAP)?;
        let state = self.get_json(&base, "/json/state", STATE_CAP)?;
        let (config, known) = match self.get_json(&base, "/json/cfg", CFG_CAP) {
            Ok(config) => (Some(config), true),
            Err(error) => {
                tracing::debug!(%error, "WLED config not readable");
                // A PIN lock will not clear by itself, so it counts as an answer.
                let locked = matches!(&error, LightingError::Rejected(why) if why == PIN_REFUSAL);
                (None, locked)
            }
        };
        let usermod = config
            .as_ref()
            .and_then(|config| config.pointer("/um/AudioReactive"));
        Ok(WledProbe {
            audio_reactive_supported: usermod.is_some() || lists_audio_reactive(&info),
            audio_reactive_ready: usermod.is_some_and(|usermod| receives(usermod, sync_port)),
            audio_reactive_known: known,
            info: parse_info(&info),
            state: parse_state(&state),
        })
    }

    /// Switches AudioReactive on in receive mode. This writes the device's config, so call it
    /// only when the user asks.
    pub fn setup_audio_sync(&self, host: &str, sync_port: u16) -> Result<(), LightingError> {
        let url = format!("{}/json/cfg", http_base(host)?);
        let body = format!(
            r#"{{"um":{{"AudioReactive":{{"enabled":true,"sync":{{"port":{sync_port},"mode":{RECEIVE_MODE}}}}}}}}}"#
        );
        let response = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_string(&body);
        let reply = read_capped(checked(response)?, STATE_CAP)?;
        let refused = serde_json::from_slice::<Value>(&reply)
            .is_ok_and(|reply| reply.get("success") == Some(&Value::Bool(false)));
        if refused {
            return Err(LightingError::Rejected(
                "the device did not save the audio sync settings".into(),
            ));
        }
        Ok(())
    }

    fn get_json(&self, base: &str, path: &str, cap: u64) -> Result<Value, LightingError> {
        let response = self.agent.get(&format!("{base}{path}")).call();
        let body = read_capped(checked(response)?, cap)?;
        let value: Value = serde_json::from_slice(&body)
            .map_err(|error| LightingError::Reply(format!("{path}: {error}")))?;
        if !value.is_object() {
            return Err(LightingError::Reply(format!("{path}: not a JSON object")));
        }
        Ok(value)
    }
}

/// `http://host[:port]` from a bare host, IPv4, `[IPv6]`, each with an optional port.
pub fn http_base(host: &str) -> Result<String, LightingError> {
    let parts = split_host(host)?;
    let name = if parts.bracketed {
        format!("[{}]", parts.name)
    } else {
        parts.name.to_string()
    };
    Ok(match parts.port {
        Some(port) => format!("http://{name}:{port}"),
        None => format!("http://{name}"),
    })
}

/// The host alone, for UDP: any `:port` is dropped, and IPv6 loses its brackets so that
/// `(host, port).to_socket_addrs()` accepts it.
pub fn udp_host(host: &str) -> Result<String, LightingError> {
    Ok(split_host(host)?.name.to_string())
}

struct HostParts<'a> {
    name: &'a str,
    port: Option<u16>,
    bracketed: bool,
}

// A strict reading, so that nothing typed as a host can change the URL around it.
fn split_host(input: &str) -> Result<HostParts<'_>, LightingError> {
    let invalid = |why: &str| LightingError::InvalidHost(why.to_string());
    if input.is_empty() {
        return Err(invalid("it is empty"));
    }
    if input.len() > MAX_HOST {
        return Err(invalid("it is too long"));
    }
    if input.contains("://") {
        return Err(invalid("leave out http://"));
    }
    let (name, port, bracketed) = match input.strip_prefix('[') {
        Some(rest) => {
            let (name, after) = rest.split_once(']').ok_or_else(|| invalid("missing ]"))?;
            if name.parse::<Ipv6Addr>().is_err() {
                return Err(invalid("not an IPv6 address"));
            }
            let port = match after {
                "" => None,
                _ => Some(
                    after
                        .strip_prefix(':')
                        .ok_or_else(|| invalid("text after ]"))?,
                ),
            };
            (name, port, true)
        }
        None => {
            let (name, port) = match input.split_once(':') {
                Some((name, port)) => (name, Some(port)),
                None => (input, None),
            };
            let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
            if name.is_empty() || !name.chars().all(allowed) {
                return Err(invalid("use a host name or IP address"));
            }
            (name, port, false)
        }
    };
    let port = port
        .map(|text| parse_port(text).ok_or_else(|| invalid("the port must be 1 to 65535")))
        .transpose()?;
    Ok(HostParts {
        name,
        port,
        bracketed,
    })
}

fn parse_port(text: &str) -> Option<u16> {
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|&port| digits && port != 0)
}

fn checked(response: Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, LightingError> {
    let status = match response {
        Ok(response) if (200..300).contains(&response.status()) => return Ok(response),
        Ok(response) => response.status(),
        Err(ureq::Error::Status(status, _)) => status,
        Err(ureq::Error::Transport(error)) => {
            return Err(LightingError::Request(error.to_string()))
        }
    };
    Err(LightingError::Rejected(if status == 401 {
        PIN_REFUSAL.into()
    } else {
        format!("HTTP {status}")
    }))
}

fn read_capped(response: ureq::Response, cap: u64) -> Result<Vec<u8>, LightingError> {
    let mut body = Vec::new();
    response
        .into_reader()
        .take(cap + 1)
        .read_to_end(&mut body)
        .map_err(|error| LightingError::Request(error.to_string()))?;
    if body.len() as u64 > cap {
        return Err(LightingError::Reply(format!("more than {cap} bytes")));
    }
    Ok(body)
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn parse_info(info: &Value) -> WledInfo {
    let leds = info.pointer("/leds/count").and_then(Value::as_u64);
    WledInfo {
        name: text(info, "name"),
        version: text(info, "ver"),
        led_count: leds.map_or(0, |n| u16::try_from(n).unwrap_or(u16::MAX)),
        live: flag(info, "live"),
        live_mode: text(info, "lm"),
        live_source: text(info, "lip"),
        mac: text(info, "mac"),
        udp_port: info
            .get("udpport")
            .and_then(Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .unwrap_or(0),
    }
}

fn parse_state(state: &Value) -> WledState {
    let brightness = state.get("bri").and_then(Value::as_u64).unwrap_or(0);
    WledState {
        on: flag(state, "on"),
        brightness: u8::try_from(brightness).unwrap_or(u8::MAX),
        live: flag(state, "live"),
    }
}

// The usermod's rows in the info page, for when the config cannot be read.
fn lists_audio_reactive(info: &Value) -> bool {
    info.get("u")
        .and_then(Value::as_object)
        .is_some_and(|rows| {
            rows.keys()
                .any(|key| key.contains("AudioReactive") || key.contains("Audio Source"))
        })
}

fn receives(usermod: &Value, sync_port: u16) -> bool {
    let number = |path: &str| usermod.pointer(path).and_then(Value::as_u64);
    // A config without a port is on the default one.
    let port = number("/sync/port").unwrap_or(u64::from(SOUND_SYNC_PORT));
    flag(usermod, "enabled")
        && number("/sync/mode") == Some(RECEIVE_MODE)
        && port == u64::from(sync_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_become_urls_and_udp_destinations() {
        for (input, url, udp) in [
            ("wled.local", "http://wled.local", "wled.local"),
            ("192.168.1.20", "http://192.168.1.20", "192.168.1.20"),
            (
                "192.168.1.20:8080",
                "http://192.168.1.20:8080",
                "192.168.1.20",
            ),
            ("my_strip-1:80", "http://my_strip-1:80", "my_strip-1"),
            ("[fe80::1]", "http://[fe80::1]", "fe80::1"),
            ("[::1]:81", "http://[::1]:81", "::1"),
        ] {
            assert_eq!(http_base(input).unwrap(), url, "{input}");
            assert_eq!(udp_host(input).unwrap(), udp, "{input}");
        }
    }

    #[test]
    fn anything_that_is_not_a_host_is_refused() {
        let long = "a".repeat(254);
        for input in [
            "",
            " ",
            " wled",
            "wled ",
            "wl ed",
            "wled\n",
            "wled\0",
            "http://wled",
            "wled/",
            "wled/json",
            "wled?x=1",
            "wled#a",
            "user@wled",
            "wled\\a",
            "wled:",
            "wled:0",
            "wled:65536",
            "wled:+80",
            "wled:80:90",
            ":80",
            "fe80::1",
            "[fe80::1",
            "[wled]",
            "[::1]80",
            "wlëd",
            long.as_str(),
        ] {
            assert!(
                matches!(http_base(input), Err(LightingError::InvalidHost(_))),
                "{input:?}"
            );
            assert!(udp_host(input).is_err(), "{input:?}");
        }
    }
}
