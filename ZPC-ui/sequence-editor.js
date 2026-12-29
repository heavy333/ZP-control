"use strict";

/* Sequence editing and playback. App and bridge own media/history IPC. */
(() => {
  const MIN = 0.05;
  const SLACK = 1e-9;
  const MAX = 32;
  const clone = (value) => value == null ? value : JSON.parse(JSON.stringify(value));
  const seq = () => window.ZipSequence;
  const parts = (state) => Array.isArray(state) ? state : (state?.parts || []);
  const indexOf = (state) => Array.isArray(state) ? 0 :
    (state?.selected ?? state?.selectedIndex ?? state?.index ?? state?.active ?? 0);
  const host = (ctx) => ctx?.sequenceHost || {};
  const modal = () => document.querySelector("#modal");
  const panel = () => document.querySelector("#sequencePanel");
  const lifecycle = new WeakMap();
  const fmt = (seconds) => {
    const ticks = Math.max(0, Math.round((Number(seconds) || 0) * 100));
    return `${Math.floor(ticks / 6000)}:${String(Math.floor(ticks / 100) % 60).padStart(2, "0")}.${String(ticks % 100).padStart(2, "0")}`;
  };
  let serial = 0;

  function fail(message) { throw Error(message); }
  function api(name) {
    const value = seq();
    if (typeof value?.[name] !== "function")
      fail("Sequence editing is unavailable. Reload the editor scripts.");
    return value[name];
  }
  function stateOf(ctx) {
    let own = lifecycle.get(ctx);
    if (!own) {
      own = { playback: null, mutation: null, busy: false, ui: null, panel: null };
      lifecycle.set(ctx, own);
    }
    return own;
  }
  function playbackOf(ctx) {
    if (!ctx) return null;
    const own = stateOf(ctx);
    if (ctx.sequencePlayback && ctx.sequencePlayback !== own.playback) {
      const previous = own.playback || ctx.sequenceUI?.playback;
      if (previous && previous !== ctx.sequencePlayback) detachPlayback(ctx, previous);
      own.playback = ctx.sequencePlayback;
    }
    return own.playback || ctx.sequencePlayback || ctx.sequenceUI?.playback || null;
  }
  function busy(ctx) {
    const own = stateOf(ctx);
    return !!ctx?.sequenceUI?.busy || !!own.busy || !!host(ctx).busy?.();
  }
  function mutate(ctx, active) {
    const own = stateOf(ctx);
    if (own.ui && ctx.sequenceUI === own.ui) {
      own.ui.mutating = active;
      own.ui.transitioning = active;
    }
    if (ctx.sequenceUI) {
      ctx.sequenceUI.mutating = active;
      ctx.sequenceUI.transitioning = active;
    }
  }
  function invoke(ctx, name, ...args) {
    const before = ctx.sequenceState;
    const result = api(name)(before, ...args);
    if (result !== undefined) ctx.sequenceState = result;
    return ctx.sequenceState;
  }
  function validPart(part, info) {
    if (!part || typeof part.id !== "string" || !part.id ||
        !Number.isFinite(part.start) || !Number.isFinite(part.end) ||
        part.start < 0 || part.end - part.start < MIN - SLACK ||
        (info && part.end > info.duration + SLACK) ||
        !Array.isArray(part.audio) || new Set(part.audio).size !== part.audio.length ||
        part.audio.some((id) => !Number.isSafeInteger(id) || id < 0) ||
        !part.volumes || typeof part.volumes !== "object" || Array.isArray(part.volumes))
      fail("Choose a valid sequence piece.");
    const selected = new Set(part.audio.map(String));
    for (const [id, level] of Object.entries(part.volumes)) {
      if (!selected.has(id) || !Number.isInteger(level) || level < 0 || level > 100)
        fail("Sequence audio volumes are invalid.");
    }
    if (info) {
      const tracks = new Set((info.audio || []).map((track) => String(track.index)));
      if (part.audio.some((id) => !tracks.has(String(id))))
        fail("The audio tracks changed. Reopen this clip.");
    }
    return part;
  }
  function cleanPart(part, info) {
    validPart(part, info);
    const audio = [...part.audio], volumes = {};
    for (const id of audio) {
      const key = String(id);
      if (Object.hasOwn(part.volumes, key)) volumes[key] = part.volumes[key];
    }
    return { id: part.id, start: part.start, end: part.end, audio, volumes };
  }
  function duration(ctxOrState) {
    const state = ctxOrState?.sequenceState !== undefined ? ctxOrState.sequenceState : ctxOrState;
    if (!state) return 0;
    const value = seq()?.duration?.(state);
    return Number.isFinite(value) ? value :
      parts(state).reduce((sum, part) => sum + part.end - part.start, 0);
  }
  function selectedPart(ctx) { return parts(ctx?.sequenceState)[indexOf(ctx?.sequenceState)] || null; }
  function register(ctx, source) {
    if (!source) return;
    (ctx.sequenceSources ||= new Map()).set(source.id, source);
    host(ctx).register?.(source);
  }
  function checkpoint(ctx) {
    return {
      sequence: clone(ctx.sequenceState ?? null),
      settings: clone(host(ctx).settings?.() ?? null),
      origin: clone(ctx.sequenceState ? ctx.sequenceOrigin :
        host(ctx).origin?.() ?? ctx.sequenceOrigin ?? null),
    };
  }
  function sync(ctx) {
    const own = stateOf(ctx), playback = playbackOf(ctx);
    if (!ctx?.sequenceState || own.mutating || ctx.sequenceUI?.mutating ||
        ctx.sequenceUI?.transitioning || playback?.active) return ctx?.sequenceState;
    const part = host(ctx).part?.();
    if (!part) return ctx.sequenceState;
    const current = selectedPart(ctx);
    if (!current || current.id !== part.id || ctx.activeId !== part.id) return ctx.sequenceState;
    invoke(ctx, "replace", cleanPart(part, host(ctx).info?.(part.id)));
    return ctx.sequenceState;
  }
  function snapshot(ctx) {
    if (!ctx) return null;
    sync(ctx);
    return checkpoint(ctx);
  }
  function ensure(ctx, origin = null) {
    if (ctx.sequenceState) {
      ctx.sequenceMode = true;
      return ctx.sequenceState;
    }
    const part = host(ctx).part?.();
    if (!part) fail("Wait for the clip to finish loading.");
    const clean = cleanPart(part, host(ctx).info?.(part.id));
    ctx.sequenceOrigin = clone(origin || host(ctx).origin?.() || {
      id: clean.id, start: clean.start, end: clean.end, settings: host(ctx).settings?.(),
    });
    const created = api("create")(clean);
    ctx.sequenceState = created === undefined ? { parts: [clean], index: 0 } : created;
    ctx.sequenceMode = true;
    register(ctx, host(ctx).source?.(part.id));
    return ctx.sequenceState;
  }

  function safeThumb(value) {
    if (typeof value !== "string") return "";
    const url = value.trim();
    if (!url || /[\u0000-\u001f\u007f\\]/.test(url)) return "";
    if (/^data:image\//i.test(url)) return /^data:image\/svg/i.test(url) ? "" : url;
    return url[0] === "/" && url[1] !== "/" ? url : "";
  }
  function render(ctx) {
    const root = panel();
    if (!root || !ctx) return;
    const state = ctx.sequenceState, list = parts(state), dialog = modal();
    const unavailable = busy(ctx) || !!ctx.batch;
    const selected = list.length ? Math.max(0, Math.min(list.length - 1, indexOf(state))) : -1;
    root.hidden = !state;
    dialog?.classList.toggle("hasSequence", !!state);
    const splitButton = document.querySelector("#splitSegment");
    const mergeButton = document.querySelector("#mergeClips");
    const playButton = document.querySelector("#playSequence");
    const removeButton = document.querySelector("#removeSegment");
    const leftButton = document.querySelector("#moveSegmentLeft");
    const rightButton = document.querySelector("#moveSegmentRight");
    const highlightButton = document.querySelector("#highlightToggle");
    const pieces = root.querySelector("#sequenceTrack #sequencePieces");
    if (pieces) {
      pieces.replaceChildren();
      for (let i = 0; i < list.length; i++) {
        const part = list[i], source = host(ctx).source?.(part.id);
        const file = source?.f || source?.file;
        const name = file?.name || file?.originalName || part.id;
        const label = `${name}, piece ${i + 1} of ${list.length}, ${fmt(part.end - part.start)}`;
        const button = document.createElement("button");
        button.type = "button";
        button.className = "sequencePiece row";
        button.dataset.piece = String(i);
        button.draggable = true;
        button.title = label;
        button.setAttribute("aria-label", label);
        button.setAttribute("aria-pressed", String(i === selected));
        if (i === selected) {
          button.classList.add("active");
          button.setAttribute("aria-current", "true");
        }
        const thumb = safeThumb(host(ctx).thumb?.(file));
        if (thumb) {
          const image = document.createElement("img");
          image.src = thumb;
          image.alt = "";
          image.draggable = false;
          image.loading = "lazy";
          image.decoding = "async";
          image.setAttribute("aria-hidden", "true");
          button.append(image);
        }
        const number = document.createElement("span");
        number.textContent = String(i + 1);
        const times = document.createElement("small");
        times.textContent = `${fmt(part.start)}–${fmt(part.end)}`;
        button.append(number, times);
        pieces.append(button);
      }
      pieces.querySelector('[aria-current="true"]')?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
    const totalLabel = root.querySelector("#sequenceDuration");
    if (totalLabel) totalLabel.textContent = state ?
      `${fmt(duration(state))} · ${list.length} piece${list.length === 1 ? "" : "s"}` : "";
    if (splitButton) splitButton.disabled = unavailable || list.length >= MAX;
    if (mergeButton) {
      mergeButton.disabled = unavailable;
      mergeButton.setAttribute("aria-pressed", String(!!ctx.sequenceMergeOpen));
    }
    const playing = !!playbackOf(ctx)?.active;
    if (playButton) {
      playButton.disabled = unavailable || !list.length;
      playButton.textContent = playing ? "Stop sequence" : "Play sequence";
      playButton.setAttribute("aria-label", playing ? "Stop sequence" : "Play all sequence pieces");
      playButton.setAttribute("aria-pressed", String(playing));
    }
    if (removeButton) removeButton.disabled = unavailable || list.length <= 1;
    if (leftButton) leftButton.disabled = unavailable || selected <= 0;
    if (rightButton) rightButton.disabled = unavailable || selected < 0 || selected >= list.length - 1;
    if (highlightButton) highlightButton.disabled = unavailable || !!state;
    dialog?.classList.toggle("mergeOpen", !!ctx.sequenceMergeOpen);
    const tray = document.querySelector("#mergeTray");
    if (tray) tray.hidden = !ctx.sequenceMergeOpen;
  }
  function refresh(ctx) {
    if (!ctx) return;
    render(ctx);
    host(ctx).refresh?.();
  }

  function cancelFrame(playback) {
    if (playback?.rafId) cancelAnimationFrame(playback.rafId);
    if (playback) playback.rafId = 0;
  }
  function releaseVideo(playback) {
    if (!playback) return;
    cancelFrame(playback);
    playback.cleanup?.();
    playback.cleanup = null;
    playback.controller?.abort();
    playback.controller = null;
    playback.video?.pause();
    playback.video = null;
  }
  function clearPlayback(ctx, playback) {
    if (!playback) return;
    if (ctx.sequencePlayback === playback) ctx.sequencePlayback = null;
    if (stateOf(ctx).playback === playback) stateOf(ctx).playback = null;
    if (ctx.sequenceUI?.playback === playback) ctx.sequenceUI.playback = null;
  }
  function detachPlayback(ctx, playback = playbackOf(ctx)) {
    if (!playback) return;
    playback.active = false;
    playback.waiting = false;
    playback.generation++;
    playback.operation = null;
    playback.binding = null;
    releaseVideo(playback);
    clearPlayback(ctx, playback);
  }
  function stop(ctx) {
    const playback = playbackOf(ctx);
    detachPlayback(ctx, playback);
    if (playback) {
      host(ctx).stopPlayback?.();
      refresh(ctx);
    }
  }
  function playbackActive(ctx, playback, generation) {
    return !!playback?.active && playback.generation === generation && playbackOf(ctx) === playback;
  }
  function playError(ctx, playback, generation, error) {
    if (!playbackActive(ctx, playback, generation)) return false;
    detachPlayback(ctx, playback);
    if (error?.stale) {
      refresh(ctx);
      return false;
    }
    host(ctx).stopPlayback?.();
    host(ctx).error?.(error);
    refresh(ctx);
    return false;
  }

  function bindVideo(ctx, playback, generation) {
    if (!playbackActive(ctx, playback, generation)) return false;
    const part = parts(ctx.sequenceState)[playback.index];
    const video = host(ctx).video?.();
    if (!part || !video) {
      playError(ctx, playback, generation, Error("Choose a clip with playable video."));
      return false;
    }
    releaseVideo(playback);
    playback.waiting = false;
    playback.video = video;
    const controller = playback.controller = new AbortController();
    const signal = controller.signal;
    const binding = playback.binding = {};
    let advancing = false;
    const active = () => playbackActive(ctx, playback, generation) &&
      playback.binding === binding && playback.controller === controller &&
      playback.video === video && !signal.aborted;
    const advance = async () => {
      if (advancing || !active()) return;
      advancing = true;
      releaseVideo(playback);
      if (playback.index >= parts(ctx.sequenceState).length - 1) {
        detachPlayback(ctx, playback);
        host(ctx).stopPlayback?.();
        refresh(ctx);
        return;
      }
      playback.index++;
      playback.offset = 0;
      invoke(ctx, "select", playback.index);
      render(ctx);
      await openIndex(ctx, playback, generation, 0);
    };
    const check = () => {
      if (!active()) return;
      const current = Number(video.currentTime);
      if (!Number.isFinite(current)) return;
      const time = Math.min(current, part.end);
      playback.offset = Math.max(0, Math.min(part.end - part.start, current - part.start));
      host(ctx).seek?.(time, part, { updateOnly: true });
      if (time >= part.end - SLACK || video.ended) {
        void advance().catch((error) => playError(ctx, playback, generation, error));
        return;
      }
      if (!video.paused && !playback.rafId) {
        const frame = requestAnimationFrame(() => {
          if (playback.rafId !== frame) return;
          playback.rafId = 0;
          check();
        });
        playback.rafId = frame;
      }
    };
    const ended = () => { void advance().catch((error) => playError(ctx, playback, generation, error)); };
    const errored = () => {
      if (active()) playError(ctx, playback, generation,
        video.error || Error("Sequence video playback failed."));
    };
    playback.cleanup = () => {
      video.removeEventListener("timeupdate", check);
      video.removeEventListener("ended", ended);
      video.removeEventListener("error", errored);
    };
    video.addEventListener("timeupdate", check, { signal });
    video.addEventListener("ended", ended, { signal });
    video.addEventListener("error", errored, { signal });
    binding.check = check;
    binding.play = async () => {
      try {
        host(ctx).seek?.(Math.min(part.end - SLACK, part.start + (playback.offset || 0)), part);
        await video.play();
        if (!active()) return false;
        check();
        return true;
      } catch (error) {
        return playError(ctx, playback, generation, error);
      }
    };
    return true;
  }
  async function openIndex(ctx, playback, generation, offset = 0) {
    if (!playbackActive(ctx, playback, generation)) return false;
    let operation;
    try {
      const index = playback.index, part = clone(parts(ctx.sequenceState)[index]);
      if (!part) fail("Sequence piece is unavailable.");
      validPart(part, host(ctx).info?.(part.id));
      playback.waiting = true;
      playback.opening = true;
      playback.offset = Math.max(0, Number(offset) || 0);
      if (indexOf(ctx.sequenceState) !== index) invoke(ctx, "select", index);
      refresh(ctx);
      operation = host(ctx).operation?.();
      if (operation === undefined) fail("Sequence playback is unavailable. Reload the editor scripts.");
      playback.operation = operation;
      const loaded = await host(ctx).open?.(index, {
        playback: true, offset: playback.offset, part: clone(part), generation: operation,
      });
      playback.opening = false;
      if (!playbackActive(ctx, playback, generation) || playback.operation !== operation) return false;
      if (loaded === null) {
        if (!host(ctx).current || host(ctx).current(operation))
          playError(ctx, playback, generation,
            Error("Sequence playback was interrupted. Start it again."));
        return false;
      }
      if (host(ctx).current && !host(ctx).current(operation)) {
        detachPlayback(ctx, playback);
        refresh(ctx);
        return false;
      }
      if (loaded === false) fail("Couldn’t open the next sequence piece.");
      playback.operation = null;
      if (!bindVideo(ctx, playback, generation)) return false;
      return await playback.binding?.play?.() ?? false;
    } catch (error) {
      playback.opening = false;
      if (operation === undefined || playback.operation === operation)
        playback.operation = null;
      if (operation === undefined || playback.operation === operation)
        return playError(ctx, playback, generation, error);
      return false;
    }
  }
  async function play(ctx) {
    if (!ctx?.sequenceState || ctx.batch) return false;
    const current = playbackOf(ctx);
    if (current?.active) {
      stop(ctx);
      return true;
    }
    if (busy(ctx)) return false;
    try {
      sync(ctx);
      const list = parts(ctx.sequenceState);
      if (!list.length) return false;
      for (const part of list) validPart(part, host(ctx).info?.(part.id));
      if (current) detachPlayback(ctx, current);
      const playback = {
        active: true, index: indexOf(ctx.sequenceState), rafId: 0,
        generation: ++serial, waiting: false, offset: 0,
        controller: null, video: null, cleanup: null, operation: null, opening: false, binding: null,
      };
      ctx.sequencePlayback = playback;
      stateOf(ctx).playback = playback;
      if (ctx.sequenceUI) ctx.sequenceUI.playback = playback;
      refresh(ctx);
      return await openIndex(ctx, playback, playback.generation, 0);
    } catch (error) {
      host(ctx).error?.(error);
      return false;
    }
  }

  function ownsMutation(ctx, pending) {
    return stateOf(ctx).mutation === pending && (!pending.token || !host(ctx).current ||
      host(ctx).current(pending.token));
  }
  async function transition(ctx, index, options = {}) {
    const part = clone(parts(ctx.sequenceState)[index]);
    if (!part) return false;
    const token = options.token ?? host(ctx).operation?.();
    const loaded = await host(ctx).select?.(index, { ...options, part, generation: token });
    if (loaded === null || (token !== undefined && host(ctx).current && !host(ctx).current(token)))
      return null;
    return loaded === undefined ? true : loaded;
  }
  async function restore(ctx, state, options = {}) {
    if (!ctx) return false;
    const pending = options.pending;
    if (pending && !ownsMutation(ctx, pending)) return false;
    stop(ctx);
    const draft = state && Object.hasOwn(state, "sequence") ? state : { sequence: state };
    const next = clone(draft.sequence ?? null);
    if (next) {
      const list = parts(next);
      if (!list.length || list.length > MAX) throw Error("Sequence draft is invalid.");
      for (const part of list) validPart(part, host(ctx).info?.(part.id));
    }
    ctx.sequenceState = next;
    ctx.sequenceMode = !!next;
    if (draft.origin !== undefined) ctx.sequenceOrigin = clone(draft.origin);
    if (draft.settings) host(ctx).settings?.(draft.settings);
    destroyMerge(ctx);
    let loaded = true;
    if (!next) {
      if (draft.origin) loaded = await host(ctx).restoreOrigin?.(draft.origin);
    } else {
      const index = Math.max(0, Math.min(parts(next).length - 1, indexOf(next)));
      invoke(ctx, "select", index);
      loaded = await transition(ctx, index, { history: true, restore: true, token: options.token });
    }
    if (pending && !ownsMutation(ctx, pending)) return false;
    if (loaded === null || loaded === false || loaded === undefined &&
        (next || draft.origin)) return false;
    refresh(ctx);
    return true;
  }
  async function rollback(ctx, pending) {
    if (!ownsMutation(ctx, pending)) return false;
    mutate(ctx, false);
    ownBusy(ctx, pending, false);
    let restored = false;
    try {
      restored = await restore(ctx, pending.before, pending);
    } finally {
      if (ownsMutation(ctx, pending)) host(ctx).cancel?.(pending.transaction, pending.before);
    }
    return restored;
  }
  function ownBusy(ctx, pending, value) {
    if (stateOf(ctx).mutation !== pending) return;
    stateOf(ctx).busy = value;
    if (ctx.sequenceUI) ctx.sequenceUI.busy = value;
  }
  async function finishMutation(ctx, pending, loaded, error) {
    if (!ownsMutation(ctx, pending)) return false;
    if (loaded === null || error) {
      await rollback(ctx, pending);
    } else {
      mutate(ctx, false);
      ownBusy(ctx, pending, false);
      host(ctx).commit?.(pending.transaction);
    }
    if (stateOf(ctx).mutation === pending) stateOf(ctx).mutation = null;
    if (ctx.sequenceUI) {
      ctx.sequenceUI.busy = false;
      ctx.sequenceUI.mutating = false;
      ctx.sequenceUI.transitioning = false;
    }
    refresh(ctx);
    if (error && !error.stale) host(ctx).error?.(error);
    return !error && loaded !== null && loaded !== false;
  }
  async function runMutation(ctx, edit) {
    if (!ctx || ctx.batch || busy(ctx)) return false;
    stop(ctx);
    sync(ctx);
    const own = stateOf(ctx), ui = ctx.sequenceUI;
    const pending = {
      id: ++serial, before: checkpoint(ctx), ui, token: null, transaction: null,
    };
    own.mutation = pending;
    own.busy = true;
    if (ui) ui.busy = true;
    mutate(ctx, true);
    refresh(ctx);
    let loaded = false, error = null;
    try {
      const outcome = await edit(pending);
      loaded = outcome.loaded;
      if (outcome.transaction !== undefined) pending.transaction = outcome.transaction;
      if (outcome.error) error = outcome.error;
    } catch (caught) {
      error = caught;
    }
    return finishMutation(ctx, pending, loaded, error);
  }

  async function choose(ctx, index, options = {}) {
    const list = parts(ctx.sequenceState);
    if (!list.length || !Number.isInteger(index) || index < 0 || index >= list.length) return null;
    if (busy(ctx)) return false;
    stop(ctx);
    sync(ctx);
    const own = stateOf(ctx), ui = ctx.sequenceUI;
    const pending = { id: ++serial, before: checkpoint(ctx), ui, token: null, transaction: null };
    own.mutation = pending;
    mutate(ctx, true);
    const previous = indexOf(ctx.sequenceState);
    let loaded = false, error = null;
    try {
      invoke(ctx, "select", index);
      render(ctx);
      pending.token = host(ctx).operation?.();
      loaded = await transition(ctx, index, { ...options, token: pending.token });
      if (loaded === false) {
        if (ownsMutation(ctx, pending)) invoke(ctx, "select", previous);
        error = Error("Couldn’t open that sequence piece.");
      }
      if (loaded === true) host(ctx).selected?.(index);
    } catch (caught) {
      error = caught;
    }
    if (loaded === null) {
      if (ownsMutation(ctx, pending) && indexOf(ctx.sequenceState) !== previous &&
          (!host(ctx).current || host(ctx).current(pending.token)))
        invoke(ctx, "select", previous);
      mutate(ctx, false);
      if (own.mutation === pending) own.mutation = null;
      if (ctx.sequenceUI) {
        ctx.sequenceUI.mutating = false;
        ctx.sequenceUI.transitioning = false;
      }
      refresh(ctx);
      return false;
    }
    return finishMutation(ctx, pending, loaded, error);
  }
  async function select(ctx, index) {
    if (!ctx?.sequenceState) return false;
    try { return await choose(ctx, index); }
    catch (error) {
      host(ctx).error?.(error);
      return false;
    }
  }
  async function split(ctx) {
    return runMutation(ctx, async (pending) => {
      const state = ctx.sequenceState, list = parts(state);
      let index = state ? indexOf(state) : 0;
      let part = list[index] || host(ctx).part?.();
      if (!part) fail("Wait for the clip to finish loading.");
      if (state && list.length >= MAX) fail("A sequence can contain at most 32 pieces.");
      const at = Number(host(ctx).playhead?.());
      if (!Number.isFinite(at) || at - part.start < MIN - SLACK || part.end - at < MIN - SLACK)
        fail("Place the playhead at least 0.05 seconds from both piece edges.");
      if (!state) {
        ensure(ctx, pending.before.origin);
        index = indexOf(ctx.sequenceState);
        part = parts(ctx.sequenceState)[index];
      }
      pending.transaction = host(ctx).begin?.(pending.before);
      const left = clone(part), count = parts(ctx.sequenceState).length;
      invoke(ctx, "split", at);
      const right = indexOf(ctx.sequenceState), next = parts(ctx.sequenceState);
      if (right !== index + 1 || next.length !== count + 1 || !next[index] || !next[right])
        fail("The sequence could not be split at this position.");
      for (const copy of [next[index], next[right]]) {
        copy.audio = [...left.audio];
        copy.volumes = { ...left.volumes };
        validPart(copy, host(ctx).info?.(copy.id));
      }
      if (ctx.sequenceMergeOpen) ctx.sequenceMergeChanged = true;
      render(ctx);
      pending.token = host(ctx).operation?.();
      const loaded = await transition(ctx, right, { split: true, token: pending.token });
      return { loaded };
    });
  }
  async function insertFile(ctx, file, side = "after", index = indexOf(ctx?.sequenceState)) {
    if (!file || !["before", "after"].includes(side)) return false;
    let prepared;
    return runMutation(ctx, async (pending) => {
      prepared = await host(ctx).prepare?.(file);
      if (!prepared?.part) fail("Couldn’t read that clip.");
      if (prepared.generation !== undefined && host(ctx).current &&
          !host(ctx).current(prepared.generation)) {
        host(ctx).discard?.(prepared.source);
        return { loaded: null };
      }
      if (!ownsMutation(ctx, pending)) {
        host(ctx).discard?.(prepared.source);
        return { loaded: null };
      }
      sync(ctx);
      ensure(ctx, pending.before.origin);
      pending.transaction = host(ctx).begin?.(pending.before);
      if (parts(ctx.sequenceState).length >= MAX) fail("A sequence can contain at most 32 pieces.");
      const part = cleanPart(prepared.part, prepared.info || host(ctx).info?.(prepared.part.id));
      register(ctx, prepared.source);
      const at = Math.max(0, Math.min(parts(ctx.sequenceState).length - 1, Number(index) || 0));
      invoke(ctx, "select", at);
      invoke(ctx, "insert", part, side);
      const inserted = indexOf(ctx.sequenceState);
      render(ctx);
      pending.token = host(ctx).operation?.();
      const loaded = await transition(ctx, inserted, { insert: true, token: pending.token });
      if (loaded === true) {
        register(ctx, prepared.source);
        if (ctx.sequenceMergeOpen) ctx.sequenceMergeChanged = true;
      } else host(ctx).discard?.(prepared.source);
      return { loaded };
    });
  }
  async function remove(ctx) {
    if (!ctx?.sequenceState || parts(ctx.sequenceState).length <= 1) return false;
    return runMutation(ctx, async (pending) => {
      ensure(ctx);
      pending.transaction = host(ctx).begin?.(pending.before);
      invoke(ctx, "remove");
      const index = indexOf(ctx.sequenceState);
      render(ctx);
      pending.token = host(ctx).operation?.();
      return { loaded: await transition(ctx, index, { remove: true, token: pending.token }) };
    });
  }
  async function move(ctx, delta) {
    if (!ctx?.sequenceState || !Number.isInteger(delta) || !delta) return false;
    return runMutation(ctx, async (pending) => {
      ensure(ctx);
      pending.transaction = host(ctx).begin?.(pending.before);
      invoke(ctx, "move", delta);
      const index = indexOf(ctx.sequenceState);
      render(ctx);
      pending.token = host(ctx).operation?.();
      return { loaded: await transition(ctx, index, { move: true, token: pending.token }) };
    });
  }

  function mergeHooks(ctx) {
    const bridge = host(ctx);
    return {
      local: () => bridge.local?.() || [],
      cloud: bridge.cloud ? (page, search) => bridge.cloud(page, search) : null,
      thumb: (file) => bridge.thumb?.(file) || "",
      insert: (file, side, index) => insertFile(ctx, file, side, index),
      current: () => indexOf(ctx.sequenceState),
      busy: () => busy(ctx),
      error: (error) => bridge.error?.(error),
    };
  }
  function destroyMerge(ctx, preserve = false) {
    ctx?.sequenceMerge?.destroy?.();
    if (ctx) {
      ctx.sequenceMerge = null;
      if (!preserve) {
        ctx.sequenceMergeOpen = false;
        ctx.sequenceMergeBefore = null;
        ctx.sequenceMergeChanged = false;
      }
    }
    if (!preserve) {
      const tray = document.querySelector("#mergeTray");
      if (tray) tray.hidden = true;
      modal()?.classList.remove("mergeOpen");
    }
  }
  function mountMerge(ctx) {
    if (!ctx?.sequenceMergeOpen || ctx.sequenceMerge) return;
    const tray = document.querySelector("#mergeTray");
    if (!tray) fail("Merge tray is unavailable.");
    const mount = window.ZipMerge?.mount;
    if (typeof mount !== "function") fail("Merge tray is unavailable. Reload the editor scripts.");
    ctx.sequenceMerge = mount(tray, mergeHooks(ctx));
  }
  async function toggleMerge(ctx) {
    if (!ctx || ctx.batch || busy(ctx)) return false;
    if (ctx.sequenceMergeOpen) {
      if (ctx.sequenceMergeBefore?.sequence == null && !ctx.sequenceMergeChanged &&
          parts(ctx.sequenceState).length === 1) {
        ctx.sequenceState = null;
        ctx.sequenceOrigin = null;
        ctx.sequenceMode = false;
      }
      destroyMerge(ctx);
      refresh(ctx);
      return true;
    }
    stop(ctx);
    sync(ctx);
    ctx.sequenceMergeBefore = checkpoint(ctx);
    ctx.sequenceMergeChanged = false;
    try {
      ensure(ctx, ctx.sequenceMergeBefore.origin);
      ctx.sequenceMergeOpen = true;
      mountMerge(ctx);
      render(ctx);
      return true;
    } catch (error) {
      destroyMerge(ctx);
      if (!error?.stale) host(ctx).error?.(error);
      refresh(ctx);
      return false;
    }
  }

  function mount(ctx, bridge) {
    if (!ctx) return null;
    ctx.sequenceHost = bridge || ctx.sequenceHost || {};
    const own = stateOf(ctx);
    const root = panel();
    const previousUI = ctx.sequenceUI;
    const replacing = !!previousUI && own.panel !== root;
    let playback = playbackOf(ctx);
    if (replacing) unmount(ctx, true);
    else if (previousUI?.controller) previousUI.controller.abort();
    if (!playback?.active) playback = null;
    ctx.sequencePlayback = playback || null;
    own.playback = playback || null;
    const controller = {
      busy: !!own.busy, mutating: !!own.mutation, transitioning: !!own.mutation,
      controller: new AbortController(), playback,
    };
    own.ui = controller;
    ctx.sequenceUI = controller;
    if (ctx.sequenceState) ctx.sequenceMode = true;
    own.panel = root;
    root?.addEventListener("click", (event) => {
      const piece = event.target.closest?.(".sequencePiece[data-piece]");
      if (!piece || !root.contains(piece)) return;
      event.preventDefault();
      select(ctx, Number(piece.dataset.piece)).catch((error) => host(ctx).error?.(error));
    }, { signal: controller.controller.signal });
    if (ctx.sequenceMergeOpen) mountMerge(ctx);
    render(ctx);
    if (playback && replacing && !playback.opening) {
      const generation = playback.generation;
      queueMicrotask(() => {
        if (!playbackActive(ctx, playback, generation) || playback.opening || playback.video) return;
        if (!bindVideo(ctx, playback, generation)) return;
        void playback.binding?.play?.();
      });
    }
    return controller;
  }
  function unmount(ctx, switching = false) {
    if (!ctx) return;
    const own = stateOf(ctx), playback = playbackOf(ctx);
    if (switching && playback?.active) {
      const opening = !!playback.opening;
      releaseVideo(playback);
      playback.binding = null;
      if (!opening) playback.operation = null;
      playback.waiting = opening;
      own.playback = playback;
      ctx.sequencePlayback = playback;
    } else stop(ctx);
    destroyMerge(ctx, switching);
    own.ui?.controller?.abort();
    if (own.ui === ctx.sequenceUI) own.ui = null;
    ctx.sequenceUI = null;
  }
  function destroy(ctx) {
    if (!ctx) return;
    unmount(ctx);
    const own = stateOf(ctx);
    own.mutation = null;
    own.busy = false;
    ctx.sequenceState = null;
    ctx.sequenceMode = false;
    ctx.sequenceOrigin = null;
    ctx.sequenceMergeBefore = null;
    ctx.sequenceMergeChanged = false;
    lifecycle.delete(ctx);
  }

  function options(ctx) {
    const base = host(ctx).options?.() || {};
    return {
      local: true,
      force: true,
      preset: ctx.compress ? "custom" : "original",
      encoder: base.encoder || "auto",
      ...(ctx.compress ? {
        height: base.height, fps: base.fps, size: base.size, kbps: base.kbps ?? 150000,
      } : {}),
    };
  }
  function queue(ctx, extra = {}) {
    if (busy(ctx)) fail("Wait for the current sequence edit to finish.");
    if (!playbackOf(ctx)?.active) sync(ctx);
    if (!ctx?.sequenceState) fail("Sequence draft is not ready.");
    const list = parts(ctx.sequenceState);
    if (!list.length || list.length > MAX) fail("Sequence draft is invalid.");
    list.forEach((part) => validPart(part, host(ctx).info?.(part.id)));
    const rootId = ctx.rootId || host(ctx).rootId?.();
    if (!rootId) fail("Sequence root clip is unavailable.");
    return {
      id: rootId,
      sequence: clone(list),
      options: { ...options(ctx), ...extra, local: true, force: true },
    };
  }
  function dirty(ctx) {
    if (!ctx || !ctx.initialSequence) return false;
    return JSON.stringify(snapshot(ctx)) !== JSON.stringify(ctx.initialSequence);
  }

  window.ZipSequenceEditor = {
    mount, unmount, destroy, refresh, render, sync, split, toggleMerge, select,
    insertFile, remove, move, play, stop, snapshot, restore, options, queue,
    dirty, duration, selectedPart, validPart,
  };
})();
