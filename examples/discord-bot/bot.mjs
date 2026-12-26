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
import { once } from "node:events";
import { Readable } from "node:stream";
import { Client, Events, GatewayIntentBits } from "discord.js";
import {
  AudioPlayerStatus,
  createAudioPlayer,
  createAudioResource,
  joinVoiceChannel,
  NoSubscriberBehavior,
  StreamType,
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

const lastDeck = {}; // tempo changes during a sync send many events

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
    const line = `[deck ${d.deck}] ${d.track?.title ?? "(no track)"} — ${d.state} @ ${d.bpm ?? "?"} BPM`;
    if (lastDeck[d.deck] !== line) console.log(line);
    lastDeck[d.deck] = line;
  } else if (event.type === "broadcast") {
    console.log(`[broadcast] ${JSON.stringify(event.data)}`);
  }
}

// --- Master audio into a Discord voice channel ------------------------------

async function open(path) {
  const res = await fetch(`${base}${path}`, { headers: auth });
  if (res.status === 401) throw new Error("connector rejected the token (401)");
  if (res.status === 503) throw new Error("connector not ready or full (503)");
  if (!res.ok || !res.body) throw new Error(`HTTP ${res.status}`);
  return res;
}

const retry = () => new Promise((r) => setTimeout(r, 3000));

// /audio.ogg is already Ogg Opus 48 kHz stereo in 20 ms packets, which is what
// Discord carries: no ffmpeg and no re-encoding, and the token stays in a header.
async function playForever(player) {
  for (;;) {
    try {
      const res = await open("/audio.ogg");
      const input = Readable.fromWeb(res.body);
      player.play(createAudioResource(input, { inputType: StreamType.OggOpus }));
      await once(player, AudioPlayerStatus.Idle); // rejects if the player errors
      console.warn("[audio] stream ended; reconnecting in 3 s");
      input.destroy();
    } catch (err) {
      console.warn(`[audio] ${err.message}; retrying in 3 s`);
    }
    await retry();
  }
}

async function streamAudio(voiceChannelId) {
  const client = new Client({ intents: [GatewayIntentBits.Guilds, GatewayIntentBits.GuildVoiceStates] });
  client.once(Events.ClientReady, async () => {
    try {
      const channel = await client.channels.fetch(voiceChannelId);
      const connection = joinVoiceChannel({
        channelId: channel.id,
        guildId: channel.guild.id,
        adapterCreator: channel.guild.voiceAdapterCreator,
        selfDeaf: true,
      });
      // A live stream has no buffer to spare: do not give up after the default 100 ms gap.
      const player = createAudioPlayer({
        behaviors: { noSubscriber: NoSubscriberBehavior.Play, maxMissedFrames: 250 },
      });
      connection.subscribe(player);
      console.log(`[audio] streaming ${base}/audio.ogg into ${channel.name}`);
      await playForever(player);
    } catch (err) {
      console.error(`[audio] ${err.message}`);
      process.exit(1);
    }
  });
  try {
    await client.login(process.env.DISCORD_TOKEN);
  } catch (err) {
    console.error(`[discord] login failed: ${err.message}`);
    process.exit(1);
  }
}

// --- Mixed video via ffmpeg (demonstration of /video.mjpg consumption) ------
// The stream is multipart/x-mixed-replace with image/png parts. Strip the
// multipart framing (each part carries Content-Length) and pipe the raw PNG
// bytes to ffmpeg as an image2pipe stream. Frames arrive at an uneven rate, so
// they are stamped with their arrival time.

async function connectVideo(signal) {
  for (;;) {
    try {
      const res = await fetch(`${base}/video.mjpg`, { headers: auth, signal });
      if (res.status === 401) throw new Error("video: connector rejected the token (401)");
      if (res.status === 503) throw new Error("video: not ready, enable video in Settings -> Video (503)");
      if (!res.ok || !res.body) throw new Error(`video: HTTP ${res.status}`);
      return res;
    } catch (err) {
      if (signal.aborted) throw err;
      console.warn(`[video] ${err.message}; retrying in 3 s`);
      await retry();
    }
  }
}

async function recordVideo(outFile) {
  const stop = new AbortController();
  let ffmpeg;
  let quit = false;
  // Ctrl-C closes the file, then quits; a second one kills the process.
  for (const sig of ["SIGINT", "SIGTERM"]) {
    process.once(sig, () => {
      quit = true;
      stop.abort();
      if (!ffmpeg) process.exit(0);
    });
  }
  try {
    const res = await connectVideo(stop.signal);
    const boundary = /boundary=([^;]+)/.exec(res.headers.get("content-type") ?? "")?.[1];
    if (!boundary) throw new Error("video: no multipart boundary in the response");
    // detached: the terminal's Ctrl-C must not reach ffmpeg before the input is closed.
    ffmpeg = spawn("ffmpeg", [
      "-loglevel", "warning", "-n", // never overwrite a file
      "-use_wallclock_as_timestamps", "1",
      "-f", "image2pipe", "-c:v", "png", "-i", "pipe:0",
      "-fps_mode", "vfr", "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2",
      "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", outFile,
    ], { stdio: ["pipe", "inherit", "inherit"], detached: true });
    ffmpeg.on("error", (err) => console.error(`[video] ${err.message}`));
    ffmpeg.on("close", (code) => {
      console.log(`[video] ffmpeg exited ${code}`);
      if (quit) process.exit(code ?? 1);
      stop.abort();
    });
    ffmpeg.stdin.on("error", () => stop.abort()); // ffmpeg gave up (e.g. the file exists)
    console.log(`[video] recording to ${outFile}; Ctrl-C to stop`);
    const sep = Buffer.from(`--${boundary}\r\n`);
    let buf = Buffer.alloc(0);
    for await (const chunk of res.body) {
      buf = Buffer.concat([buf, chunk]);
      for (;;) {
        const at = buf.indexOf(sep);
        if (at < 0) break;
        const headEnd = buf.indexOf("\r\n\r\n", at);
        if (headEnd < 0) break;
        const len = Number(/Content-Length: (\d+)/i.exec(buf.subarray(at, headEnd).toString())?.[1]);
        const start = headEnd + 4;
        if (!len) { buf = buf.subarray(start); continue; }
        if (buf.length < start + len) break; // wait for the rest of the frame
        ffmpeg.stdin.write(buf.subarray(start, start + len));
        buf = buf.subarray(start + len);
      }
    }
  } catch (err) {
    if (!stop.signal.aborted) console.error(`[video] ${err.message}`);
  } finally {
    ffmpeg?.stdin.end();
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
