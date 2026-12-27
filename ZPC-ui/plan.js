// Mirrors the Rust export plan for instant feedback. Sizes are binary MiB.
(function (env) {
  const MB = 1048576;
  const presets = {
    original: { label: "Original", height: 0, fps: 0, size: 0 },
    high: { label: "High quality", height: 1440, fps: 60, size: 0 },
    balanced: { label: "Balanced", height: 1080, fps: 60, size: 95 },
    compact: { label: "Compact", height: 720, fps: 60, size: 50 },
    discord: { label: "Discord", height: 1080, fps: 60, size: 95 },
    custom: { label: "Custom", height: 1080, fps: 60, size: 95 },
  };
  const bound = (x, min, max, d) => (Number.isFinite(+x) ? Math.min(max, Math.max(min, +x)) : d);
  function plan(info, opt = {}) {
    const p = opt.preset === undefined ? "original" : opt.preset;
    if (!Object.hasOwn(presets, p)) throw Error("Choose a compression preset.");
    const cfg = presets[p];
    if (!info?.duration || !info.width || !info.height)
      throw Error("Cannot read the duration or picture of this video.");
    const start = bound(opt.start, 0, info.duration, 0),
      end = bound(opt.end, 0, info.duration, info.duration);
    const length = end - start;
    if (length < 0.05) throw Error("Choose an end after the start.");
    const selected = info.audio
      .filter((a) => opt.audio == null || (Array.isArray(opt.audio) && opt.audio.includes(a.index)))
      .map((a) => a.index);
    if (opt.audio != null && (!Array.isArray(opt.audio) || selected.length !== opt.audio.length))
      throw Error("The audio tracks changed. Reopen this clip.");
    const volumes = opt.volumes === undefined ? {} : opt.volumes;
    const ids = new Set(selected.map(String));
    if (
      !volumes ||
      typeof volumes !== "object" ||
      Array.isArray(volumes) ||
      Object.entries(volumes).some(
        ([id, level]) => !ids.has(id) || !Number.isInteger(level) || level < 0 || level > 100,
      )
    )
      throw Error("Choose a volume from 0 to 100 for each selected audio track.");
    const level = (id) => (Object.hasOwn(volumes, id) ? volumes[id] : 100);
    const tracks = selected.filter((id) => level(id) > 0);
    const unity = tracks.every((id) => level(id) === 100);
    const trimmed = start > 0.001 || end < info.duration - 0.001;
    const custom = p === "custom";
    const target = custom ? bound(opt.size, 1, 16384, 95) : cfg.size;
    const fps = Math.min(
      info.fps || 60,
      custom ? bound(opt.fps, 10, 144, 60) : cfg.fps || info.fps || 60,
    );
    const audioKbps = !tracks.length ? 0 : p === "original" ? 256 : 160;
    const available = Math.floor((target * MB * 8 * 0.965) / length / 1000) - audioKbps;
    let height = custom ? bound(opt.height, 144, 4320, 1080) : cfg.height || info.height;
    if (p === "discord")
      height = available >= 5200 ? 1080 : available >= 2350 ? 720 : available >= 1050 ? 480 : 360;
    const scale = Math.min(1, height / Math.min(info.width, info.height));
    const even = (x) => 2 * Math.max(1, Math.floor(x / 2));
    const w = even(info.width * scale),
      h = even(info.height * scale);
    const cap = custom
      ? bound(opt.kbps, 100, 150000, 15000)
      : p === "original"
        ? Math.min(0xffffffff, Math.max(1000, Math.floor((info.size * 8) / info.duration / 1000)))
        : Math.round(
            Math.max(1000, (w * h * Math.min(90, fps) * (p === "high" ? 0.17 : 0.128)) / 1000),
          );
    const kbps = target ? Math.min(cap, available) : cap;
    const fits = !target || info.size <= target * MB;
    const keepVideo =
      !opt.force &&
      info.video === "h264" &&
      !trimmed &&
      fits &&
      info.width === w &&
      info.height === h &&
      fps >= (info.fps || 0) - 0.02 &&
      (!custom || (info.size * 8) / length / 1000 <= cap);
    const untouched = !trimmed && tracks.length === info.audio.length && unity;
    const copy =
      untouched &&
      !opt.force &&
      (p === "original" ||
        (keepVideo &&
          info.mp4 &&
          info.audio.length <= 1 &&
          info.audio.every((a) => a.codec === "aac")));
    const keepAudio =
      p === "original" &&
      !trimmed &&
      !opt.force &&
      unity &&
      tracks.length === 1 &&
      info.audio.some((a) => a.index === tracks[0] && a.codec === "aac");
    if (!copy && kbps < 180)
      throw Error("The target is too small. Shorten this clip or choose a larger size.");
    const videoBytes = info.video_bps
      ? (info.video_bps * length) / 8
      : Math.max(info.size * 0.65, info.size - (length * 160000 * info.audio.length) / 8);
    const estimate = copy
      ? info.size
      : Math.floor(
          ((keepVideo ? videoBytes : (kbps * 1000 * length) / 8) +
            (audioKbps * 1000 * length) / 8) *
            1.012,
        );
    return {
      start,
      end,
      length,
      tracks,
      trimmed,
      copy,
      keepVideo,
      keepAudio,
      audioKbps,
      w,
      h,
      fps,
      target,
      kbps,
      estimate,
      preset: p,
    };
  }
  function highlightRanges(bookmarks, duration) {
    if (!Array.isArray(bookmarks) || !Number.isFinite(duration) || duration < 0.1) return [];
    const valid = bookmarks.filter((t) => Number.isFinite(t) && t >= 0 && t <= duration);
    const marks = [...new Set(valid)].sort((a, b) => a - b).slice(0, 200);
    const midpoint = (a, b) => Math.min(b, Math.max(a, Math.round((a + b) * 50) / 100));
    return marks.map((mark, i) => {
      // Round the outer limits inward to the trim controls' centisecond step.
      const tick = Math.round(mark * 100);
      const time = tick / 100 === mark ? tick : mark * 100;
      let start = Math.max(0, (Math.ceil(time) - 1000) / 100);
      let end = Math.min(duration, (Math.floor(time) + 500) / 100);
      const prev = marks[i - 1],
        next = marks[i + 1];
      if (i > 0 && mark - prev < 15) start = Math.max(start, midpoint(prev, mark));
      if (i + 1 < marks.length && next - mark < 15) end = Math.min(end, midpoint(mark, next));

      // A dense cluster may need overlapping cuts to keep every mark editable.
      if (end - start < 0.1) {
        const from = Math.max(0, tick - 5);
        start = Math.min(duration - 0.1, from / 100);
        end = Math.min(duration, (from + 10) / 100);
      }
      return { mark, start, end };
    });
  }
  env.ZipPlan = { presets, plan, MB, highlightRanges };
})(typeof module !== "undefined" ? module.exports : window);
