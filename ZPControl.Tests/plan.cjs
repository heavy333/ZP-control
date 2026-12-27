const test = require("node:test");
const assert = require("node:assert/strict");
const {
  ZipPlan: { plan, MB, presets, highlightRanges },
} = require("../ZPC-ui/plan.js");
const clip = {
  width: 1920,
  height: 1080,
  duration: 20,
  size: 40 * MB,
  video: "h264",
  fps: 60,
  mp4: true,
  video_bps: 16000000,
  audio: [{ index: 1, codec: "aac", channels: 2 }],
};
test("Compatible media is left unchanged when it fits", () => {
  for (const key of ["original", "balanced", "discord", "high"]) {
    const p = plan(clip, { preset: key });
    assert(p.copy);
    assert.equal(p.estimate, clip.size);
  }
  assert.equal(plan(clip, { preset: "balanced", force: true }).keepVideo, false);
  const smaller = plan(clip, { preset: "compact" });
  assert(!smaller.copy && !smaller.keepVideo);
  assert.deepEqual([smaller.w, smaller.h, smaller.target], [1280, 720, 50]);
});
test("Discord preset shifts resolution for longer clips", () => {
  for (const [duration, height] of [
    [30, 1080],
    [180, 720],
    [450, 480],
    [900, 360],
  ]) {
    const p = plan({ ...clip, duration, size: 1500 * MB }, { preset: "discord" });
    assert.equal(p.h, height);
    assert(p.estimate <= 95 * MB);
  }
  assert.throws(() => plan({ ...clip, duration: 900 }, { preset: "custom", size: 1 }));
  assert.throws(() => plan(clip, { preset: "custom", start: 8, end: 3 }));
});
test("Audio-only edits keep the encoded picture and estimate the copied bytes", () => {
  const multi = { ...clip, audio: [...clip.audio, { index: 3, codec: "aac" }] };
  const p = plan(multi, { preset: "balanced" });
  assert(!p.copy && p.keepVideo);
  assert.equal(p.estimate, 40884800);
  assert.deepEqual(p.tracks, [1, 3]);
  const muted = plan(multi, { preset: "original", audio: [] });
  assert(!muted.copy && muted.keepVideo);
  assert.deepEqual(muted.tracks, []);
  const trim = plan(multi, { preset: "balanced", start: 1, end: 9, audio: [3] });
  assert(!trim.copy && !trim.keepVideo);
  assert.equal(trim.length, 8);
  assert.deepEqual(trim.tracks, [3]);
});
test("Original audio levels use source stream IDs and only copy untouched streams", () => {
  const multi = { ...clip, audio: [...clip.audio, { index: 7, codec: "aac" }] };
  assert(plan(multi).copy);
  assert(plan(multi, { audio: [7, 1], volumes: { 7: 100 } }).copy);
  const mix = plan(multi, { audio: [7, 1], volumes: { 7: 25 } });
  assert.deepEqual(mix.tracks, [1, 7]);
  assert(!mix.copy && mix.keepVideo && !mix.keepAudio);
  assert.equal(mix.audioKbps, 256);
  const single = plan(multi, { volumes: { 1: 0 } });
  assert.deepEqual(single.tracks, [7]);
  assert(!single.copy && single.keepVideo && single.keepAudio);
  const quiet = plan(clip, { volumes: { 1: 1 } });
  assert(!quiet.copy && quiet.keepVideo && !quiet.keepAudio);
  const muted = plan(multi, { volumes: { 1: 0, 7: 0 } });
  assert.deepEqual(muted.tracks, []);
  assert(!muted.copy && muted.keepVideo && !muted.audioKbps);
  assert.equal(muted.estimate, plan(multi, { audio: [] }).estimate);
  const compressed = plan(clip, { preset: "custom", size: 12, volumes: { 1: 50 } });
  assert(!compressed.copy && !compressed.keepVideo && !compressed.keepAudio);
  assert(compressed.estimate <= 12 * MB);
});
test("Invalid levels, stale IDs, and duplicate selections fail before sending an edit", () => {
  for (const level of [null, true, "10", -1, 101, 2.5, Infinity, NaN])
    assert.throws(() => plan(clip, { volumes: { 1: level } }), /volume/);
  for (const volumes of [null, [], 25, { 3: 50 }, { "01": 20 }])
    assert.throws(() => plan(clip, { volumes }), /volume/);
  assert.throws(() => plan(clip, { audio: [], volumes: { 1: 25 } }), /volume/);
  for (const audio of [[1, 1], [2], ["1"], 1])
    assert.throws(() => plan(clip, { audio }), /tracks/);
});
test("Default trims and highlights retain 4K 120 fps with no size target", () => {
  const source = { ...clip, width: 3840, height: 2160, fps: 120, size: 1600 * MB };
  for (const cut of [{ start: 5, end: 15 }, ...highlightRanges([12], source.duration)]) {
    const p = plan(source, { ...cut, volumes: { 1: 80 } });
    assert.deepEqual([p.preset, p.target, p.w, p.h, p.fps], ["original", 0, 3840, 2160, 120]);
    assert(!p.copy && !p.keepVideo && !p.keepAudio);
    assert(p.estimate > 95 * MB);
  }
});
test("Portrait media keeps its aspect ratio and source frame rate", () => {
  for (const key of Object.keys(presets)) {
    const p = plan({ ...clip, width: 540, height: 960, fps: 24, video: "hevc" }, { preset: key });
    assert.equal(p.w, 540);
    assert.equal(p.h, 960);
    assert.equal(p.fps, 24);
  }
  const p = plan(
    { ...clip, width: 2160, height: 3840 },
    { preset: "custom", height: 720, fps: 30 },
  );
  assert.equal(p.w, 720);
  assert.equal(p.h, 1280);
  assert.equal(p.fps, 30);
});
test("A highlight includes up to ten seconds before and five after its bookmark", () => {
  assert.deepEqual(highlightRanges([12], 20), [{ mark: 12, start: 2, end: 17 }]);
  assert.deepEqual(highlightRanges([0, 20], 20), [
    { mark: 0, start: 0, end: 5 },
    { mark: 20, start: 10, end: 20 },
  ]);
});
test("Highlights split overlaps at midpoints without extending either window", () => {
  assert.deepEqual(highlightRanges([7, 2, 4], 8), [
    { mark: 2, start: 0, end: 3 },
    { mark: 4, start: 3, end: 5.5 },
    { mark: 7, start: 5.5, end: 8 },
  ]);
  assert.deepEqual(highlightRanges([10, 22, 37, 65], 80), [
    { mark: 10, start: 0, end: 15 },
    { mark: 22, start: 16, end: 27 },
    { mark: 37, start: 27, end: 42 },
    { mark: 65, start: 55, end: 70 },
  ]);
});
test("Highlights ignore invalid data and return independent, editable cuts", () => {
  for (const bad of [null, undefined, {}, "2", 2]) assert.deepEqual(highlightRanges(bad, 4), []);
  for (const bad of [NaN, Infinity, -1, 0, 0.099, "4", null, undefined])
    assert.deepEqual(highlightRanges([0], bad), []);
  const marks = Object.freeze([3, "2", false, null, NaN, -1, Infinity, 4.001, 3, 1]);
  const cuts = highlightRanges(marks, 4);
  assert.deepEqual(cuts, [
    { mark: 1, start: 0, end: 2 },
    { mark: 3, start: 2, end: 4 },
  ]);
  cuts[0].end = 1.5;
  assert.equal(cuts[1].start, 2);
  assert.equal(highlightRanges(marks, 4)[0].end, 2);
});
test("Highlights preserve native bookmark precision and keep nearby marks inside each cut", () => {
  assert.deepEqual(highlightRanges([12.34567], 20), [{ mark: 12.34567, start: 2.35, end: 17.34 }]);
  for (const duration of [0.1, 0.101, 2.12345]) {
    const marks = [0, 0.001, 0.002, duration - 0.001, duration];
    const cuts = highlightRanges(marks, duration);
    assert.deepEqual(cuts.map((cut) => cut.mark), marks);
    for (const { mark, start, end } of cuts) {
      assert(start >= 0 && start <= mark && mark <= end && end <= duration);
      assert(end - start >= 0.1 - 1e-12);
    }
  }
});
test("Only the earliest 200 unique valid bookmarks determine the ranges", () => {
  const marks = Array.from({ length: 205 }, (_, i) => 204 - i);
  const cuts = highlightRanges([NaN, 0, ...marks, 0], 300);
  assert.equal(cuts.length, 200);
  assert.equal(cuts[0].mark, 0);
  assert.deepEqual(cuts.at(-1), { mark: 199, start: 198.5, end: 204 });
});
