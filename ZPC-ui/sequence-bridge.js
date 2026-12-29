"use strict";

// Loaded before app.js. Resolve app state and helpers when called.
function applySequencePart(ctx, part, opts = {}) {
  if (!ctx?.info || !part) return;
  const byId = (id) => document.getElementById(id);
  const duration = Number(ctx.info.duration);
  const start = Number(part.start), end = Number(part.end);
  if (!(duration > 0) || !Number.isFinite(start) || !Number.isFinite(end)) return;
  const cleanStart = Math.max(0, Math.min(duration, start));
  const cleanEnd = Math.max(cleanStart, Math.min(duration, end));
  for (const [id, time] of [["trimIn", cleanStart], ["inRange", cleanStart],
    ["trimOut", cleanEnd], ["outRange", cleanEnd]]) {
    const input = byId(id);
    if (input) input.value = String(time);
  }

  const audio = new Set((Array.isArray(part.audio) ? part.audio : []).map(String));
  const volumes = part.volumes && typeof part.volumes === "object" ? part.volumes : {};
  for (const track of ctx.info.audio || []) {
    const id = String(track.index);
    const checkbox = byId("audio" + id), input = byId("volume" + id);
    if (checkbox) checkbox.checked = audio.has(id);
    if (input) {
      const level = Object.hasOwn(volumes, id) ? Number(volumes[id]) : 100;
      input.value = String(Math.max(0, Math.min(100, Number.isFinite(level) ? level : 100)));
    }
  }

  const video = byId("viewer");
  if (video instanceof HTMLVideoElement) {
    ctx.trimPlay = false;
    if (!opts.playback && !video.paused) video.pause();
    if (video.currentTime !== cleanStart) video.currentTime = cleanStart;
  }
  if (typeof edit !== "undefined" && edit === ctx) {
    if (typeof syncTrackLevels === "function") syncTrackLevels();
    if (video instanceof HTMLVideoElement && typeof showPlayhead === "function") showPlayhead(cleanStart);
  }
}

