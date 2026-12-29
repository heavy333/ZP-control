// The native test sends the same unamplified 48 kHz stereo samples used by capture.
// Keep the sample only for the lifetime of this device selection.
window.ZipMic = (() => {
  "use strict";
  let panel;

  function markup(volume) {
    const value = Number.isInteger(volume) && volume >= 0 && volume <= 200 ? volume : 100;
    return `<div id="micPanel">
      <div class="micRow">
        <label for="micVolume">Microphone volume</label>
        <output for="micVolume" id="micVolumeValue">${value}%</output>
        <button type="button" class="plain small" id="micReset" aria-label="Reset microphone volume">Reset</button>
      </div>
      <input id="micVolume" type="range" min="0" max="200" value="${value}" aria-valuetext="${value}%">
      <div class="micRow">
        <button type="button" id="micTest" class="small secondary">Test mic</button>
        <button type="button" id="micPlay" class="small secondary" hidden>Play test</button>
        <span id="micClip" hidden>Clipping</span>
        <span id="micReading"></span>
      </div>
      <div id="micMeter" role="meter" aria-label="Microphone peak" aria-valuemin="-60" aria-valuemax="0" hidden>
        <div id="micMeterFill"></div>
      </div>
      <small id="micStatus" role="status"></small>
    </div>`;
  }

  function decode({ pcm, channels, rate }) {
    if (channels !== 2 || rate !== 48000 || typeof pcm !== "string" || pcm.length !== 1280000)
      throw Error("Incomplete microphone sample. Try again.");
    const bytes = Uint8Array.from(atob(pcm), c => c.charCodeAt(0));
    const data = new DataView(bytes.buffer);
    const audio = new AudioBuffer({ numberOfChannels: channels, length: 5 * rate, sampleRate: rate });
    for (let channel = 0; channel < channels; channel++) {
      const samples = audio.getChannelData(channel);
      for (let i = 0; i < samples.length; i++)
        samples[i] = data.getInt16(i * 4 + channel * 2, true) / 32768;
    }
    return audio;
  }

  function mount() {
    const root = document.getElementById("micPanel");
    if (panel?.root === root) return;
    dispose();
    if (!root) return;
    const controller = new AbortController();
    const on = (el, type, fn) => el.addEventListener(type, fn, { signal: controller.signal });
    const el = id => document.getElementById(id);
    const device = el("micDevice"), volume = el("micVolume"), test = el("micTest"), play = el("micPlay"),
      meter = el("micMeter"), fill = el("micMeterFill"), clip = el("micClip"), reading = el("micReading"),
      status = el("micStatus");
    let key = null, sample = null, playback = null, peak = 0, highest = 0;
    const scale = () => Number(volume.value) / 100;

    function updateMeter() {
      const value = (key ? peak : highest) * scale();
      const db = Math.max(-60, Math.min(0, 20 * Math.log10(value)));
      meter.hidden = !key && !sample;
      clip.hidden = highest * scale() < 1;
      meter.classList.toggle("clipping", !clip.hidden);
      fill.style.width = (db + 60) / 60 * 100 + "%";
      const label = db <= -60 ? "Quiet" : Math.round(db) + " dB";
      meter.setAttribute("aria-valuenow", db.toFixed(1));
      meter.setAttribute("aria-valuetext", label);
      reading.textContent = meter.hidden ? "5 seconds" : key || db <= -60 ? label : "Peak " + label;
      if (sample && !playback) status.textContent = highest === 0 ? "No sound detected. Check your input." : "";
    }

    function stopPlayback() {
      if (!playback) return;
      const { source, context } = playback;
      playback = null;
      source.onended = null;
      source.disconnect();
      context.close().catch(() => {});
      play.textContent = "Play test";
      updateMeter();
    }

    function discard() {
      const canceled = key;
      key = sample = null;
      peak = highest = 0;
      stopPlayback();
      play.hidden = true;
      test.textContent = "Test mic";
      status.textContent = "";
      updateMeter();
      if (canceled) call("cancelMicrophoneTest", { key: canceled }).catch(() => {});
    }

    async function record() {
      if (key) return discard();
      discard();
      const request = crypto.randomUUID();
      key = request;
      test.textContent = "Cancel";
      status.textContent = "Speak for 5 seconds.";
      updateMeter();
      try {
        const response = await call("testMicrophone", { key, device: device.value });
        if (key !== request) return;
        sample = decode(response);
        play.hidden = false;
      } catch (error) {
        if (key !== request) return;
        status.textContent = error.message || "Microphone test failed.";
        highest = 0;
      }
      key = null;
      test.textContent = "Test mic";
      updateMeter();
    }

    function listen() {
      if (playback) return stopPlayback();
      if (!sample) return;
      let context;
      try {
        context = new AudioContext();
        const source = context.createBufferSource(), gain = context.createGain();
        source.buffer = sample;
        gain.gain.value = scale();
        // Saturate at the same limits as the signed 16-bit recording.
        const limit = context.createWaveShaper();
        limit.curve = new Float32Array([-1, 1]);
        source.connect(gain);
        gain.connect(limit);
        limit.connect(context.destination);
        playback = { source, gain, context };
        source.onended = stopPlayback;
        play.textContent = "Stop";
        source.start();
      } catch (error) {
        if (playback) stopPlayback();
        else context?.close().catch(() => {});
        status.textContent = error.message || "Playback failed.";
      }
    }

    function level(event) {
      if (!key || key !== event?.key || !Number.isFinite(event.peak)) return;
      peak = Math.max(0, event.peak);
      highest = Math.max(highest, peak);
      updateMeter();
    }

    function updateVolume() {
      const label = volume.value + "%";
      el("micVolumeValue").value = label;
      volume.setAttribute("aria-valuetext", label);
      volume.style.setProperty("--gain", volume.value / volume.max * 100 + "%");
      if (playback) playback.gain.gain.value = scale();
      updateMeter();
    }
    on(volume, "input", updateVolume);
    on(el("micReset"), "click", () => {
      volume.value = "100";
      volume.dispatchEvent(new Event("input", { bubbles: true }));
    });
    on(test, "click", record);
    on(play, "click", listen);
    on(device, "change", discard);
    on(document, "visibilitychange", () => {
      if (document.hidden) discard();
    });
    panel = { root, controller, discard, level };
    updateVolume();
  }

  function dispose() {
    panel?.controller.abort();
    panel?.discard();
    panel = null;
  }

  return { markup, mount, dispose, level: event => panel?.level(event), discard: () => panel?.discard() };
})();
