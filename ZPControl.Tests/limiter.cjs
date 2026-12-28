const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

// Exercise the same worklet even when the headless test browser has no
// AudioWorklet support. A block corresponds to a single render callback.
let Guard;
vm.runInNewContext(fs.readFileSync(require.resolve("../ZPC-ui/limiter.js"), "utf8"), {
  sampleRate: 48000,
  AudioWorkletProcessor: class {},
  registerProcessor(name, processor) {
    assert.equal(name, "stereo-peak-guard");
    Guard = processor;
  },
});

test("The live mix leaves regular levels alone and limits overlapping peaks in stereo", () => {
  for (const frames of [64, 128, 256]) {
    const guard = new Guard();
    const block = (level) => [new Float32Array(frames).fill(level), new Float32Array(frames).fill(-level / 4)];
    function render(level) {
      const out = block(0);
      assert.equal(guard.process([block(level)], [out]), true);
      const [left, right] = out;
      for (let i = 0; i < frames; i++) {
        assert(Math.abs(left[i]) <= 0.891001);
        assert.equal(right[i] + left[i] / 4, 0, "Left and right must follow the same gain");
      }
      return left;
    }
    assert(render(0.25).every((v) => v === 0)); // One block of lookahead.
    assert(render(0.25).every((v) => v === 0.25));
    render(8);
    assert(render(-4).every((v) => Math.abs(v - 0.891) < 0.00001));
    assert(render(0.25).every((v) => v < 0));
    for (let t = 0; t < 48000 * 0.06; t += frames) render(0.25);
    assert(render(0.25).every((v) => v === 0.25), "The original level should return after a peak");
  }
});
