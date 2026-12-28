"use strict";

// Keep the video as the transport. Each track has its own persistent fader,
// independent of the volume and mute controls on the video element.
window.createEditorMixer = function (player, { file, info, status, cancel, selectionEnd }) {
  const events = new AbortController();
  const on = (name, fn) => player.addEventListener(name, fn, { signal: events.signal });
  const ac = new AudioContext({ latencyHint: "interactive", sampleRate: 48000 });
  const native = ac.createMediaElementSource(player);
  const faders = info.audio.map(() => ac.createGain());
  const multi = faders.length > 1;
  let closed = false, idle = 0;
  function setLevel(param, value) {
    const now = ac.currentTime;
    param.cancelScheduledValues(now);
    // Apply edits made before Play from the very first sample. During
    // playback a four-millisecond ramp keeps mute/unmute from clicking.
    if (player.paused || ac.state !== "running") param.setValueAtTime(value, now);
    else {
      param.setValueAtTime(param.value, now);
      param.linearRampToValueAtTime(value, now + 0.004);
    }
  }
  function update(volumes) {
    info.audio.forEach(({ index }, i) => setLevel(faders[i].gain, (volumes[index] ?? 0) / 100));
  }
  function resume() {
    clearTimeout(idle);
    if (ac.state === "running" || closed) return;
    ac.resume().catch(() => {
      if (!closed) status("Audio unavailable. Reopen this clip to try again.");
    });
  }
  function rest() {
    clearTimeout(idle);
    idle = setTimeout(() => {
      if (closed || !player.paused || ac.state !== "running") return;
      ac.suspend().then(() => { if (!player.paused) resume(); }).catch(() => {});
    }, 500);
  }
  on("play", resume);
  on("pause", rest);
  rest();
  function close() {
    closed = true;
    clearTimeout(idle);
    events.abort();
    native.disconnect();
    ac.close().catch(() => {});
  }

  // With only one track the browser can decode it in sync with the picture.
  if (!multi) {
    native.connect(faders[0]).connect(ac.destination);
    return { update, close };
  }

  // Never play the browser's default track over the mix, including on errors.
  const silent = ac.createGain();
  silent.gain.value = 0;
  native.connect(silent).connect(ac.destination);
  const master = ac.createGain(), bus = ac.createGain();
  for (const fader of faders) fader.connect(bus);
  master.connect(ac.destination);
  function volume() {
    master.gain.value = player.muted ? 0 : player.volume;
  }
  volume();
  on("volumechange", volume);

  // The peak guard never normalizes for the number of enabled devices.
  // Keep the faders functional even on runtimes without AudioWorklet.
  const output = async () => {
    try {
      await ac.audioWorklet.addModule("/limiter.js");
      if (closed) return;
      const limiter = new AudioWorkletNode(ac, "stereo-peak-guard", {
        channelCount: 2, channelCountMode: "explicit", outputChannelCount: [2],
      });
      bus.connect(limiter).connect(master);
    } catch {
      if (!closed) bus.connect(master);
    }
  };
  const ready = output();
  const seconds = 4, rate = 48000, frames = seconds * rate;
  const windows = new Map(), playing = new Map();
  let pending = null, anchor = null, held = false, running = false, failed = false;
  let notice = 0, warmup = 0, origin = 0;
  const windowAt = () => origin + seconds * Math.floor((player.currentTime - origin) / seconds);
  function stop() {
    anchor = null;
    for (const group of playing.values()) {
      for (const source of group) {
        source.stop();
        source.disconnect();
      }
    }
    playing.clear();
  }
  function abortRead() {
    if (!pending) return;
    const { controller, key } = pending;
    pending = null;
    controller.abort();
    cancel(key);
  }
  function release() {
    close();
    clearTimeout(warmup);
    clearTimeout(notice);
    abortRead();
    stop();
    windows.clear();
  }
  function unpack(data) {
    const pcm = new Int16Array(data);
    if (pcm.length !== frames * 2 * faders.length) throw Error("Incomplete audio window");
    return faders.map((_, i) => {
      const buf = ac.createBuffer(2, frames, rate);
      const left = buf.getChannelData(0), right = buf.getChannelData(1);
      for (let j = 0, k = i * 2 * frames; j < frames; j++) {
        left[j] = pcm[k++] / 32768;
        right[j] = pcm[k++] / 32768;
      }
      return buf;
    });
  }
  async function load(part) {
    if (pending?.part === part || windows.has(part) || closed) return;
    abortRead();
    const key = "mix-" + crypto.getRandomValues(new Uint32Array(3)).join("-");
    const controller = new AbortController();
    const request = pending = { part, key, controller };
    try {
      const url = `/media/mix/${encodeURIComponent(file.id)}/${key}/${part}/${seconds}/${faders.length}`;
      const response = await fetch(url, { signal: controller.signal, mode: "same-origin", cache: "no-store" });
      if (!response.ok) throw Error("Audio unavailable");
      const data = await response.arrayBuffer();
      await ready;
      if (closed || pending !== request) return;
      windows.set(part, unpack(data));
      pending = null;
      if (part !== windowAt()) {
        if (running) sync();
        return;
      }
      clearTimeout(notice);
      status("");
      if (held) {
        held = false;
        player.play().catch(() => {});
      } else if (running) sync();
    } catch {
      if (closed || pending !== request) return;
      pending = null;
      if (part !== windowAt()) return; // Retry a failed prefetch when needed.
      failed = true;
      held = false;
      stop();
      player.pause();
      clearTimeout(notice);
      status("Couldn’t load the audio mix. Press play to retry.");
    }
  }
  function schedule(part, time, now) {
    if (playing.has(part) || !windows.has(part)) return;
    const end = Math.min(part + seconds, anchor.end);
    const from = Math.max(part, time);
    if (from >= end) return;
    const when = now + (from - time) / anchor.speed;
    const group = windows.get(part).map((buffer, i) => {
      const source = ac.createBufferSource();
      source.buffer = buffer;
      source.playbackRate.value = anchor.speed;
      source.connect(faders[i]);
      source.start(when, from - part, end - from);
      return source;
    });
    playing.set(part, group);
  }
  function sync() {
    if (closed || player.seeking || failed || player.ended) return;
    const part = windowAt();
    for (const key of windows.keys()) {
      if (key !== part && key !== part + seconds) {
        windows.delete(key);
        playing.delete(key);
      }
    }
    if (!windows.has(part)) {
      if (running && !player.paused) {
        // Don't skip the opening sound after a cold start or a long seek.
        held = true;
        running = false;
        player.pause();
        stop();
        notice = setTimeout(() => { if (held) status("Loading audio…"); }, 250);
      }
      load(part);
      return;
    }
    if (!running || player.paused || ac.state !== "running") return;
    const now = ac.currentTime, speed = player.playbackRate;
    const end = Math.min(selectionEnd(), info.duration);
    const time = player.currentTime;
    if (speed <= 0 || time >= end) return stop();
    // Schedule both blocks on one clock. Only resync on a discontinuity,
    // never on volume changes or ordinary timeupdate events.
    const expected = anchor && anchor.time + (now - anchor.now) * anchor.speed;
    if (!anchor || anchor.speed !== speed || anchor.end !== end || Math.abs(time - expected) > 0.065) {
      stop();
      anchor = { now, time, speed, end };
    }
    const position = anchor.time + (now - anchor.now) * speed;
    schedule(part, position, now);
    const next = part + seconds;
    if (next < end) {
      schedule(next, position, now);
      if (next - time <= Math.max(2, speed * 1.5)) load(next);
    }
  }
  on("play", () => {
    failed = false;
    status("");
    clearTimeout(warmup);
    sync();
  });
  on("playing", () => {
    if (player.paused) return;
    running = true;
    sync();
  });
  for (const event of ["pause", "waiting", "ended", "seeking", "emptied"]) {
    on(event, () => {
      if (event === "seeking" || event === "emptied" || event === "ended") {
        held = false;
        clearTimeout(warmup);
        clearTimeout(notice);
        if (!failed) status("");
        // An uncached seek should never land in the last milliseconds of
        // a fresh block, with no time to prepare the next one.
        if (event === "seeking" && !windows.has(windowAt()) && pending?.part !== windowAt())
          origin = Math.floor(player.currentTime);
        if (pending && pending.part !== windowAt()) abortRead();
      }
      running = false;
      stop();
    });
  }
  on("seeked", () => {
    running = !player.paused && player.readyState >= 3;
    // Dragging a trim point can produce dozens of seeks per second. Decode
    // the resting position once, or immediately if playback starts first.
    clearTimeout(warmup);
    if (player.paused) warmup = setTimeout(sync, 120);
    else sync();
  });
  on("ratechange", () => { stop(); if (!player.paused) sync(); });
  on("timeupdate", () => { if (running) sync(); });
  ac.addEventListener("statechange", () => { if (running) sync(); }, { signal: events.signal });
  sync();
  return { update, close: release };
};
