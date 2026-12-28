"use strict";

// Preserve each track's level until overlapping peaks would exceed -1 dBFS.
// Link left and right so a loud transient can't shift the stereo image.
// Use one render block of lookahead and a 50 ms recovery without makeup gain.
class StereoPeakGuard extends AudioWorkletProcessor {
  constructor() {
    super();
    this.previous = null;
    this.gain = 1;
    this.limit = 1;
  }
  process([input], [output]) {
    const frames = output[0].length;
    if (!this.previous || this.previous[0].length !== frames)
      this.previous = [new Float32Array(frames), new Float32Array(frames)];
    let peak = 0;
    for (const channel of input) {
      for (let i = 0; i < frames; i++) peak = Math.max(peak, Math.abs(channel[i]));
    }
    const next = peak > 0.891 ? 0.891 / peak : 1;
    const target = Math.min(this.limit, next, this.gain + frames / (sampleRate * 0.05));
    const step = (target - this.gain) / frames;
    for (let ch = 0; ch < output.length; ch++) {
      const prev = this.previous[ch];
      for (let i = 0; i < frames; i++) output[ch][i] = prev[i] * (this.gain + step * (i + 1));
      if (input[ch]) prev.set(input[ch]);
      else prev.fill(0);
    }
    this.gain = target;
    this.limit = next;
    return true;
  }
}
registerProcessor("stereo-peak-guard", StereoPeakGuard);