function sequenceBridge(ctx) {
  const byId = (id) => document.getElementById(id);
  const rootId = ctx.rootId || ctx.f?.id;
  const account = () => typeof cloudAccount === "function" ? cloudAccount() : "";
  const capturedAccount = account();
  const identities = ctx.sequenceIdentities ||= new Map();
  const initial = ctx.sequenceSources?.get?.(rootId);
  const previousRoot = identities.get(rootId) || {};
  const opened = typeof viewerSession !== "undefined" && viewerSession?.f?.cloud ? viewerSession.f : null;
  const rootFile = rootId === ctx.f?.id ? ctx.f : initial?.f || initial?.file;
  const rootCloudId = initial?.cloudId || previousRoot.cloudId ||
    (rootFile?.cloud ? rootFile.id : rootFile?.temporary && opened ? opened.id : "");
  const rootAccount = initial?.account || previousRoot.account || (rootCloudId ? capturedAccount : "");
  // Root key is captured once; switching pieces changes ctx.cloudEditKey.
  const rootCloudKey = initial?.cloudKey ?? previousRoot.cloudKey ??
    (rootId === ctx.f?.id ? ctx.cloudEditKey || "" : "");
  const generation = () => Number(ctx.sequenceOperation) || 0;
  const active = () => typeof edit === "undefined" || edit === ctx;
  const current = (token = generation()) => active() && token === generation() &&
    (typeof modalName === "undefined" || modalName === "editor") && !!byId("modal")?.open;
  const stale = () => Object.assign(Error("Canceled"), { stale: true });
  const accountCurrent = (expected) => typeof S !== "undefined" && !!S?.user && expected === account();
  const assertCurrent = (token, expectedAccount) => {
    if (!current(token) || (expectedAccount !== undefined && !accountCurrent(expectedAccount))) throw stale();
  };
  const fileKind = (file) => typeof kind === "function" ? kind(file) : file?.type?.split("/")[0] || "other";
  const partsOf = () => Array.isArray(ctx.sequenceState) ? ctx.sequenceState : ctx.sequenceState?.parts || [];
  const cached = (id) => ctx.sequenceSources?.get?.(id);
  const cloudIdentity = (entry) => entry?.cloudId ||
    ((entry?.f || entry?.file)?.cloud ? (entry.f || entry.file).id : "");
  const rememberKey = (key) => {
    if (!key) return;
    if (typeof cloudEditKeys !== "undefined") cloudEditKeys.add(key);
    (ctx.sequenceCloudKeys ||= new Set()).add(key);
  };
  const closeKey = (key) => {
    if (!key) return;
    ctx.sequenceCloudKeys?.delete(key);
    if (typeof closeCloudEdit === "function") closeCloudEdit(key);
    else if (typeof cloudEditKeys !== "undefined") cloudEditKeys.delete(key);
  };

  function normalize(entry) {
    if (!entry?.id || !(entry.f || entry.file)) return null;
    const file = entry.f || entry.file;
    const isRoot = entry.id === rootId;
    const previous = identities.get(entry.id) || {};
    entry.f = file;
    delete entry.file;
    entry.cloudKey = entry.cloudKey || previous.cloudKey || (isRoot ? rootCloudKey : "");
    entry.cloudId = entry.cloudId || (file.cloud ? file.id : "") ||
      previous.cloudId || (isRoot ? rootCloudId : "");
    entry.account = entry.account || previous.account ||
      (isRoot ? rootAccount : entry.cloudKey ? capturedAccount : "");
    identities.set(entry.id, {
      cloudKey: entry.cloudKey, cloudId: entry.cloudId, account: entry.account,
    });
    return entry;
  }
  function register(entry) {
    const normalized = normalize(entry);
    if (!normalized) return null;
    (ctx.sequenceSources ||= new Map()).set(normalized.id, normalized);
    rememberKey(normalized.cloudKey);
    return normalized;
  }
  function source(id) {
    const entry = cached(id);
    if (entry) return normalize(entry);
    if (id !== ctx.f?.id || !ctx.info) return null;
    const file = ctx.f;
    return register({
      id, f: file, info: ctx.info,
      cloudKey: id === rootId ? rootCloudKey : ctx.cloudEditKey || "",
      cloudId: id === rootId ? rootCloudId : file.cloud ? file.id : "",
      account: id === rootId ? rootAccount : file.cloud ? account() : "",
    });
  }
  function findCloud(id, expectedAccount) {
    for (const entry of ctx.sequenceSources?.values?.() || []) {
      const normalized = normalize(entry);
      if (normalized && cloudIdentity(normalized) === id && normalized.account === expectedAccount) return normalized;
    }
    return null;
  }
  function mixFor(info) {
    const audio = (info?.audio || []).map((track) => track.index);
    const volumes = {};
    for (const id of audio) volumes[id] = 100;
    return { audio, volumes };
  }
  function value(id) {
    const input = byId(id);
    if (!input || input.value === "") return NaN;
    return Number.isFinite(input.valueAsNumber) ? input.valueAsNumber : Number(input.value);
  }
  function currentPart() {
    if (!ctx.info || (ctx.activeId && ctx.activeId !== ctx.f?.id)) return null;
    const start = value("trimIn"), end = value("trimOut");
    if (!Number.isFinite(start) || !Number.isFinite(end)) return null;
    let mix;
    if (active() && typeof audioMix === "function") mix = audioMix();
    else {
      const selected = [], volumes = {};
      for (const track of ctx.info.audio || []) {
        const id = String(track.index);
        if (!byId("audio" + id)?.checked) continue;
        selected.push(track.index);
        volumes[id] = value("volume" + id);
      }
      mix = { audio: selected, volumes };
    }
    const selected = Array.isArray(mix?.audio) ? mix.audio : [];
    const volumes = {};
    for (const id of selected) {
      const key = String(id);
      volumes[key] = Object.hasOwn(mix.volumes || {}, key) ? mix.volumes[key] : value("volume" + key);
    }
    return { id: ctx.activeId || ctx.f.id, start, end, audio: [...selected], volumes };
  }

  const pendingSources = new Map();
  const prepareSource = async (file, token, expectedAccount) => {
    const key = (file.cloud ? expectedAccount + "\0" : "local\0") + file.id;
    const pending = pendingSources.get(key);
    if (pending && pending.token === token) return pending.promise;
    const request = file.cloud ? prepareCloud(file, token, expectedAccount) : prepareLocal(file, token);
    const record = { token, promise: request };
    pendingSources.set(key, record);
    try {
      return await request;
    } finally {
      if (pendingSources.get(key) === record) pendingSources.delete(key);
    }
  };
  const prepareLocal = async (file, token) => {
    const entry = source(file.id) || cached(file.id);
    if (entry) {
      assertCurrent(token);
      return entry;
    }
    const info = await call("probe", file.id);
    assertCurrent(token);
    if (!(info?.duration > 0)) throw Error("Duration unavailable.");
    const registered = register({ id: file.id, f: file, info, cloudKey: "", cloudId: "", account: "" });
    assertCurrent(token);
    return registered;
  };
  const prepareCloud = async (file, token, expectedAccount) => {
    let ownedKey = "", entry;
    try {
      entry = findCloud(file.id, expectedAccount);
      if (!entry) {
        const key = newCloudEditKey();
        ownedKey = key;
        rememberKey(key);
        const temporary = await call("editCloud", { id: file.id, key });
        assertCurrent(token, expectedAccount);
        if (!temporary?.temporary || temporary.cloud || typeof temporary.id !== "string" ||
            !temporary.id.startsWith("edit-") || fileKind(temporary) !== "video")
          throw Error("Couldn’t prepare this clip for editing.");
        const info = await call("probe", temporary.id);
        assertCurrent(token, expectedAccount);
        if (!(info?.duration > 0)) throw Error("Duration unavailable.");
        entry = register({
          id: temporary.id, f: temporary, info, cloudKey: key,
          cloudId: file.id, account: expectedAccount,
        });
      }
      assertCurrent(token, expectedAccount);
      ownedKey = "";
      return entry;
    } catch (error) {
      if (ownedKey && ctx.cloudEditKey !== ownedKey) {
        const used = partsOf().some((part) => part.id === entry?.id);
        if (entry && cached(entry.id) === entry && !used) ctx.sequenceSources.delete(entry.id);
        const shared = [...(ctx.sequenceSources?.values?.() || [])]
          .some((item) => item.cloudKey === ownedKey);
        if (!used && !shared) closeKey(ownedKey);
      }
      throw error;
    }
  };

  // Each transition owns an internal serial without changing sequenceOperation:
  // editor() requires the exact token supplied by sequence-editor.js.
  let transitionSerial = 0;
  let transitioning = false;
  let refreshing = false;
  const selectPart = async (index, opts = {}) => {
    const parts = partsOf();
    const part = opts.part || parts[index] || parts[ctx.sequenceState?.index];
    if (!part || !Number.isInteger(index) || index < 0 || index >= parts.length) return false;
    const internal = opts.insert || opts.playback || opts.history || opts.restore || opts.split || opts.remove || opts.move;
    if (!current() || ctx.busy || ctx.queueBusy || transitioning ||
        (ctx.sequenceUI?.busy && !internal)) return null;
    // transition() obtains its token from operation(); playback and history
    // call open/select directly and therefore need a fresh token here.
    const token = opts.generation === undefined ? ++ctx.sequenceOperation : opts.generation;
    if (!current(token)) return null;
    const serial = ++transitionSerial;
    const ui = ctx.sequenceUI;
    const previousMutation = ui?.mutating;
    transitioning = true;
    if (ui) ui.mutating = true;
    try {
      const entry = source(part.id);
      if (!entry?.f || !entry.info) return false;
      if (entry.cloudKey) assertCurrent(token, entry.account);
      assertCurrent(token);
      if (part.id === ctx.f?.id) {
        applySequencePart(ctx, part, opts);
        if (active() && typeof updateHistoryButtons === "function") updateHistoryButtons(ctx);
        return true;
      }
      // playIndex() applies opts.offset with seek() after editor() mounts.
      // Keeping part.start unchanged prevents the offset becoming a new trim.
      const loaded = await editor(entry.f, ctx.compress, entry.cloudKey || "", {
        context: ctx, operation: token, info: entry.info, part, playback: opts.playback,
      });
      if (!current(token) || serial !== transitionSerial) return null;
      return loaded === undefined ? true : loaded;
    } catch (error) {
      if (!current(token) || serial !== transitionSerial) return null;
      throw error;
    } finally {
      if (serial === transitionSerial) {
        transitioning = false;
        if (ctx.sequenceUI === ui && ui) ui.mutating = previousMutation;
        if (current(token)) bridge.refresh();
      }
    }
  };

  let cloudSearch = null;
  const bridge = {
    part() {
      return transitioning ? null : currentPart();
    },
    info(id) {
      return cached(id)?.info || (id === ctx.f?.id ? ctx.info : undefined);
    },
    source,
    register,
    rootId: () => rootId,
    options() {
      if (!active() || typeof editOptions !== "function") return {};
      try {
        const options = editOptions();
        return {
          encoder: options.encoder, height: options.height, fps: options.fps,
          size: options.size, kbps: options.kbps,
        };
      } catch {
        return {};
      }
    },
    settings(next) {
      if (!arguments.length) return typeof editorSettings === "function" ? editorSettings() : {};
      if (next && typeof next === "object" && typeof applyHistorySettings === "function")
        applyHistorySettings(next);
    },
    origin() {
      if (!ctx.f || !ctx.info) return null;
      const part = currentPart();
      const currentSource = source(ctx.f.id);
      const start = part?.start ?? value("trimIn"), end = part?.end ?? value("trimOut");
      const mix = part || mixFor(ctx.info);
      return {
        id: ctx.f.id,
        start: Number.isFinite(start) ? start : 0,
        end: Number.isFinite(end) ? end : ctx.info.duration,
        audio: [...mix.audio],
        volumes: { ...mix.volumes },
        cloudKey: currentSource?.cloudKey || "",
        cloudId: currentSource?.cloudId || "",
        account: currentSource?.account || "",
        settings: bridge.settings(),
      };
    },
    async restoreOrigin(origin) {
      const id = origin?.id || origin?.f?.id || origin?.file?.id;
      if (!id || !current()) return false;
      const serial = ++transitionSerial;
      const ui = ctx.sequenceUI;
      const previousMutation = ui?.mutating;
      transitioning = true;
      if (ui) ui.mutating = true;
      let token = generation();
      try {
        let entry = source(id);
        if (!entry && origin?.f && origin?.info) {
          entry = register({
            id, f: origin.f, info: origin.info, cloudKey: origin.cloudKey || "",
            cloudId: origin.cloudId || "", account: origin.account || "",
          });
        }
        const info = entry?.info || origin?.info;
        const file = entry?.f || entry?.file || origin?.f;
        if (!file || !(info?.duration > 0)) return false;
        if (entry?.cloudKey && !accountCurrent(entry.account || origin.account)) return false;
        const fallback = mixFor(info);
        const part = {
          id, start: Number(origin.start), end: Number(origin.end),
          audio: [...(origin.audio || fallback.audio)],
          volumes: { ...(origin.volumes || fallback.volumes) },
        };
        if (!Number.isFinite(part.start) || !Number.isFinite(part.end)) return false;
        token = ++ctx.sequenceOperation;
        if (!current(token) || serial !== transitionSerial) return false;
        if (id !== ctx.f?.id) {
          const loaded = await editor(file, ctx.compress, entry?.cloudKey || "", {
            context: ctx, operation: token, info, part,
          });
          if (!current(token) || serial !== transitionSerial || loaded === false) return false;
        } else {
          ctx.activeId = id;
          applySequencePart(ctx, part);
        }
        if (!current(token) || serial !== transitionSerial) return false;
        if (origin.settings && typeof applyHistorySettings === "function") applyHistorySettings(origin.settings);
        if (active()) {
          if (typeof syncTrackLevels === "function") syncTrackLevels();
          if (typeof estimate === "function") estimate();
        }
        return true;
      } catch (error) {
        if (!current(token) || serial !== transitionSerial) return false;
        throw error;
      } finally {
        if (serial === transitionSerial) {
          transitioning = false;
          if (ctx.sequenceUI === ui && ui) ui.mutating = previousMutation;
        }
      }
    },
    local() {
      const records = typeof S !== "undefined" && Array.isArray(S?.library) ? S.library : [];
      const files = new Map(records.map((file) => [file.id, file]));
      for (const entry of ctx.sequenceSources?.values?.() || []) {
        const file = entry.f || entry.file;
        if (file && !file.cloud && !file.temporary) files.set(file.id, file);
      }
      if (ctx.f && !ctx.f.cloud && !ctx.f.temporary) files.set(ctx.f.id, ctx.f);
      return [...files.values()].filter((file) => !file.cloud && !file.temporary && fileKind(file) === "video");
    },
    get cloud() {
      if (typeof S === "undefined" || !S?.user) return null;
      const expectedAccount = account();
      if (cloudSearch?.account === expectedAccount) return cloudSearch.callback;
      let serial = 0, fallbackKey = "";
      const callback = async (page, search = "") => {
        const request = ++serial;
        const token = generation();
        if (!accountCurrent(expectedAccount)) throw stale();
        const requestedPage = Math.max(1, Math.floor(Number(page) || 1));
        const query = String(search || "").trim();
        const lookup = (field) => call("cloud", { page: requestedPage, search: query, field, favorite: false });
        const key = JSON.stringify([query, false]);
        const videos = (result) => ({
          ...result,
          items: (Array.isArray(result?.items) ? result.items : []).filter((file) => fileKind(file) === "video"),
        });
        if (requestedPage > 1 && query && fallbackKey === key) {
          const result = await lookup("name");
          if (request !== serial) throw stale();
          assertCurrent(token, expectedAccount);
          return videos(result);
        }
        let result = await lookup("originalName");
        if (request !== serial) throw stale();
        assertCurrent(token, expectedAccount);
        fallbackKey = "";
        if (requestedPage === 1 && query && (!Array.isArray(result?.items) || !result.items.length)) {
          result = await lookup("name");
          if (request !== serial) throw stale();
          assertCurrent(token, expectedAccount);
          fallbackKey = key;
        }
        return videos(result);
      };
      cloudSearch = { account: expectedAccount, callback };
      return callback;
    },
    thumb(file) {
      if (!file || fileKind(file) !== "video" || file.limited) return "";
      if (file.cloud) return file.thumb ? "/media/cover/" + encodeURIComponent(file.id) : "";
      return file.temporary ? "" : "/media/thumb/" + encodeURIComponent(file.id);
    },
    async prepare(file) {
      if (!file || fileKind(file) !== "video" || file.temporary) throw Error("Choose a video.");
      const token = generation(), expectedAccount = file.cloud ? account() : undefined;
      assertCurrent(token, expectedAccount);
      try {
        const entry = await prepareSource(file, token, expectedAccount);
        const mix = mixFor(entry.info);
        return {
          part: { id: entry.id, start: 0, end: entry.info.duration, ...mix },
          info: entry.info, source: entry, generation: token,
        };
      } catch (error) {
        if (!current(token) || (expectedAccount !== undefined && !accountCurrent(expectedAccount))) throw stale();
        throw error;
      }
    },
    discard(entry) {
      if (!entry?.id) return;
      const parts = partsOf();
      if (ctx.f?.id === entry.id || parts.some((part) => part.id === entry.id)) return;
      if (cached(entry.id) === entry) ctx.sequenceSources.delete(entry.id);
      if (!entry.cloudKey || ctx.cloudEditKey === entry.cloudKey) return;
      const inUse = [...(ctx.sequenceSources?.values?.() || [])].some((item) => item.cloudKey === entry.cloudKey) ||
        parts.some((part) => source(part.id)?.cloudKey === entry.cloudKey);
      if (!inUse) closeKey(entry.cloudKey);
    },
    select: selectPart,
    open: selectPart,
    selected() {},
    operation: () => ++ctx.sequenceOperation,
    current,
    playhead: () => byId("viewer")?.currentTime,
    video: () => {
      const video = byId("viewer");
      return video instanceof HTMLVideoElement ? video : null;
    },
    seek(time, part, opts = {}) {
      const video = bridge.video(), next = Number(time);
      if (!video || !Number.isFinite(next)) return;
      const start = Number(part?.start), end = Number(part?.end);
      const clean = Math.max(Number.isFinite(start) ? start : 0,
        Math.min(Number.isFinite(end) ? end : next, next));
      ctx.trimPlay = false;
      if (!opts.updateOnly) video.pause();
      if (video.currentTime !== clean) video.currentTime = clean;
      if (active() && typeof showPlayhead === "function") showPlayhead(clean);
    },
    stopPlayback() {
      ctx.trimPlay = false;
      const video = bridge.video();
      if (video && !video.paused) video.pause();
    },
    refresh() {
      if (!active() || !ctx.info || !current() || transitioning || refreshing ||
          ctx.busy || ctx.queueBusy || ctx.sequenceUI?.busy || ctx.sequenceUI?.mutating) return;
      if (typeof updateHistoryButtons === "function") updateHistoryButtons(ctx);
      if (typeof estimate !== "function") return;
      refreshing = true;
      try {
        estimate();
      } finally {
        refreshing = false;
      }
    },
    error(error) {
      if (error?.stale) return;
      if (active() && byId("editError")) byId("editError").textContent = error?.message || String(error);
      else if (typeof report === "function") report(error);
    },
    busy: () => !!(ctx.busy || ctx.queueBusy || ctx.sequenceUI?.busy || transitioning || !active()),
    begin(before) {
      if (typeof historyTransaction !== "function") return null;
      const transaction = historyTransaction(ctx);
      // ensure() may have changed historyMode and created the first piece after
      // the caller captured this checkpoint. Keep the actual pre-edit state.
      if (transaction && before !== undefined) transaction.before = before;
      return transaction;
    },
    commit(transaction) {
      if (transaction && typeof commitHistory === "function") commitHistory(transaction);
    },
    cancel(transaction, before) {
      if (!transaction) return;
      const target = transaction.ctx || ctx;
      const mode = transaction.mode || (typeof historyMode === "function" ? historyMode(target) : "sequence");
      const bucket = target.history?.[mode];
      if (bucket) bucket.current = before === undefined ? transaction.before : before;
      if (active() && typeof updateHistoryButtons === "function") updateHistoryButtons(target);
    },
  };
  return bridge;
}
