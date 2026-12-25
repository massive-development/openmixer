#!/usr/bin/env node
// Reference consumer for the OpenMixer local connector (issue #261).
// Not part of the OpenMixer app: a user-run bot developer copies and adapts this.
//
// Env:
//   DISCORD_TOKEN        bot token from the Discord developer portal
//   OM_CONNECTOR_URL     default http://127.0.0.1:8788
//   OM_CONNECTOR_TOKEN   the connector token from Settings -> Connector
//
// Usage:
//   node bot.mjs --voice-channel-id <id> --announce-channel-id <id>
//   node bot.mjs --video-file out.mp4        (record mixed video with ffmpeg)

import { spawn } from "node:child_process";
import { Client, GatewayIntentBits } from "discord.js";
import {
  createAudioPlayer,
  createAudioResource,
  joinVoiceChannel,
  NoSubscriberBehavior,
} from "@discordjs/voice";

const base = (process.env.OM_CONNECTOR_URL ?? "http://127.0.0.1:8788").replace(/\/$/, "");
const token = process.env.OM_CONNECTOR_TOKEN ?? "";
const auth = { Authorization: `Bearer ${token}` };

function arg(name) {
  const i = process.argv.indexOf(name);
  return i > 0 ? process.argv[i + 1] : null;
}

// --- SSE event subscription (no dependency needed) --------------------------

async function readEvents(onEvent) {
  for (;;) {
    try {
      const res = await fetch(`${base}/events`, { headers: auth });
      if (res.status === 401) throw new Error("connector rejected the token (401)");
      if (res.status === 503) throw new Error("connector not ready (503)");
      if (!res.ok || !res.body) throw new Error(`events: HTTP ${res.status}`);
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buffer = "";
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        let end;
        while ((end = buffer.indexOf("\n\n")) >= 0) {
          const block = buffer.slice(0, end);
          buffer = buffer.slice(end + 2);
          const data = block.split("\n").filter((l) => l.startsWith("data: ")).map((l) => l.slice(6)).join("\n");
          if (data) onEvent(JSON.parse(data));
        }
      }
    } catch (err) {
      console.warn(`[events] ${err.message}; retrying in 3 s`);
    }
    await new Promise((r) => setTimeout(r, 3000));
  }
}

function announce(event) {
  // Events are versioned: { v: 1, type, atMs, data }.
  if (event.type === "setStart") {
    console.log(`[set] started at ${new Date(event.data.startedAtMs).toISOString()}`);
  } else if (event.type === "setEnd") {
    const minutes = Math.round((event.data.endedAtMs - event.data.startedAtMs) / 60000);
    console.log(`[set] ended after ${minutes} min`);
  } else if (event.type === "hello" && event.data.set.active) {
    console.log("[set] already running");
  } else if (event.type === "deck") {
    const d = event.data;
    console.log(`[deck ${d.deck}] ${d.track?.title ?? "(no track)"} — ${d.state} @ ${d.bpm ?? "?"} BPM`);
  } else if (event.type === "broadcast") {
    console.log(`[broadcast] ${JSON.stringify(event.data)}`);
  }
}

// --- Master audio into a Discord voice channel ------------------------------

function streamAudio(voiceChannelId) {
  const client = new Client({ intents: [GatewayIntentBits.Guilds, GatewayIntentBits.GuildVoiceStates] });
  client.once("ready", async () => {
    const channel = await client.channels.fetch(voiceChannelId);
    const connection = joinVoiceChannel({
      channelId: channel.id,
      guildId: channel.guild.id,
      adapterCreator: channel.guild.voiceAdapterCreator,
      selfDeaf: true,
    });
    const player = createAudioPlayer({ behaviors: { noSubscriber: NoSubscriberBehavior.Play } });
    connection.subscribe(player);
    // The token is passed to ffmpeg via -headers, not the URL, so it never
    // lands in process listings as a query argument.
    const ffmpeg = spawn("ffmpeg", [
      "-nostdin",
      "-headers", `Authorization: Bearer ${token}\r\n`,
      "-i", `${base}/audio.ogg`,
      "-f", "s16le", "-ar", "48000", "-ac", "2", "pipe:1",
    ]);
    ffmpeg.stderr.on("data", (c) => console.debug(`[ffmpeg] ${c}`.trim()));
    ffmpeg.on("error", (err) => console.error(`[ffmpeg] ${err.message}`));
    player.play(createAudioResource(ffmpeg.stdout, { inputType: "arbitrary", inlineVolume: false }));
    console.log(`[audio] streaming ${base}/audio.ogg into ${channel.name}`);
  });
  client.login(process.env.DISCORD_TOKEN);
}

// --- Mixed video via ffmpeg (demonstration of /video.mjpg consumption) ------
// The stream is multipart/x-mixed-replace with image/png parts. Strip the
// multipart framing (each part carries Content-Length) and pipe the raw PNG
// bytes to ffmpeg as an image2pipe stream.

async function recordVideo(outFile) {
  const ffmpeg = spawn("ffmpeg", [
    "-nostdin",
    "-f", "image2pipe", "-c:v", "png", "-i", "pipe:0",
    "-c:v", "libx264", "-preset", "veryfast", outFile,
  ]);
  ffmpeg.on("error", (err) => console.error(`[video] ${err.message}`));
  ffmpeg.on("close", (code) => console.log(`[video] ffmpeg exited ${code}`));
  try {
    const res = await fetch(`${base}/video.mjpg`, { headers: auth });
    if (res.status === 401) throw new Error("video: token rejected (401)");
    if (res.status === 503) throw new Error("video: not ready — enable video in Settings -> Video (503)");
    if (!res.ok || !res.body) throw new Error(`video: HTTP ${res.status}`);
    const boundary = /boundary=([^;]+)/.exec(res.headers.get("content-type") ?? "")?.[1];
    if (!boundary) throw new Error("video: no multipart boundary in the response");
    const sep = Buffer.from(`\r\n--${boundary}`);
    let buf = Buffer.alloc(0);
    for await (const chunk of res.body) {
      buf = Buffer.concat([buf, chunk]);
      for (;;) {
        const at = buf.indexOf(sep);
        if (at < 0) break;
        const headEnd = buf.indexOf("\r\n\r\n", at);
        if (headEnd < 0) break;
        const len = Number(/Content-Length: (\d+)/i.exec(buf.subarray(at, headEnd).toString())?.[1]);
        if (!len) { buf = buf.subarray(headEnd + 4); break; }
        const start = headEnd + 4;
        if (buf.length < start + len) break; // wait for the rest of the frame
        ffmpeg.stdin.write(buf.subarray(start, start + len));
        buf = buf.subarray(start + len);
      }
    }
  } catch (err) {
    console.error(`[video] ${err.message}`);
  } finally {
    ffmpeg.stdin.end();
  }
}

const voice = arg("--voice-channel-id");
const announceId = arg("--announce-channel-id");
const videoFile = arg("--video-file");

if (!token) {
  console.error("Set OM_CONNECTOR_TOKEN (Settings -> Connector in OpenMixer).");
  process.exit(1);
}
if (!voice && !videoFile) {
  console.error("Give --voice-channel-id and/or --video-file.");
  process.exit(1);
}
if (voice) streamAudio(voice);
if (videoFile) recordVideo(videoFile);
void announceId; // extend: post `deck` events with channel.channels.fetch(announceId).send(...)
readEvents(announce);
