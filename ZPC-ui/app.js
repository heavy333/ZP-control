"use strict";
const $ = (sel) => document.querySelector(sel),
  $$ = (sel) => [...document.querySelectorAll(sel)];
const { plan, MB } = window.ZipPlan;
const esc = (x) =>
  String(x ?? "").replace(
    /[<>&"']/g,
    (ch) => ({ "<": "&lt;", ">": "&gt;", "&": "&amp;", '"': "&quot;", "'": "&#39;" })[ch],
  );
const icon = (name, size = 18) =>
  `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" style="width:${size}px;height:${size}px" aria-hidden="true">${glyphs[name] || glyphs.file}</svg>`;
const btn = (act, label, ic, cls = "", id = "", title = "") =>
  `<button type="button" class="${cls}" data-act="${act}" data-id="${esc(id)}" ${title ? `title="${esc(title)}" aria-label="${esc(title)}"` : ""}>${ic ? icon(ic) : ""}${label}</button>`;
const tiny = (act, ic, title, id = "", cls = "") =>
  btn(act, "", ic, "ghost icon " + cls, id, title);
const size = (n) => {
  if (n == null || Number.isNaN(+n)) return "Unknown";
  const i = Math.min(4, Math.floor(Math.log(Math.max(1, +n)) / Math.log(1024)));
  return (
    (+n / 1024 ** i).toFixed(i === 0 ? 0 : 1).replace(/\.0$/, "") +
    " " +
    ["B", "KiB", "MiB", "GiB", "TiB"][i]
  );
};
const fmt = (t) => {
  t = Math.max(0, Math.floor(t) || 0);
  return (
    (t >= 3600 ? Math.floor(t / 3600) + ":" : "") +
    String(Math.floor(t / 60) % 60).padStart(2, "0") +
    ":" +
    String(t % 60).padStart(2, "0")
  );
};
const when = (n) =>
  new Date(n).toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: new Date(n).getFullYear() === new Date().getFullYear() ? undefined : "numeric",
  });
const kind = (f) =>
  ["image", "video", "audio"].includes(f.type?.split("/")[0]) ? f.type.split("/")[0] : "other";
const symbols = { video: "film", image: "image", audio: "music", other: "file" };
const url = (f) => "/media/" + (f.cloud ? "cloud" : "local") + "/" + encodeURIComponent(f.id);
const options = (pairs, val) =>
  pairs
    .map((e) => {
      const [key, label] = Array.isArray(e) ? e : [e, e];
      return `<option value="${esc(key)}" ${String(key) === String(val) ? "selected" : ""}>${esc(label)}</option>`;
    })
    .join("");
const select = (id, choices, val, attrs = "") =>
  `<select id="${id}" ${attrs}>${options(choices, val)}</select>`;
const check = (id, on, label, note = "", disabled = false) =>
  `<label class="choice"><input type="checkbox" id="${id}" ${on ? "checked" : ""} ${disabled ? "disabled" : ""}><span>${esc(label)}${note ? `<small>${esc(note)}</small>` : ""}</span></label>`;
const field = (label, content, note = "") =>
  `<label class="field"><span>${esc(label)}</span>${content}${note ? `<small>${esc(note)}</small>` : ""}</label>`;
const bubble = (ic, color = "") => `<span class="bubble ${color}">${icon(ic, 21)}</span>`;
const qTab = (act, id, label, on) => btn(act, esc(label), "", on ? "on" : "", id);
const section = (title, body, sub = "") =>
  `<section class="pane"><h3>${esc(title)}</h3>${sub ? `<p>${esc(sub)}</p>` : ""}${body}</section>`;
const spinner = () =>
  `<div class="loading">${icon("loader-circle", 24)}<span>Loading…</span></div>`;
const active = (j) => !["Done", "Failed", "Canceled", "Interrupted"].includes(j.stage);
const transferError = (j) => typeof j.error === "string" ? j.error.trim() : "";
const transferIssue = (j) =>
  !j.deleted && j.stage !== "Canceled" &&
  (["Failed", "Interrupted"].includes(j.stage) || j.preview === "failed" || !!transferError(j));
let S,
  tab = "library",
  filter = "all",
  scopeView = "all",
  sort = "new",
  layout = localStorage.getItem("view") || "grid",
  records = [],
  stats,
  cloud = { items: [], pages: 1, total: 0 },
  cloudPage = 1,
  storedSearch = "",
  cloudFav = false;
let selectedGame = "", gameIndex = null;
let searchTimer,
  cloudReq = 0,
  statsReq = 0,
  sectionTab = "account",
  edit,
  modalName = "",
  capture,
  studio,
  encoders = [],
  queuedImports = [],
  restore = null;
let replayBusy = false;
let deleteReview = null, deleteBusy = false, viewerSession = null, cloudEditRequest = null;
let cloudEditSerial = 0;
let recordingConfirm = null;
let deletionScroll = null;
let viewerBackdropDown = null;
const cloudEditKeys = new Set();
function newCloudEditKey() {
  const bytes = new Uint8Array(12);
  crypto.getRandomValues(bytes);
  return "viewer-" + (++cloudEditSerial).toString(36) + "-" +
    [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}
function closeCloudEdit(key) {
  if (!key) return;
  cloudEditKeys.delete(key);
  // Closing is idempotent and also cleans up a reply that arrives after cancel.
  call("closeEdit", key).catch(() => {});
}
function clearCloudEdits() {
  if (cloudEditRequest || edit?.cloudEditKey) {
    if ($("#modal").open) closeModal();
    else releaseViewer();
  }
  for (const key of [...cloudEditKeys]) closeCloudEdit(key);
  cloudEditKeys.clear();
}
if (localStorage.getItem("railSmall") === "1") document.body?.classList.add("railSmall");
const pending = new Map();
let seq = 0;
function call(op, value = null) {
  return new Promise((resolve, reject) => {
    const id = ++seq;
    pending.set(id, { resolve, reject });
    try {
      window.ipc.postMessage(JSON.stringify({ id, op, value }));
    } catch (e) {
      pending.delete(id);
      reject(e);
    }
  });
}
// Native banners are click-through. Keep an accessible confirmation in the
// existing live region, and a visible fallback when a banner cannot be shown.
function announce(text) {
  const item = document.createElement("span");
  item.className = "noticeReader";
  item.textContent = text;
  $("#toasts").append(item);
  setTimeout(() => item.remove(), 6500);
}
function toast(text, style = "", title = "") {
  const host = $("#modal").open ? $("#modal") : document.body;
  const t = $("#toasts");
  if (t.parentNode !== host) host.append(t);
  let item = document.createElement("div");
  item.className = "toast " + style;
  const symbol = '<span aria-hidden="true" class="toastSymbol"></span>';
  item.innerHTML = symbol + `<span>${title ? `<strong>${esc(title)}</strong>` : ""}${esc(text)}</span>`;
  const previous = t.querySelector(".toast:last-of-type");
  if (style !== "pending" && previous?.isEqualNode(item)) {
    // Repeated clicks extend the same message without replaying its entrance.
    clearTimeout(previous.expiry);
    item = previous;
  } else {
    t.append(item);
  }
  const visible = t.querySelectorAll(".toast");
  if (visible.length > 4) visible[0].remove();
  if (style !== "pending") {
    item.expiry = setTimeout(() => {
      if (!item.isConnected) return;
      if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return item.remove();
      item.classList.add("leaving");
      setTimeout(() => item.remove(), 250);
    }, style === "bad" || style === "game" ? 6500 : 3400);
  }
  return item;
}
function report(err) {
  const message = err?.message || String(err);
  if (message === "Canceled") return;
  if (err?.notified) return announce(message);
  if (err?.replayError && message.startsWith("The game window changed."))
    return toast("Try again or choose a source in Capture.", "game", "Game window changed");
  toast(message, "bad", err?.replayError || "");
}
function go(fn) {
  Promise.resolve().then(fn).catch(report);
}
const __zipMotion = (() => {
  const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)") || { matches: false },
    duration = 205,
    easing = "cubic-bezier(0.2, 0.8, 0.2, 1)",
    controlSelector =
      "button,input,select,textarea,a[href],summary,audio[controls],video[controls],[tabindex]";
  let opener = null,
    openerId = "",
    click = null,
    pending = null,
    flight = null,
    hover = null,
    focusSerial = 0;

  function rect(el) {
    if (!el?.isConnected) return null;
    try {
      const r = el.getBoundingClientRect();
      if (!(r.width > 0 && r.height > 0)) return null;
      return {
        left: r.left,
        top: r.top,
        width: r.width,
        height: r.height,
        right: r.right,
        bottom: r.bottom,
      };
    } catch {
      return null;
    }
  }
  function inViewport(r) {
    return (
      r.left < innerWidth && r.right > 0 && r.top < innerHeight && r.bottom > 0
    );
  }
  function card(id) {
    return [...document.querySelectorAll(".card[data-file]")].find(
      (el) => el.dataset.file === String(id),
    );
  }
  function file(id) {
    const primary = tab === "cloud" ? cloud.items : S?.library || [],
      match = (f) => String(f.id) === String(id);
    return primary.find(match) || (tab === "cloud" ? S?.library?.find(match) : null);
  }
  function usable(el) {
    if (
      !el?.isConnected ||
      el.hidden ||
      el.closest("[hidden],#popup,#modal") ||
      !rect(el)
    )
      return false;
    try {
      const style = getComputedStyle(el);
      return style.display !== "none" && style.visibility !== "hidden";
    } catch {
      return false;
    }
  }
  function focus(el) {
    if (!el) return;
    try {
      el.focus({ preventScroll: true });
    } catch {
      try {
        el.focus();
      } catch {}
    }
  }
  function focusable(el) {
    if (
      !el ||
      el.disabled ||
      el.hidden ||
      el.closest("[hidden]") ||
      el.tabIndex < 0 ||
      !rect(el)
    )
      return false;
    try {
      const style = getComputedStyle(el);
      return style.display !== "none" && style.visibility !== "hidden";
    } catch {
      return false;
    }
  }
  function remember(entry) {
    const target = entry?.target || document.activeElement,
      focused = document.activeElement,
      ownCard = entry?.card || target?.closest?.(".card[data-file]") || card(entry?.id),
      poster = ownCard?.querySelector('button.poster[data-act="open"]');
    let candidate = target;
    if (!usable(candidate) || candidate?.closest?.("#popup,#modal")) {
      const menu = target?.deleteSelection && ownCard?.querySelector('[data-act="more"]');
      candidate = usable(menu) ? menu : usable(focused) && !focused.closest("#popup,#modal") ? focused : poster;
    }
    if (!usable(candidate) && poster) candidate = poster;
    if (!usable(candidate)) return;
    opener = candidate;
    openerId =
      entry?.id || ownCard?.dataset.file || opener.closest(".card[data-file]")?.dataset.file ||
      opener.dataset.id ||
      "";
  }
  function fitted(el, width, height) {
    const bounds = rect(el);
    if (!bounds || !(width > 0 && height > 0)) return null;
    const borderX = el.clientLeft || 0,
      borderY = el.clientTop || 0,
      box = {
        ...bounds,
        left: bounds.left + borderX,
        top: bounds.top + borderY,
        width: el.clientWidth || bounds.width - 2 * borderX,
        height: el.clientHeight || bounds.height - 2 * borderY,
      };
    if (!(box.width > 0 && box.height > 0)) return null;
    const scale = Math.min(box.width / width, box.height / height),
      w = width * scale,
      h = height * scale,
      left = box.left + (box.width - w) / 2,
      top = box.top + (box.height - h) / 2;
    return {
      ...box,
      left,
      top,
      width: w,
      height: h,
      right: left + w,
      bottom: top + h,
    };
  }
  function intrinsic(origin, viewer) {
    const pairs = [
      [viewer?.videoWidth, viewer?.videoHeight],
      [edit?.info?.width, edit?.info?.height],
      [origin.frame?.width, origin.frame?.height],
    ];
    return pairs.find(([width, height]) => width > 0 && height > 0) || null;
  }
  function source(poster) {
    const video = poster.querySelector("video");
    if (
      video &&
      !video.paused &&
      !video.ended &&
      video.readyState >= 2 &&
      video.videoWidth > 0 &&
      video.videoHeight > 0
    ) {
      try {
        const canvas = document.createElement("canvas"),
          context = canvas.getContext("2d"),
          box = rect(poster),
          dpr = Math.min(2, window.devicePixelRatio || 1),
          scale = Math.min(
            1,
            1280 / video.videoWidth,
            1280 / video.videoHeight,
            box ? (dpr * box.width) / video.videoWidth : 1,
            box ? (dpr * box.height) / video.videoHeight : 1,
          ),
          width = Math.max(1, Math.round(video.videoWidth * scale)),
          height = Math.max(1, Math.round(video.videoHeight * scale));
        if (!context) throw Error("Canvas unavailable");
        canvas.width = width;
        canvas.height = height;
        context.drawImage(video, 0, 0, width, height);
        return { canvas, width: video.videoWidth, height: video.videoHeight };
      } catch {}
    }
    const still = poster.querySelector("canvas");
    if (still) {
      const canvas = still.cloneNode();
      canvas.getContext("2d")?.drawImage(still, 0, 0);
      return { canvas, width: canvas.width, height: canvas.height };
    }
    const img = poster.querySelector("img");
    if (img?.complete && img.naturalWidth > 0 && (img.currentSrc || img.src))
      return {
        src: img.currentSrc || img.src,
        width: img.naturalWidth,
        height: img.naturalHeight,
      };
    return null;
  }
  function capture(e) {
    const target = e.target?.closest?.("button[data-act]");
    if (!target || target.disabled || $("#modal").open || target.closest("#modal")) return;
    const ownCard = target.closest(".card[data-file]"),
      id = ownCard?.dataset.file || target.dataset.id || "",
      entry = { target, card: ownCard || card(id), id };
    click = entry;
    setTimeout(() => {
      if (click === entry) click = null;
    }, 0);
    if (reduced.matches || document.hidden) {
      pending = null;
      return;
    }
    if (!ownCard || !["open", "edit"].includes(target.dataset.act)) {
      pending = null;
      return;
    }
    const f = file(id),
      poster = ownCard.querySelector(".poster"),
      from = rect(poster);
    if (!f || f.cloud || kind(f) !== "video" || !from || !inViewport(from)) {
      pending = null;
      return;
    }
    const frame = source(poster);
    pending = {
      id,
      poster,
      from: (frame && fitted(poster, frame.width, frame.height)) || from,
      frame,
      context: null,
    };
  }
  function place(el, r) {
    el.style.left = `${r.left}px`;
    el.style.top = `${r.top}px`;
    el.style.width = `${r.width}px`;
    el.style.height = `${r.height}px`;
  }
  function dispose(value, cancelAnimation = false) {
    if (!value || value.disposed) return;
    value.disposed = true;
    if (flight === value) flight = null;
    clearTimeout(value.timer);
    clearTimeout(value.landingTimer);
    if (value.frame != null) cancelAnimationFrame(value.frame);
    if (value.animation) {
      value.animation.onfinish = value.animation.oncancel = null;
      if (cancelAnimation) {
        try {
          value.animation.cancel();
        } catch {}
      }
    }
    value.layer.remove();
    value.player.classList.remove("__zip-motion-landing", "__zip-motion-landing-in");
  }
  function cancel() {
    if (flight) dispose(flight, true);
    pending = null;
  }
  function animate(origin, player, d) {
    const from = origin.from,
      current = rect(origin.poster),
      viewer = d.querySelector("#viewer"),
      box = viewer || player,
      dimensions = intrinsic(origin, viewer),
      to = dimensions ? fitted(box, dimensions[0], dimensions[1]) : null;
    if (
      !origin.frame ||
      !current ||
      !inViewport(current) ||
      !to ||
      reduced.matches ||
      document.hidden
    )
      return;
    const layer = document.createElement("div"),
      content = origin.frame.canvas || document.createElement("img");
    layer.className = "__zip-motion-layer";
    layer.setAttribute("aria-hidden", "true");
    layer.style.position = "fixed";
    layer.style.pointerEvents = "none";
    place(layer, from);
    layer.style.opacity = "1";
    content.setAttribute("aria-hidden", "true");
    content.style.objectFit = "contain";
    if (!origin.frame.canvas) {
      content.src = origin.frame.src;
      content.alt = "";
      content.draggable = false;
      content.width = origin.frame.width;
      content.height = origin.frame.height;
    }
    layer.append(content);
    d.append(layer);
    player.classList.add("__zip-motion-landing");
    const value = {
      layer,
      player,
      animation: null,
      timer: null,
      landingTimer: null,
      frame: null,
      disposed: false,
    };
    flight = value;
    value.timer = setTimeout(() => dispose(value, true), duration + 75);
    value.landingTimer = setTimeout(
      () => player.classList.add("__zip-motion-landing-in"),
      Math.max(0, duration - 160),
    );
    const geometry = (r) => ({
      left: `${r.left}px`,
      top: `${r.top}px`,
      width: `${r.width}px`,
      height: `${r.height}px`,
    });
    const frames = [
      { ...geometry(from), opacity: 1, offset: 0, easing },
      { opacity: 1, offset: 0.7, easing: "ease-out" },
      { ...geometry(to), opacity: 0, offset: 1 },
    ];
    try {
      if (layer.animate) {
        value.animation = layer.animate(frames, {
          duration,
          easing: "linear",
          fill: "forwards",
        });
        value.animation.onfinish = value.animation.oncancel = () => dispose(value);
        value.animation.finished.then(
          () => dispose(value),
          () => dispose(value),
        );
        return;
      }
      layer.style.transition =
        ["left", "top", "width", "height"]
          .map((key) => `${key} ${duration}ms ${easing}`)
          .join(",") +
        `, opacity ${duration * 0.3}ms ease-out ${duration * 0.7}ms`;
      const done = () => dispose(value);
      layer.addEventListener("transitionend", done, { once: true });
      layer.addEventListener("transitioncancel", done, { once: true });
      layer.getBoundingClientRect();
      value.frame = requestAnimationFrame(() => {
        place(layer, to);
        layer.style.opacity = "0";
      });
    } catch {
      dispose(value, true);
    }
  }
  function willOpen(name, d, wasOpen) {
    const entry = click;
    click = null;
    focusSerial++;
    if (flight) dispose(flight, true);
    if (!wasOpen) {
      opener = null;
      openerId = "";
      remember(entry || { target: document.activeElement });
    }
    if (
      pending &&
      (name !== "editor" ||
        String(edit?.f?.id) !== String(pending.id) ||
        (pending.context && pending.context !== edit))
    )
      pending = null;
  }
  function didOpen(name, d) {
    const active = document.activeElement,
      activeControl =
        active &&
        active !== d &&
        d.contains(active) &&
        active.matches?.(controlSelector) &&
        focusable(active);
    if (!activeControl) {
      const control = [
        d.querySelector('.modalHead button[data-act="close"]'),
        ...d.querySelectorAll(controlSelector),
      ].find(focusable);
      if (!control) d.tabIndex = -1;
      focus(control || d);
    }
    if (name !== "editor") return;
    const player = d.querySelector("#player");
    if (!player) {
      if (
        d.querySelector(".loading") &&
        pending &&
        String(edit?.f?.id) === String(pending.id)
      )
        pending.context = edit;
      else pending = null;
      return;
    }
    if (
      !pending ||
      (pending.context && pending.context !== edit) ||
      String(edit?.f?.id) !== String(pending.id)
    ) {
      pending = null;
      return;
    }
    const origin = pending;
    pending = null;
    animate(origin, player, d);
  }
  function restoreFocus() {
    const serial = ++focusSerial,
      saved = opener,
      id = openerId;
    opener = null;
    openerId = "";
    click = null;
    const restore = () => {
      if (serial !== focusSerial || $("#modal").open || document.hidden) return;
      const target = usable(saved)
        ? saved
        : card(id)?.querySelector('button.poster[data-act="open"]');
      if (usable(target)) focus(target);
    };
    restore();
    queueMicrotask(() => {
      if (serial !== focusSerial || $("#modal").open || document.hidden) return;
      const active = document.activeElement;
      if (!active || active === document.body || !active.isConnected || !usable(active)) restore();
    });
  }

  document.addEventListener("click", capture, true);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) cancel();
  });
  window.addEventListener("resize", cancel);
  $("#modal").addEventListener("close", () => {
    if ($("#modal").open) return;
    if (deleteReview) closeModal();
    cancel();
    restoreFocus();
  });
  const preference = () => {
    if (reduced.matches) {
      cancel();
      hover?.end();
    }
  };
  if (reduced.addEventListener) reduced.addEventListener("change", preference);
  else reduced.addListener?.(preference);

  return {
    willOpen,
    didOpen,
    cancel,
    restoreFocus,
    follow(id) {
      opener = null;
      openerId = id;
      card(id)?.scrollIntoView({ block: "nearest" });
    },
    reduced: () => !!reduced.matches,
    setHover(api) {
      hover = api;
    },
    endHover() {
      hover?.end();
    },
  };
})();

function modal(name, body, classes = "") {
  closeRecordingConfirm();
  if (deleteReview && name !== "delete") closeModal();
  endHover();
  if (name !== "file" && name !== "editor") releaseViewer();
  const d = $("#modal"),
    wasOpen = d.open;
  __zipMotion.willOpen(name, d, wasOpen);
  modalName = name;
  document.body.append($("#toasts"));
  d.className = classes;
  d.innerHTML = body;
  if (name === "delete") {
    d.setAttribute("aria-labelledby", "deleteTitle");
    d.setAttribute("aria-describedby", deleteReview?.batch ? "deleteName" : "deleteName deleteSummary deleteLocations");
  }
  if (!d.open) d.showModal();
  d.scrollTop = 0;
  d.append($("#toasts"));
  __zipMotion.didOpen(name, d);
  syncViewerNav();
}
function closeRecordingConfirm(restoreFocus = false) {
  const request = recordingConfirm;
  if (!request) return;
  recordingConfirm = null;
  const dialog = request.dialog;
  if (dialog.open) dialog.close();
  dialog.remove();
  if (restoreFocus && edit === request.ctx && $("#modal").open)
    $('#modal [data-act="shareEdit"]')?.focus({ preventScroll: true });
}
function restorableSequenceSnapshot(ctx, state) {
  if (!state?.origin) return state;
  const id = state.origin.id || ctx.f?.id,
    source = ctx.sequenceSources?.get?.(id),
    f = state.origin.f || source?.f || source?.file || (ctx.f?.id === id ? ctx.f : null),
    info = state.origin.info || source?.info || (ctx.f?.id === id ? ctx.info : null);
  if (!f || !info) return state;
  return {
    ...state,
    origin: {
      ...state.origin,
      id: id || f.id,
      f,
      info,
      settings: state.settings ?? state.origin.settings,
    },
  };
}
function releaseSequenceSource(ctx, preserveSequence = false) {
  if (!ctx) return;
  if (preserveSequence) {
    window.ZipSequenceEditor?.unmount?.(ctx, true);
  } else {
    window.ZipSequenceEditor?.stop?.(ctx);
  }
  ctx.mixer?.close();
  ctx.mixer = null;
  ctx.disposeSplit?.();
  ctx.disposeWaves?.();
  ctx.disposeStrip?.();
  ctx.disposeSplit = ctx.disposeWaves = ctx.disposeStrip = null;
  ctx.strip = null;
  ctx.trimPlay = false;
  for (const media of $$("#modal video, #modal audio")) {
    media.pause();
    media.removeAttribute("src");
    media.load();
  }
  if (ctx.playbackKey) {
    call("dropPlayback", ctx.playbackKey).catch(() => {});
    ctx.playbackKey = null;
  }
}
function releaseViewer() {
  closeRecordingConfirm();
  const ctx = edit;
  window.ZipSequenceEditor?.destroy?.(ctx);
  releaseSequenceSource(ctx);
  viewerSession = null;
  if (cloudEditRequest) cloudEditRequest.cancelled = true;
  cloudEditRequest = null;
  const keys = new Set(cloudEditKeys);
  if (ctx?.cloudEditKey) keys.add(ctx.cloudEditKey);
  cloudEditKeys.clear();
  for (const key of keys) closeCloudEdit(key);
  edit = null;
}
function closeModal() {
  closeRecordingConfirm();
  viewerBackdropDown = null;
  const d = $("#modal");
  __zipMotion.cancel();
  if (modalName === "delete") {
    cancelDelete(deleteReview?.token);
    deleteReview = null;
    d.removeAttribute("aria-labelledby");
    d.removeAttribute("aria-describedby");
  }
  if (!d.open && modalName !== "delete") return;
  releaseViewer();
  modalName = "";
  document.body.append($("#toasts"));
  d.close();
  d.innerHTML = "";
  __zipMotion.restoreFocus();
}
function titlebar(title, sub = "", ic = "") {
  return `<div class="modalHead row">${ic ? bubble(ic) : ""}<div class="truncate"><h2 class="truncate">${esc(title)}</h2>${sub ? `<p class="truncate">${esc(sub)}</p>` : ""}</div><div class="spacer"></div>${tiny("close", "x", "Close")}</div>`;
}
const labels = {
  library: "On this PC",
  cloud: "Library",
  favorites: "Favorites",
  transfers: "Transfers",
  capture: "Capture studio",
  compress: "Compress video",
  settings: "Settings",
};
const navLabels = {
  library: "On this PC",
  cloud: "Library",
  favorites: "Favorites",
  transfers: "Transfers",
  capture: "Capture",
  compress: "Compress",
  settings: "Settings",
};
const browsing = () => ["library", "cloud", "favorites", "compress"].includes(tab);
const connected = () => !!S?.user;
const homeTab = () => connected() ? "cloud" : "library";
const remoteFavorites = () => tab === "cloud" && cloudFav && connected();
const visibleJobs = () => S.jobs.filter(active);
const replayLabel = (seconds) => `Save last ${Number(seconds || 30)}s`;
const clipNotice = (clips) => `${clips} stay on this PC until you choose Share on Zipline.`;
const processingJob = (id) => S.jobs.some((j) =>
  j.libraryId === id && !j.deleted && !j.exportOnly && active(j));
let transferSignals = new Map(), pulseStart = null, pulseTimer;
const transferPulseMs = 3600;
function stopTransferPulse() {
  clearTimeout(pulseTimer);
  pulseStart = null;
  const button = $('#nav button[data-id="transfers"].transferPulse');
  button?.classList.remove("transferPulse");
  button?.style.removeProperty("--attention-delay");
}
function transferAttention() {
  const next = new Map();
  let count = 0, fresh = false;
  for (const j of S.jobs) {
    const previous = transferSignals.get(j.id);
    if (!transferIssue(j)) {
      // Automatic preflight retries briefly clear the connection error.
      if (previous === "offline" && j.automatic && !j.deleted && ["Queued", "Preparing"].includes(j.stage))
        next.set(j.id, previous);
      continue;
    }
    count++;
    // Recheck keeps the old preview flag until the server replies.
    if (active(j) && j.preview === "failed" && (j.stage === "Queued" || previous === "rechecking")) {
      next.set(j.id, "rechecking");
      continue;
    }
    const signal = j.stage === "Waiting for connection" ? "offline"
      : ["Failed", "Interrupted"].includes(j.stage) ? "failure"
      : j.preview === "failed" ? "preview" : "error";
    if (signal !== previous) fresh = true;
    next.set(j.id, signal);
  }
  transferSignals = next;
  const now = performance.now();
  if (!count || tab === "transfers") {
    if (pulseStart !== null) stopTransferPulse();
  } else if (fresh) {
    clearTimeout(pulseTimer);
    pulseStart = now;
    pulseTimer = setTimeout(stopTransferPulse, transferPulseMs);
  }
  // Full renders (for example a navigation change) resume the same pulse.
  const elapsed = pulseStart === null ? transferPulseMs : now - pulseStart;
  return { count, fresh, delay: elapsed < transferPulseMs ? Math.floor(elapsed) : null };
}
function updateTransferNav() {
  // Job progress must leave hovered and focused navigation buttons mounted.
  const button = $('#nav button[data-id="transfers"]');
  if (!button) return;
  const { count, fresh, delay } = transferAttention(), activeCount = visibleJobs().length;
  const title = count
    ? `Transfers · ${count} unresolved ${count === 1 ? "issue" : "issues"} · ${activeCount} active`
    : labels.transfers;
  const badge = button.querySelector(".badge"), value = (count || activeCount).toLocaleString();
  if (badge.textContent !== value) badge.textContent = value;
  if (button.title !== title) {
    button.title = title;
    button.setAttribute("aria-label", title);
  }
  button.classList.toggle("transferAttention", count > 0);
  if (delay === null) return;
  if (!button.classList.contains("transferPulse")) {
    button.style.setProperty("--attention-delay", `-${delay}ms`);
    button.classList.add("transferPulse");
  } else if (fresh) {
    const pulse = button.getAnimations().find((animation) => animation.animationName === "transferGlow");
    if (pulse) pulse.currentTime = 0;
  }
}
function renderShell() {
  const activeScope = typeof scopeView === "string" ? scopeView : "all";
  const activeTab = remoteFavorites() ? "favorites" : tab;
  const railSmall = document.body.classList.contains("railSmall");
  const railToggle = $('[data-act="rail"]');
  const railLabel = railSmall ? "Expand sidebar" : "Collapse sidebar";
  $("#appVer").textContent = S?.version ? "v" + S.version : "";
  railToggle.setAttribute("aria-expanded", String(!railSmall));
  railToggle.setAttribute("aria-label", railLabel);
  railToggle.title = railLabel;
  const nav = (name, ic, count) =>
    `<button type="button" data-act="nav" data-id="${name}" class="${activeTab === name ? "active" : ""}" ${activeTab === name ? 'aria-current="page"' : ""} title="${esc(labels[name])}" aria-label="${esc(labels[name])}">${icon(ic, 17)}<span class="truncate navText">${navLabels[name]}</span><span class="spacer"></span>${count === undefined ? "" : `<span class="badge">${Number(count).toLocaleString()}</span>`}</button>`;
  const scopeRow = (id, label, count, dot = true) =>
    `<button type="button" data-act="scope" data-id="${id}" class="row${activeScope === id ? " active" : ""}" title="${label}" aria-label="${label}" aria-pressed="${activeScope === id}">${dot ? `<span class="statusDot ${id}" aria-hidden="true"></span>` : icon("layout-grid", 15)}<span class="truncate navText">${label}</span><span class="spacer"></span>${id === "all" ? "" : `<span class="badge">${Number(count).toLocaleString()}</span>`}</button>`;
  const typeRow = (id, label, ic, count = S.library.filter((f) => kind(f) === id).length) =>
    `<button type="button" data-act="filter" data-id="${id}" class="row${filter === id ? " on" : ""}" title="${label}" aria-label="${label}" aria-pressed="${filter === id}">${icon(ic, 15)}<span class="truncate navText">${label}</span><span class="spacer"></span>${id === "all" ? "" : `<span class="badge">${Number(count).toLocaleString()}</span>`}</button>`;
  const recording = capture && !capture.replay;
  const railKey = recording ? S.settings.bookmarkKey : S.settings.startReplayKey;
  const railName = recording ? "Add bookmark" : "Start replay";
  const actionLabel = recording ? railName
    : S.hotkeyError ? `${railName} · Check shortcuts`
    : !railKey ? `${railName} · Shortcut off` : railName;
  const bookmarkTitle = railKey && !S.hotkeyError ? `Add bookmark · ${railKey}` : "Add bookmark";
  const railTitle = recording ? bookmarkTitle : S.hotkeyError || (railKey
    ? `Start instant replay · ${railKey} · Selected source, game or active display`
    : `${railName} shortcut is off`);
  const railAction = recording ? "bookmark" : "quickStartReplay";
  const captureRow = capture?.replay ? "" :
    `<button type="button" class="row railReplay" data-act="${railAction}" title="${esc(railTitle)}" aria-label="${esc(actionLabel)}">${icon(recording ? "pin" : "history", 16)}<span class="truncate navText">${esc(actionLabel)}</span>${S.hotkeyError || !railKey ? "" : `<kbd>${esc(railKey)}</kbd>`}</button>`;
  const libraryRows =
    tab === "library"
      ? `<div class="navlabel">Status</div><div class="railStatus">${scopeRow("all", "All files", S.library.length, false)}${scopeRow("local", "Local only", S.library.filter((f) => !f.share).length)}${scopeRow("shared", "Shared", S.library.filter((f) => !!f.share).length)}</div>
    <div class="navlabel">Type</div><div class="railTypes">${typeRow("all", "All files", "layout-grid", S.library.length)}${typeRow("video", "Videos", "film")}${typeRow("image", "Images", "image")}${typeRow("audio", "Audio", "music")}${typeRow("other", "Other", "file")}</div>`
      : "";
  const remoteCount = S.user ? (stats ? Number(stats.filesUploaded || 0) : undefined) : Number(cloud.total || 0);
  const favoriteCount = S.user
    ? (stats?.favoriteFiles == null ? undefined : Number(stats.favoriteFiles))
    : S.library.filter((f) => f.favorite).length;
  $("#nav").innerHTML =
    `<div class="navlabel">Workspace</div>${nav("cloud", "cloud", remoteCount)}${nav("library", "layout-grid", S.library.length)}${nav("favorites", "heart", favoriteCount)}${nav("transfers", "arrow-up-down", 0)}
    <div class="navlabel">Tools</div>${nav("capture", "video")}${nav("compress", "sliders-horizontal")}${libraryRows}`;
  updateTransferNav();
  $("#foot").innerHTML =
    captureRow +
    nav("settings", "settings") +
    `<button type="button" class="profile" data-act="account" title="${esc(S.user?.name || "Local profile")}" aria-label="${esc(S.user?.name || "Local profile")}"><span class="avatar ${S.user ? "signed" : ""}">${S.user ? esc(S.user.name[0].toUpperCase()) : icon("user-round", 16)}</span><span class="profileName"><span class="truncate">${esc(S.user?.name || "Local profile")}</span><small class="truncate">${S.user ? esc(new URL(S.settings.server).host) : "Connect account"}</small></span><span class="spacer"></span>${icon("chevron-right", 13)}</button>`;
  $("#storage").innerHTML = S.user
    ? `<div class="server"><div class="row"><i class="dot accent"></i><h4>Zipline cloud</h4></div>${stats ? `<strong>${size(stats.storageUsed)}</strong><small>${Number(stats.filesUploaded)} files · ${Number(stats.views).toLocaleString()} views</small>` : `<small>${esc(S.user.name)}</small>`}</div>`
    : "";
  $("main > header").hidden = !capture && !browsing();
  $("#searchBox").hidden = !browsing();
  $("#pageLabel").textContent = "";
  $("#pageLabel").hidden = true;
  $("#query").placeholder =
    remoteFavorites() || tab === "favorites"
      ? "Search Favorites"
      : tab === "cloud"
        ? "Search Library"
        : "Search local files";
  $("#recordAction").innerHTML = capture
    ? `<div class="row recControls">${recording
      ? btn("bookmark", "Add bookmark", "pin", "primary small", "", bookmarkTitle)
      : ""}${btn("stopCapture", (capture.replay ? "Stop replay" : "Stop") + " <span id=\"timer\">" + fmt((Date.now() - capture.started) / 1000) + "</span>", "square", "live small", "", capture.replay ? "Stop replay" : "Stop and save recording")}</div>`
    : "";
  refreshRecord();
}
function renderReplayOffer() {
  const main = $("main");
  const page = $("#page");
  if (!main || !page) return;
  let offer = $("#replayOffer");
  if (!offer) {
    offer = document.createElement("div");
    offer.id = "replayOffer";
    offer.hidden = true;
    main.insertBefore(offer, page);
  }
  if (!replayOffer || capture) {
    offer.hidden = true;
    offer.innerHTML = "";
    return;
  }
  const { profile, sourceName } = replayOffer;
  const title = String(sourceName || "").trim();
  const windowName =
    title && title.toLowerCase() !== String(profile).trim().toLowerCase() ? " · " + esc(title) : "";
  const html = `<span class="truncate replayOfferProfile">Replay available</span><span class="truncate replayOfferSource">${esc(profile)}${windowName}</span><span class="replayOfferActions">${btn("reviewReplay", "Review", "video", "secondary small")}${tiny("dismissReplay", "x", "Dismiss")}</span>`;
  if (offer.innerHTML !== html) offer.innerHTML = html;
  offer.hidden = false;
}
let recordTimer = null;
let inTray = false, pendingJobs = null, pendingLibrary = null, pendingUpload = false;
function refreshRecord() {
  clearTimeout(recordTimer);
  recordTimer = null;
  if (!capture || inTray || document.hidden) return;
  const elapsed = Math.max(0, Date.now() - capture.started);
  const now = fmt(elapsed / 1000);
  for (const el of $$("#timer, #page .captureLive .liveClock h1")) {
    if (el.textContent !== now) el.textContent = now;
  }
  recordTimer = setTimeout(refreshRecord, 1000 - (elapsed % 1000));
}
function resumeView() {
  refreshRecord();
  if (inTray || document.hidden || !S) return;
  // Each event contains the complete list. Render the newest state once
  // instead of replaying every progress change since the window was hidden.
  const jobs = pendingJobs, files = pendingLibrary, uploaded = pendingUpload;
  pendingJobs = pendingLibrary = null;
  pendingUpload = false;
  if (files) receive("library", files);
  if (jobs) receive("jobs", jobs);
  refreshLocal();
  if (uploaded) {
    go(refreshStats);
    refreshCloudAfterUpload();
  }
}
document.addEventListener("visibilitychange", resumeView);
// Explorer can remove imports from any folder. Recheck on return without
// polling every file or refreshing the grid when nothing has changed.
let checkingLocal = false;
function refreshLocal() {
  if (!S?.library.length || checkingLocal || inTray || document.hidden) return;
  checkingLocal = true;
  go(() => call("refreshLocal").finally(() => { checkingLocal = false; }));
}
window.addEventListener("focus", refreshLocal);
function empty(ic, title, text, cta = "") {
  return `<div class="empty">${bubble(ic)}<h2>${esc(title)}</h2><p>${esc(text)}</p>${cta}</div>`;
}
function welcome() {
  const secondary = (act, ic, label) => btn(act, label, ic, "ghost");
  return `<div class="libraryStart">
  <svg class="filmstrip" viewBox="0 0 112 70" fill="none" aria-hidden="true">
    <rect class="filmEdge filmBack" x="4" y="4" width="64" height="36" rx="2"/>
    <path class="filmHole" d="M10 8h3v2h-3zM18 8h3v2h-3zM26 8h3v2h-3zM34 8h3v2h-3zM42 8h3v2h-3zM50 8h3v2h-3zM58 8h3v2h-3zM10 34h3v2h-3zM18 34h3v2h-3zM26 34h3v2h-3zM34 34h3v2h-3zM42 34h3v2h-3zM50 34h3v2h-3zM58 34h3v2h-3z"/>
    <rect class="filmEdge filmFront" x="44" y="28" width="64" height="36" rx="2"/>
    <path class="filmHole" d="M50 32h3v2h-3zM58 32h3v2h-3zM66 32h3v2h-3zM74 32h3v2h-3zM82 32h3v2h-3zM90 32h3v2h-3zM98 32h3v2h-3zM50 58h3v2h-3zM58 58h3v2h-3zM66 58h3v2h-3zM74 58h3v2h-3zM82 58h3v2h-3zM90 58h3v2h-3zM98 58h3v2h-3z"/>
    <path class="filmTriangle" d="M70 39.5 82 46 70 52.5Z"/>
  </svg>
  <h2>Drop clips here</h2>
  <p>Replays, recordings and imports stay on this PC until you share them.</p>
  ${btn("import", 'Browse files <kbd aria-hidden="true">Ctrl+O</kbd>', "plus", "primary")}
  <div class="secondaryActions">${S.user ? btn("nav", "Library", "cloud", "ghost", "cloud") : secondary("account", "cloud", "Connect Zipline")}<span class="actionDivider" aria-hidden="true"></span>${secondary("watch", "folder-plus", "Watch folder")}<span class="actionDivider" aria-hidden="true"></span>${secondary("paste", "clipboard-paste", "Paste")}<span class="actionDivider" aria-hidden="true"></span>${secondary("compressPick", "sliders-horizontal", "Compress video")}</div>
</div>`;
}
// Match only the desktop writer's suffixes. The editable title and filename stay intact.
function displayTitle(name) {
  const highlight = /^(.+) - (Highlight (?:0[1-9]|[1-9]\d|1\d\d|200))(?: [a-f0-9]{32})?\.mp4$/i.exec(name);
  const capture = /^(.+?)( replay)? (\d{4}-\d\d-\d\d) (\d\d-\d\d-\d\d) [a-f0-9]{5}$/i.exec(
    highlight ? highlight[1] : /\.mp4$/i.test(name) ? name.slice(0, -4) : "",
  );
  if (!capture) return highlight && / [a-f0-9]{32}\.mp4$/i.test(name)
    ? `${highlight[1]} · ${highlight[2]}` : name;
  const [, game, replay, date, time] = capture;
  return `${game} · ${highlight?.[2] || (replay ? "Replay" : "Recording")} · ${date} ${time.replaceAll("-", ":")}`;
}
function isRecording(f) {
  if (kind(f) !== "video" || f.temporary || typeof f.name !== "string") return false;
  const name = f.name;
  const highlight = /^(.+) - (Highlight (?:0[1-9]|[1-9]\d|1\d\d|200))(?: [a-f0-9]{32})?\.mp4$/i.exec(name);
  const capture = /^(.+?)( replay)? (\d{4}-\d\d-\d\d) (\d\d-\d\d-\d\d) [a-f0-9]{5}$/i.exec(
    highlight ? highlight[1] : /\.mp4$/i.test(name) ? name.slice(0, -4) : "",
  );
  if (highlight || capture?.[2] || / - Edited(?:\s|\.|$)/i.test(name)) return false;
  if (/ - (?:original|high|balanced|compact|discord|custom) [a-f0-9]{6}(?:\.|$)/i.test(name)) return false;
  const exportOnly = /^(.*) [a-f0-9]{6}\.[^.]+$/i.exec(name);
  if (exportOnly && /^(.+?)( replay)? (\d{4}-\d\d-\d\d) (\d\d-\d\d-\d\d) [a-f0-9]{5}$/i.test(exportOnly[1])) return false;
  return f.recording === true || !!capture;
}
// Keep the decoded poster, never the player or the card it came from. A
// Zipline cover can be a full-size screenshot, so shrink large stills first.
const posters = new Map(), posterPixelLimit = 16 * 1024 * 1024;
let posterPixels = 0;
function forgetPoster(path) {
  const prior = posters.get(path);
  if (!prior) return;
  posterPixels -= prior.pixels;
  posters.delete(path);
}
function keepPoster(path, version, img, animated) {
  if (!img.isConnected || !img.naturalWidth || !img.naturalHeight) return;
  const w = img.naturalWidth, h = img.naturalHeight;
  let node = img, pixels = w * h;
  if (!animated && pixels > 576 * 324) {
    const canvas = document.createElement("canvas"), scale = Math.min(576 / w, 576 / h);
    canvas.width = Math.max(1, Math.round(w * scale));
    canvas.height = Math.max(1, Math.round(h * scale));
    canvas.setAttribute("aria-hidden", "true");
    const context = canvas.getContext("2d");
    if (!context) return;
    context.drawImage(img, 0, 0, canvas.width, canvas.height);
    pixels = canvas.width * canvas.height;
    node = canvas;
  }
  if (pixels > posterPixelLimit / 4) return;
  forgetPoster(path);
  posters.set(path, { node, version, pixels, time: performance.now() });
  posterPixels += pixels;
  while (posterPixels > posterPixelLimit || posters.size > 120)
    forgetPoster(posters.keys().next().value);
}
function mountPosters() {
  const files = new Map(records.map((f) => [f.id, f]));
  for (const img of $$(".mediaGrid .poster img")) {
    const f = files.get(img.parentElement.dataset.id);
    const path = `/media/${f.cloud ? "cover" : "thumb"}/${encodeURIComponent(f.id)}`;
    const version = JSON.stringify([f.cloud && cloudAccount(), f.stored, f.thumb, f.created, f.size, f.type]);
    const entry = posters.get(path);
    if (entry && entry.version === version && performance.now() - entry.time < 600000) {
      posters.delete(path);
      posters.set(path, entry);
      img.replaceWith(entry.node);
      continue;
    }
    forgetPoster(path);
    const animated = f.cloud && !f.thumb && /^image\/(gif|webp|apng)$/i.test(f.type);
    img.addEventListener("load", () => keepPoster(path, version, img, animated), { once: true });
    img.src = path;
  }
}
// An image left in a detached grid would keep all its siblings alive too.
new MutationObserver((changes) => {
  for (const change of changes) for (const old of change.removedNodes) {
    if (old.classList?.contains("mediaGrid"))
      old.querySelectorAll(".poster img, .poster canvas").forEach((node) => node.remove());
  }
}).observe($("#page"), { childList: true });
function card(f) {
  const k = kind(f),
    title = esc(displayTitle(f.name)),
    id = esc(f.id),
    link = f.cloud || f.share,
    busy = !f.cloud && processingJob(f.id),
    copyUrl = f.cloud ? f.url : f.share?.url;
  const statusText = f.cloud ? "Cloud" : f.share ? "Shared" : "Local";
  const statusCls = f.cloud ? "cloud" : f.share ? "shared" : "local";
  const secondary = [
    f.game,
    f.cloud
      ? `${Number(f.views || 0)} ${Number(f.views || 0) === 1 ? "view" : "views"}`
      : k === "video" && !f.cloud && f.duration
        ? fmt(f.duration)
        : "",
  ]
    .filter(Boolean)
    .join(" · ");
  const thumbnail = k === "image" || (k === "video" && (!f.cloud || f.thumb));
  const thumb =
    thumbnail && !f.limited
      ? '<img loading="lazy" decoding="async" alt="">'
      : "";
  const actions =
    (k === "video" && tab !== "library"
      ? `<button type="button" class="ghost small clipEdit" data-act="edit" data-id="${id}" title="Edit clip" aria-label="Edit clip">${icon("scissors")}Edit</button>`
      : "") +
    (copyUrl ? tiny("copy", "link", "Copy link", f.id) : "") +
    tiny(
      "fav",
      "heart",
      f.favorite ? "Remove from favorites" : "Add to favorites",
      f.id,
      f.favorite ? "liked" : "",
    ) + tiny("more", "ellipsis", "More actions", f.id);
  const extension = f.name.includes(".")
    ? f.name.split(".").pop().toUpperCase().slice(0, 6)
    : k.toUpperCase();
  const typeLabel = k === "image" ? "Image" : k === "audio" ? "Audio" : extension;
  const overType =
    k === "video"
      ? '<span class="overType" hidden></span>'
      : `<span class="overType">${icon(symbols[k], 14)}${esc(typeLabel)}</span>`;
  const recording = isRecording(f) ? '<span class="recordingBadge">RECORDING</span>' : "";
  const sizeMeta = esc(size(f.size));
  return `<article class="card" data-file="${id}">
    <button class="poster" data-act="open" data-id="${id}" aria-label="Open ${title}"${busy ? ' aria-busy="true"' : ""}>
      <span class="filetype">${icon(symbols[k], 36)}</span>${thumb}
      ${overType}
      ${k === "video" && !f.cloud ? `<span class="duration" ${f.duration ? "" : "hidden"}>${f.duration ? fmt(f.duration) : ""}</span>` : ""}
      ${link ? `<span class="flag">${icon("cloud", 15)}</span>` : ""}
      ${f.cloud ? "" : `<span class="clipProcessing" role="status"${busy ? "" : " hidden"}>${icon("loader-circle", 17)}Processing</span>`}
    </button>
    <div class="cardInfo"><div class="cardText"><button class="name truncate" data-act="open" data-id="${id}" title="${title}">${title}</button>
    <div class="smalltext truncate">${esc(secondary)}<span class="gridMeta">${secondary ? " · " : ""}${esc(when(f.created))} · ${sizeMeta}</span></div>${layout === "grid" ? recording : ""}</div>
    <span class="metaCol metaSize row">${layout === "list" ? `<span class="truncate">${sizeMeta}</span>${recording}` : sizeMeta}</span>
    <span class="metaCol metaDate">${esc(when(f.created))}</span>
    <span class="metaCol metaStatus"><span class="statusBadge ${statusCls}">${statusText}</span></span>
    <div class="row cardActions">${actions}</div></div>${mediaSelection.check(f)}</article>`;
}
function pageTitle(name, extra = "", count = null) {
  return `<div class="pageTop"><h1>${esc(name)}</h1>${count !== null ? `<span class="count">${Number(count).toLocaleString()}</span>` : ""}<div class="spacer"></div>${extra}</div>`;
}
const gameName = (name) => String(name || "").trim().replace(/\s+/g, " ");
const gameKey = (name) => gameName(name).toLowerCase();
const matchesType = (f) => filter === "all" || kind(f) === filter;
function localFiles() {
  const q = $("#query").value.toLowerCase().trim();
  return S.library.filter((f) =>
    (tab !== "library" || scopeView === "all" ||
      (scopeView === "favorites" && f.favorite) ||
      (scopeView === "local" && !f.share) ||
      (scopeView === "shared" && !!f.share)) &&
    (tab !== "favorites" || f.favorite) &&
    (tab !== "compress" || kind(f) === "video") &&
    (!q || [f.name, f.game, f.type].join(" ").toLowerCase().includes(q)));
}
function gamePicker() {
  const label = esc(selectedGame || "Games");
  return `<div class="gamePicker">
    <button type="button" class="gameTrigger secondary${selectedGame ? " on" : ""}" data-act="games" aria-expanded="false" aria-controls="gameMenu" title="${selectedGame ? "Games · " : ""}${label}">${icon("gamepad-2", 16)}<span class="truncate">${label}</span>${icon("chevron-down", 14)}</button>
    <div class="gameMenu" id="gameMenu" role="group" aria-label="Filter by game" hidden></div></div>`;
}
function closeGames(focus = false) {
  const menu = $("#gameMenu");
  if (!menu || menu.hidden) return;
  menu.hidden = true;
  menu.replaceChildren();
  $(".gameTrigger").setAttribute("aria-expanded", "false");
  if (focus) $(".gameTrigger").focus();
}
function gameOptions(menu, files) {
  const groups = new Map();
  let total = 0;
  for (const f of files) {
    if (!matchesType(f)) continue;
    total++;
    const key = gameKey(f.game);
    if (!key) continue;
    if (!groups.has(key)) groups.set(key, { name: gameName(f.game), count: 0 });
    groups.get(key).count++;
  }
  const games = [...groups.values()].sort((a, b) => a.name.localeCompare(b.name));
  const option = ({ name, count }) => {
    const on = gameKey(name) === gameKey(selectedGame), label = esc(name || "All games");
    return `<button type="button" data-act="gameFilter" data-id="${esc(name)}" class="gameOption${on ? " on" : ""}" aria-pressed="${on}" title="${label}"><span class="truncate">${label}</span><span class="badge">${count.toLocaleString()}</span></button>`;
  };
  menu.innerHTML = (games.length > 12
    ? '<input type="search" class="gameSearch" placeholder="Find a game" aria-label="Find a game">' : "") +
    option({ name: "", count: total }) + '<div class="gameList"></div>';
  const search = menu.querySelector(".gameSearch"), list = menu.querySelector(".gameList");
  const show = (start = 0) => {
    const q = gameKey(search?.value);
    const matches = q ? games.filter((g) => gameKey(g.name).includes(q)) : games;
    const end = Math.min(start + 40, matches.length);
    list.innerHTML = matches.slice(start, end).map(option).join("") ||
      `<small class="gameStatus">${games.length ? "No matching games" : "No games detected"}</small>`;
    if (matches.length > 40) {
      list.insertAdjacentHTML("beforeend", `<div class="row between">
        <button type="button" class="ghost icon" aria-label="Previous games" ${start ? "" : "disabled"}>${icon("chevron-left")}</button>
        <small>${start + 1} to ${end} of ${matches.length}</small>
        <button type="button" class="ghost icon" aria-label="Next games" ${end < matches.length ? "" : "disabled"}>${icon("chevron-right")}</button></div>`);
      list.querySelectorAll(".row button").forEach((b, i) => b.onclick = () => {
        show(start + (i ? 40 : -40));
        list.querySelector("button")?.focus();
      });
    }
  };
  show();
  search?.addEventListener("input", () => show());
  (search || menu.querySelector(".on") || menu.querySelector("button")).focus();
}
async function toggleGames(trigger) {
  const menu = $("#gameMenu");
  if (!menu.hidden) return closeGames(true);
  trigger.setAttribute("aria-expanded", "true");
  menu.hidden = false;
  menu.scrollTop = 0;
  if (tab !== "cloud") return gameOptions(menu, localFiles());
  if (!gameIndex) {
    menu.innerHTML = '<small class="gameStatus" role="status"></small>';
    const status = menu.firstElementChild;
    try {
      const files = await scanGames(status);
      if (!files || !status.isConnected) return;
      gameIndex = { files };
    } catch (e) {
      if (status.isConnected) status.textContent = "Couldn’t load games. " + e.message + " Reopen to retry.";
      return;
    }
  }
  gameOptions(menu, gameIndex.files);
}
function library() {
  endHover();
  const remote = tab === "cloud";
  const activeScope = typeof scopeView === "string" ? scopeView : "all";
  const focused = document.activeElement;
  const focusSelector =
    focused &&
    !focused.closest?.("#nav,#foot") &&
    focused.matches?.('[data-act="scope"],[data-act="filter"]')
      ? `[data-act="${focused.dataset.act}"][data-id="${focused.dataset.id}"]`
      : "";
  const q = $("#query").value.toLowerCase().trim();
  if (remote && selectedGame && gameIndex) {
    cloud = gamePage(cloudPage);
    cloudPage = Math.min(cloudPage, cloud.pages);
  }
  const base = remote ? cloud.items : localFiles();
  records = remote && selectedGame && gameIndex ? base : visibleRecords(base);
  syncViewerNav();
  const filters =
    tab === "compress"
      ? '<span class="muted smalltext">Choose a video to make a smaller copy.</span>'
      : [
          ["all", "All files"],
          ["video", "Videos"],
          ["image", "Images"],
          ["audio", "Audio"],
          ["other", "Other"],
        ]
          .map(([key, label]) =>
            btn("filter", label, "", "filter " + (key === filter ? "on" : ""), key),
          )
          .join("");
  const totalBytes = records.reduce((sum, f) => sum + (Number(f.size) || 0), 0);
  const head =
    tab === "library"
      ? `<div class="pageTop libraryHead"><h1>On this PC</h1><div class="segment scopeTabs">${[
          ["all", "All"],
          ["local", "Local only"],
          ["shared", "Shared"],
          ["favorites", "Favorites"],
        ]
          .map(([key, label]) =>
            btn("scope", label, "", key === activeScope ? "on" : "", key),
          )
          .join("")}</div><span class="librarySummary">${records.length.toLocaleString()} ${
            records.length === 1 ? "item" : "items"
          }${records.length ? " · " + esc(size(totalBytes)) : ""}</span>${
            S.library.length
              ? `<div class="spacer"></div>${btn(
                  "watch",
                  S.settings.watch ? "Watching folder" : "Watch folder",
                  "folder",
                  "ghost small",
                )}<button type="button" class="primary" data-act="import" id="add">${icon("plus")}Add files</button>`
              : ""
          }</div>`
      : pageTitle(
          remoteFavorites() ? "Favorites" : labels[tab],
          remote
            ? `<div class="row">${btn("cloudFav", "Favorites", "heart", cloudFav ? "liked" : "secondary")}${tiny("refresh", "refresh-cw", "Refresh")}</div>${S.user ? btn("import", "Add files", "plus", "secondary") : ""}`
            : tab === "favorites"
              ? btn("import", "Add files", "plus", "secondary")
              : tab === "compress"
                ? btn("compressPick", "Choose a video", "plus", "secondary")
                : "",
          base.length || remote || selectedGame ? (remote ? cloud.total : selectedGame ? records.length : base.length) : null,
        );
  if (remote && !S.user) {
    $("#page").innerHTML =
      head +
      empty(
        "cloud",
        "Connect your Zipline",
        "See your uploaded files, copy links and manage your Library here.",
        btn("account", "Connect Zipline", "cloud", "primary"),
      );
    if (focusSelector) $("#page " + focusSelector)?.focus();
    return;
  }
  const actions = `<div class="toolbar${tab === "library" ? " libraryBar" : ""}">${filters}<div class="spacer"></div>${mediaSelection.tools()}${tab === "compress" ? "" : gamePicker()}
  ${select(
    "sort",
    [
      ["new", "Newest first"],
      ["old", "Oldest first"],
      ["size", "Largest first"],
      ["name", "Name A to Z"],
    ],
    sort,
    'class="sort" aria-label="Sort"',
  )}
  <div class="segment">${tiny("layout", "layout-grid", "Grid view", "grid", layout === "grid" ? "on" : "")}${tiny("layout", "list", "List view", "list", layout === "list" ? "on" : "")}</div></div>`;
  if (tab === "library" && !S.library.length && !q && !selectedGame && filter === "all" && activeScope === "all") {
    $("#page").innerHTML = head + actions + welcome();
    if (focusSelector) $("#page " + focusSelector)?.focus();
    return;
  }
  const footer =
    remote && cloud.pages > 1
      ? `<div class="row pagination">${cloudPage > 1 ? btn("prev", "Previous", "chevron-left", "small") : ""}<small>Page ${cloudPage} of ${cloud.pages}${selectedGame ? "" : " · Filters and sorting apply to this page"}</small>${cloudPage < cloud.pages ? btn("next", "Next", "chevron-right", "small") : ""}</div>`
      : "";
  const blank =
    q || selectedGame || filter !== "all" || (tab === "library" && activeScope !== "all")
      ? empty(
          "search",
          "No matching files",
          "Adjust your search or filters.",
          btn("reset", "Clear filters", "x", "secondary"),
        )
      : tab === "favorites"
        ? empty(
            "heart",
            "No favorites on this PC yet",
            "Select the heart on a file on this PC to find it here.",
            btn("nav", "Browse local files", "layout-grid", "secondary", "library"),
          )
        : tab === "compress"
          ? empty(
              "sliders-horizontal",
              "Choose a video to compress",
              "Add an existing recording or capture your next game.",
              btn("compressPick", "Choose a video", "plus", "primary"),
            )
          : remoteFavorites()
            ? empty(
                "heart",
                "No Library favorites yet",
                "Select the heart on a Library file to find it here.",
                btn("cloudFav", "Browse Library", "layout-grid", "secondary"),
              )
            : empty(
                "cloud",
                "No files in Library yet",
                "Add files from On this PC to see them here.",
                btn("import", "Add files", "plus", "primary"),
              );
  $("#page").innerHTML =
    head +
    actions +
    (records.length
      ? `<div class="mediaGrid ${layout}">${records.map(card).join("")}</div>`
      : blank) +
    footer;
  if (records.length) mountPosters();
  mediaSelection.sync();
  if (focusSelector) $("#page " + focusSelector)?.focus();
}
function visibleRecords(base) {
  const ts = (f) => +new Date(f.created);
  const game = gameKey(selectedGame);
  return base.filter((f) => matchesType(f) && (!game || gameKey(f.game) === game)).sort((a, b) =>
    sort === "old"
      ? ts(a) - ts(b)
      : sort === "size"
        ? b.size - a.size
        : sort === "name"
          ? a.name.localeCompare(b.name)
          : ts(b) - ts(a),
  );
}
// Zipline accepts a single search field per request. Try the original title
// first, then the short name if there were no matches. Keep pagination on the
// field that produced the first page, including during a Games scan.
async function fetchCloudPage(page) {
  const search = $("#query").value.trim(), favorite = cloudFav, request = cloudReq;
  const key = JSON.stringify([cloudAccount(), search, favorite]);
  const lookup = (field) => call("cloud", { page, search, field, favorite });
  if (page > 1 && search && storedSearch === key) return lookup("name");
  const result = await lookup("originalName");
  if (page !== 1 || request !== cloudReq) return result;
  storedSearch = "";
  if (!search || result.items.length) return result;
  const fallback = await lookup("name");
  if (request === cloudReq) storedSearch = key;
  return fallback;
}
// Only an explicit Games request scans across pages. Keep metadata in memory for
// the current query, and stop scheduling requests as soon as its UI goes away.
const cloudAccount = () => JSON.stringify([S.settings.server, S.user?.id, S.user?.name]);
async function scanGames(status) {
  const req = cloudReq, account = cloudAccount(), files = new Map();
  const current = () => status.isConnected && req === cloudReq && tab === "cloud" &&
    S.user && account === cloudAccount();
  let pages = 1;
  for (let page = 1; page <= pages; page++) {
    if (!current()) return;
    status.textContent = page === 1 ? "Finding games…" : `Finding games · Page ${page} of ${pages}`;
    const result = await fetchCloudPage(page);
    if (!current()) return;
    const { items, pages: count, total } = result || {};
    if (!Array.isArray(items) || !Number.isSafeInteger(count) || count < 0 ||
        !Number.isSafeInteger(total) || total < 0 || (!count && (items.length || total)) ||
        items.some((f) => !f || typeof f.id !== "string" || !f.id || typeof f.name !== "string" ||
          (f.type != null && typeof f.type !== "string") || (f.game != null && typeof f.game !== "string")))
      throw Error("Zipline returned invalid file metadata.");
    if (count > 2000 || files.size + items.length > 120000 || total > 120000)
      throw Error("Too many files in Library. Narrow your search first.");
    if ((page > 1 && count !== pages) || (!items.length && (total || pages > 1)))
      throw Error("The Library file list changed. Refresh and try again.");
    pages = count;
    for (const f of items) files.set(f.id, f);
  }
  return [...files.values()];
}
function gamePage(page) {
  // Filter and sort before slicing. Reuse the order when the viewer steps
  // through several result pages looking for the next playable file.
  const key = JSON.stringify([selectedGame, filter, sort]);
  if (gameIndex.order !== key) {
    gameIndex.results = visibleRecords(gameIndex.files);
    gameIndex.order = key;
  }
  const files = gameIndex.results;
  const pages = Math.max(1, Math.ceil(files.length / 60));
  const start = (Math.min(page, pages) - 1) * 60;
  return { items: files.slice(start, start + 60), total: files.length, pages };
}
// Show a recently visited grid in the same frame as the tab change. Always
// check Zipline again, and keep search and full-library game scans separate.
const recentPages = new Map(), loadingPages = new Map();
function clearPageCache() {
  recentPages.clear();
  loadingPages.clear();
}
function clearPreviewCache() {
  clearPageCache();
  storedSearch = "";
  posters.clear();
  posterPixels = 0;
}
async function requestGrid(key, page) {
  if (!key) return fetchCloudPage(page);
  if (loadingPages.has(key)) return loadingPages.get(key);
  const pending = fetchCloudPage(page);
  loadingPages.set(key, pending);
  try {
    return await pending;
  } finally {
    if (loadingPages.get(key) === pending) loadingPages.delete(key);
  }
}
function deletionView() {
  // A cached grid may render before the previous search field is cleared.
  // That field only affects the visible files during a cloud search.
  const query = $("#query").value.trim();
  return JSON.stringify([
    tab, cloudPage, query, tab === "cloud" && query ? storedSearch : "", selectedGame, filter,
    scopeView, sort, layout, cloudFav, cloudAccount(),
  ]);
}
function rememberDeletionScroll(id) {
  const page = $("#page");
  if (!page || deletionScroll) return null;
  const state = {
    id,
    view: deletionView(),
    top: page.scrollTop,
    current: page.scrollTop,
    page,
    manual: false,
    automaticPage: false,
    rendering: false,
    done: false,
    reload: null,
    card: [...page.querySelectorAll(".card[data-file]")]
      .find((el) => el.dataset.file === String(id)) || null,
  };
  deletionScroll = state;
  ++cloudReq;
  clearPageCache();
  if (state.card) state.card.hidden = true;
  const scroll = () => {
    if (state.done || state.rendering) return;
    if (page.scrollTop !== state.current) state.manual = true;
    state.current = page.scrollTop;
  };
  page.addEventListener("scroll", scroll);
  state.cleanup = () => page.removeEventListener("scroll", scroll);
  return state;
}
function renderDeletion(state, render) {
  if (deletionScroll !== state) return;
  const page = state.page, top = page.scrollTop;
  state.rendering = true;
  try {
    render();
    if (deletionScroll !== state) return;
    state.card = [...page.querySelectorAll(".card[data-file]")]
      .find((el) => el.dataset.file === String(state.id)) || null;
    if (state.card) state.card.hidden = true;
    page.scrollTop = Math.min(top, Math.max(0, page.scrollHeight - page.clientHeight));
    state.current = page.scrollTop;
  } finally {
    state.rendering = false;
  }
}
function abandonDeletionScroll() {
  const state = deletionScroll;
  if (!state) return;
  deletionScroll = null;
  state.done = true;
  ++cloudReq;
  clearPageCache();
  state.cleanup();
  if (state.card?.isConnected) state.card.hidden = false;
}
function finishDeletionScroll(state, deleted = true) {
  if (!state || deletionScroll !== state) return;
  deletionScroll = null;
  ++cloudReq;
  clearPageCache();
  const page = state.page;
  const sameView = page === $("#page") && deletionView() === state.view;
  if (sameView) {
    state.card = [...page.querySelectorAll(".card[data-file]")]
      .find((el) => el.dataset.file === String(state.id)) || null;
    if (state.card) state.card.hidden = deleted;
  }
  const restore = () => {
    if (state.done || state.manual || page !== $("#page") || deletionView() !== state.view) return;
    page.scrollTop = Math.min(state.top, Math.max(0, page.scrollHeight - page.clientHeight));
    state.current = page.scrollTop;
  };
  if (sameView && !state.manual) {
    restore();
    queueMicrotask(() => {
      restore();
      queueMicrotask(() => {
        restore();
        state.done = true;
        state.cleanup();
      });
    });
  } else {
    state.done = true;
    state.cleanup();
  }
}
function restoreDeletionFocus(origin, index, id) {
  if (tab !== origin || $("#modal").open) return;
  const active = document.activeElement;
  if (active !== document.body && active?.isConnected &&
      active.closest?.(".card")?.dataset.file !== String(id)) return;
  const cards = $$(".card:not([hidden]) .poster");
  (cards[Math.min(index, cards.length - 1)] || $("#page")).focus({ preventScroll: true });
}
async function loadCloud(owner = null, force = false) {
  if (tab !== "cloud") return null;
  if (owner && deletionScroll !== owner) return null;
  if (deletionScroll && deletionScroll.view !== deletionView()) {
    abandonDeletionScroll();
    if (owner) return null;
  }
  const deletion = deletionScroll;
  if (deletion?.reload && !force) return deletion.reload;
  const request = loadCloudRequest(deletion);
  if (deletion && deletionScroll === deletion) {
    deletion.reload = request;
    const clear = () => {
      if (deletion.reload === request) deletion.reload = null;
    };
    request.then(clear, clear);
  }
  return request;
}
async function loadCloudRequest(deletion) {
  if (tab !== "cloud") return null;
  clearTimeout(searchTimer);
  gameIndex = null;
  const req = ++cloudReq;
  const account = cloudAccount();
  const title = remoteFavorites() ? "Favorites" : "Library";
  const preserving = !!deletion && deletion.view === deletionView();
  if (!S.user) {
    selectedGame = "";
    cloud = { items: [], pages: 1, total: 0 };
    library();
    return null;
  }
  const clearGame = selectedGame ? btn("gameFilter", "All games", "x", "secondary small") : "";
  const key = !selectedGame && !$("#query").value.trim()
    ? JSON.stringify([account, cloudPage, cloudFav]) : "";
  const cached = recentPages.get(key);
  const warm = cached && performance.now() - cached.time < 300000;
  if (warm && !preserving) {
    cloud = cached.page;
    library();
  } else if (!preserving) $("#page").innerHTML = pageTitle(title, clearGame) + spinner();
  const current = () => tab === "cloud" && req === cloudReq && S.user &&
    account === cloudAccount() && deletionScroll === deletion &&
    (!deletion || deletion.view === deletionView());
  try {
    if (selectedGame) {
      const progress = preserving ? document.createElement("span") : $("#page .loading span");
      if (!progress) return null;
      if (preserving) {
        progress.hidden = true;
        deletion.page.append(progress);
      }
      progress.setAttribute("role", "status");
      try {
        const files = await scanGames(progress);
        if (!files || !current() || !progress.isConnected) return null;
        gameIndex = { files };
        cloud = gamePage(cloudPage);
        if (cloudPage > cloud.pages) {
          const fallback = preserving && deletion.automaticPage;
          if (!fallback) abandonDeletionScroll();
          cloudPage = cloud.pages;
          if (fallback) deletion.view = deletionView();
        }
        if (preserving) renderDeletion(deletion, library);
        else library();
        return cloud;
      } finally {
        if (preserving) progress.remove();
      }
    }
    const requestedPage = cloudPage;
    const result = await requestGrid(key, requestedPage);
    if (!current()) return null;
    if (requestedPage > Math.max(1, result.pages)) {
      const fallback = preserving && deletion.automaticPage;
      if (!fallback) abandonDeletionScroll();
      cloudPage = Math.max(1, result.pages);
      if (fallback) deletion.view = deletionView();
      return loadCloud(deletion, true);
    }
    if (key) {
      recentPages.delete(key);
      recentPages.set(key, { page: result, time: performance.now() });
      if (recentPages.size > 6) recentPages.delete(recentPages.keys().next().value);
    }
    if (warm && !preserving && JSON.stringify(cloud) === JSON.stringify(result)) return result;
    cloud = result;
    if (preserving) renderDeletion(deletion, library);
    else library();
    return result;
  } catch (e) {
    if (!current()) return null;
    recentPages.delete(key);
    if (preserving) {
      report(e);
      return null;
    }
    $("#page").innerHTML =
      pageTitle(title, clearGame) +
      empty(
        "cloud-off",
        selectedGame ? "Couldn’t load games" : "Can’t reach Zipline",
        e.message,
        btn("refresh", "Try again", "refresh-cw", "primary"),
      );
    return null;
  }
}
async function refreshStats() {
  const req = ++statsReq, account = cloudAccount();
  stats = null;
  if (S.user) {
    try {
      const next = await call("stats");
      if (req !== statsReq || account !== cloudAccount()) return;
      stats = next;
    } catch {
      if (req !== statsReq || account !== cloudAccount()) return;
    }
  }
  if (req === statsReq && account === cloudAccount()) renderShell();
}
function navigate(id, preserveCaptureDraft = true) {
  endShortcut();
  if (!labels[id]) return;
  mediaSelection.reset();
  const remoteFav = id === "favorites" && connected();
  if (preserveCaptureDraft && tab === "capture" && $("#source")) rememberCaptureForm();
  if (tab === "capture" && id !== "capture") window.ZipMic.dispose();
  if (id !== "settings" && id !== "library") restore = null;
  closeModal();
  popupHide();
  endHover();
  clearTimeout(searchTimer);
  ++cloudReq;
  abandonDeletionScroll();
  gameIndex = null;
  selectedGame = "";
  $("#query").value = "";
  filter = "all";
  scopeView = "all";
  sort = "new";
  cloudPage = 1;
  cloudFav = remoteFav;
  tab = remoteFav ? "cloud" : id;
  if (["library", "favorites", "compress"].includes(tab)) refreshLocal();
  renderShell();
  $("#page").scrollTop = 0;
  if (tab === "capture" && !preserveCaptureDraft) return go(() => capturePage(false));
  render();
}
function render() {
  if (tab === "cloud") return go(loadCloud);
  if (browsing()) return library();
  if (tab === "transfers") return transfers();
  if (tab === "capture") return go(capturePage);
  if (tab === "settings") return settings();
}
function item(id) {
  const f =
    (tab === "cloud" ? cloud.items : S.library).find((f) => f.id === id) ||
    S.library.find((f) => f.id === id);
  if (!f) throw Error("Refresh your library to open this file.");
  return f;
}
function popupHide() {
  $("#popup").hidden = true;
}
function more(id, target) {
  const f = item(id),
    pop = $("#popup");
  const action = (act, text, ic, cls = "") => btn(act, text, ic, cls, id);
  pop.innerHTML =
    (f.cloud || kind(f) !== "video"
      ? action("open", f.cloud ? "Preview" : "Open & share", "eye")
      : "") +
    (f.cloud || f.share
      ? action("copy", "Copy link", "link") + action("raw", "Copy raw link", "copy")
      : "") +
    action("rename", "Rename title", "pencil") +
    (f.cloud ? action("download", "Download", "download") : action("reveal", "Show in Explorer", "folder-open")) +
    (kind(f) === "video"
      ? action(f.cloud ? "delete" : "remove", "Delete video", "trash-2", "danger")
      : f.cloud
        ? action("delete", "Delete from Zipline", "trash-2", "danger")
        : action("remove", "Remove from library", "x", "danger"));
  pop.querySelector('[data-act="delete"],[data-act="remove"]').deleteSelection = deleteSelection(f);
  pop.hidden = false;
  const b = target.getBoundingClientRect();
  pop.style.top = Math.max(8, Math.min(innerHeight - pop.offsetHeight - 10, b.bottom + 5)) + "px";
  pop.style.left =
    Math.max(8, Math.min(b.right - pop.offsetWidth, innerWidth - pop.offsetWidth - 12)) + "px";
}

function mediaMarkup(f, compact = false) {
  const k = kind(f),
    s = esc(url(f));
  if (f.limited)
    return (
      '<div class="viewerPlaceholder">' +
      icon("shield-check", 38) +
      "<p>This file has access restrictions. Use its share link.</p></div>"
    );
  if (k === "video")
    return `<video src="${s}" controls playsinline preload="metadata" id="viewer"></video>`;
  if (k === "image") return `<img alt="${esc(f.name)}" src="${s}">`;
  if (k === "audio") return `<audio controls src="${s}"></audio>`;
  return `<div class="viewerPlaceholder">${icon("file-text", 44)}<p>${esc(f.type)} · ${size(f.size)}</p></div>`;
}
function links(f) {
  return f.cloud || f.share
    ? btn("copy", "Copy link", "link", "secondary", f.id) +
        btn("raw", "Copy raw", "copy", "ghost", f.id)
    : "";
}
function viewerArrows() {
  if (!viewerSession) return "";
  const arrow = (side, direction, label) =>
    `<button type="button" class="viewer-nav viewer-${side}" data-act="viewer-${side}" aria-label="${label}" title="${label}" disabled>${icon("chevron-" + direction, 24)}</button>`;
  return arrow("prev", "left", "Previous media") + arrow("next", "right", "Next media");
}
function viewerNeighbor(session, step) {
  if (session.f.cloud && selectedGame && !gameIndex) return null;
  const index = records.findIndex((f) => f.id === session.f.id);
  if (index < 0) return null;
  for (let i = index + step; records[i]; i += step) {
    if (kind(records[i]) !== "other") return { file: records[i] };
  }
  const page = cloudPage + step;
  if (session.f.cloud && tab === "cloud" && page >= 1 && page <= cloud.pages &&
      session.exhausted?.[step] !== cloudReq) return { page };
  return null;
}
function syncViewerNav() {
  if (!viewerSession) return;
  const busy = viewerSession.busy || edit?.busy || edit?.queueBusy;
  for (const arrow of $$("#modal .viewer-nav")) {
    const step = arrow.dataset.act === "viewer-prev" ? -1 : 1;
    arrow.disabled = busy || !viewerNeighbor(viewerSession, step);
  }
}
function editorSettings() {
  const values = {};
  for (const el of $$("#localDetails input,#localDetails select,.trackChoice input"))
    values[el.id] = el.type === "checkbox" ? el.checked : el.value;
  return values;
}
function unsavedEdits() {
  if (window.ZipSequenceEditor?.dirty?.(edit)) return true;
  if (!edit?.info || edit.sequenceState) return !!edit?.sequenceState;
  const draft = edit.highlights;
  const single = edit.batch ? draft.single : {
    start: $("#trimIn").valueAsNumber, end: $("#trimOut").valueAsNumber,
  };
  const changed = (settings) => settings &&
    Object.keys(settings).some((key) => settings[key] !== edit.initialSettings[key]);
  return single.start !== 0 || single.end !== edit.info.duration ||
    changed(editorSettings()) || changed(draft?.settings) ||
    draft?.cuts.some((cut, i) => !cut.keep ||
      cut.start !== draft.defaults[i].start || cut.end !== draft.defaults[i].end);
}
const HISTORY_LIMIT = 50;
const historyMode = (ctx) => (ctx.batch ? "batch" : "single");
function historySnapshot(ctx) {
  window.ZipSequenceEditor?.sync?.(ctx, true);
  const settings = editorSettings();
  if (ctx.batch)
    return {
      settings,
      displayed: { start: $("#trimIn").value, end: $("#trimOut").value },
      cuts: (ctx.highlights?.cuts || []).map(({ start, end, keep }) => ({ start, end, keep })),
    };
  // A single clip can restore its controls without seeking or rebuilding the live mixer.
  if (ctx.sequenceState || ctx.sequenceMode)
    return restorableSequenceSnapshot(ctx, window.ZipSequenceEditor.snapshot(ctx));
  return {
    settings, start: $("#trimIn").value, end: $("#trimOut").value,
    origin: ctx.sequenceHost?.origin(),
  };
}
function historyBucket(ctx) {
  return ctx.history[historyMode(ctx)];
}
function updateHistoryButtons(ctx = edit) {
  if (edit !== ctx || !ctx?.history || modalName !== "editor") return;
  const bucket = historyBucket(ctx),
    busy = !!ctx.busy || !!ctx.queueBusy,
    undo = $("#undoEdit"),
    redo = $("#redoEdit");
  if (undo) undo.disabled = busy || !bucket.past.length;
  if (redo) redo.disabled = busy || !bucket.future.length;
}
function initHistory(ctx) {
  ctx.initialSequence = window.ZipSequenceEditor?.snapshot?.(ctx) ?? null;
  ctx.history = {
    single: { past: [], future: [], current: null },
    batch: { past: [], future: [], current: null },
    compound: null,
    pending: null,
  };
  ctx.history.single.current = historySnapshot(ctx);
  updateHistoryButtons(ctx);
}
function historyKey(state) {
  return JSON.stringify(state, (_, value) =>
    typeof value === "number" && !Number.isFinite(value) ? String(value) : value,
  );
}
function historyTransaction(ctx) {
  const h = ctx?.history;
  if (!h || ctx.busy || ctx.queueBusy || h.compound) return null;
  if (h.pending) endHistoryPending(ctx);
  window.ZipSequenceEditor?.sync?.(ctx, true);
  const mode = historyMode(ctx), bucket = h[mode];
  return { ctx, mode, before: bucket.current || historySnapshot(ctx) };
}
function commitHistory(transaction) {
  if (!transaction || edit !== transaction.ctx) return;
  const { ctx, mode, before } = transaction, h = ctx.history;
  if (!h || historyMode(ctx) !== mode) return;
  const bucket = h[mode], after = historySnapshot(ctx);
  bucket.current = after;
  if (historyKey(before) === historyKey(after)) {
    updateHistoryButtons(ctx);
    return;
  }
  bucket.past.push(before);
  if (bucket.past.length > HISTORY_LIMIT) bucket.past.shift();
  bucket.future.length = 0;
  updateHistoryButtons(ctx);
}
async function resetSequence() {
  const ctx = edit;
  if (!ctx || ctx.busy || ctx.queueBusy || !ctx.history || ctx.batch) return;
  settleHistory(ctx);
  const bucket = ctx.history.single,
    before = historySnapshot(ctx),
    source = ctx.sequenceSources?.get(ctx.rootId);
  bucket.current = before;
  const initial = ctx.initialOrigin || source?.origin || ctx.initialSequence?.origin,
    origin = initial ? { ...initial } : {};
  origin.f ||= source?.f || source?.file;
  origin.info ||= source?.info;
  if (!origin.id || !origin.f || !origin.info) throw Error("Sequence root clip is unavailable.");
  origin.start = 0;
  origin.end = origin.info.duration;
  origin.audio = (origin.info.audio || []).map((track) => track.index);
  origin.volumes = Object.fromEntries(origin.audio.map((id) => [String(id), 100]));
  origin.settings = ctx.initialSettings;
  origin.cloudKey ||= ctx.cloudEditKey || "";
  origin.cloudId ||= origin.f.cloud ? origin.f.id : "";
  origin.account ||= origin.f.cloud ? cloudAccount() : "";
  const after = { sequence: null, settings: origin.settings, origin };
  ctx.busy = true;
  estimate();
  try {
    await restoreHistory(ctx, after);
    if (edit !== ctx) return;
    bucket.past.push(before);
    if (bucket.past.length > HISTORY_LIMIT) bucket.past.shift();
    bucket.future.length = 0;
    bucket.current = historySnapshot(ctx);
    window.ZipSequenceEditor?.refresh?.(ctx);
    estimate();
    updateHistoryButtons(ctx);
  } catch (error) {
    if (edit === ctx) {
      try {
        await restoreHistory(ctx, before);
      } catch (restoreError) {
        throw new AggregateError([error, restoreError], error.message);
      }
    }
    throw error;
  } finally {
    if (edit === ctx) {
      ctx.busy = false;
      estimate();
      updateHistoryButtons(ctx);
    }
  }
}
function beginHistoryPending(ctx, key) {
  const h = ctx?.history;
  if (!h || ctx.busy || ctx.queueBusy || h.compound || h.pending?.key === key) return;
  if (h.pending) endHistoryPending(ctx);
  const mode = historyMode(ctx), bucket = h[mode];
  h.pending = {
    ctx,
    key,
    transaction: { ctx, mode, before: bucket.current || historySnapshot(ctx) },
  };
}
function endHistoryPending(ctx, key) {
  const h = ctx?.history, pending = h?.pending;
  if (!pending || pending.ctx !== ctx || (key && pending.key !== key)) return;
  h.pending = null;
  commitHistory(pending.transaction);
}
function beginHistoryTrim(ctx) {
  const h = ctx?.history;
  if (!h || ctx.busy || ctx.queueBusy || h.compound || h.pending?.key === "trim") return;
  beginHistoryPending(ctx, "trim");
  const pending = h.pending;
  if (pending?.key === "trim")
    queueMicrotask(() => {
      if (h.pending === pending) endHistoryPending(ctx, "trim");
    });
}
function beginHistoryCompound(ctx) {
  const h = ctx?.history;
  if (!h || ctx.busy || ctx.queueBusy || h.compound) return;
  if (h.pending) endHistoryPending(ctx);
  const mode = historyMode(ctx), bucket = h[mode];
  h.compound = { ctx, mode, before: bucket.current || historySnapshot(ctx) };
}
function endHistoryCompound(ctx) {
  const h = ctx?.history;
  if (!h?.compound || h.compound.ctx !== ctx) return;
  const transaction = h.compound;
  h.compound = null;
  commitHistory(transaction);
}
function settleHistory(ctx) {
  endHistoryPending(ctx);
  endHistoryCompound(ctx);
}
function applyHistorySettings(settings) {
  for (const [id, value] of Object.entries(settings)) {
    const el = document.getElementById(id);
    if (el) el[el.type === "checkbox" ? "checked" : "value"] = value;
  }
}
async function restoreHistory(ctx, state) {
  if (state.sequence === undefined) {
    if (!ctx.sequenceState && !ctx.sequenceMode) return restoreSingleHistory(ctx, state);
    // Redo of Reset crosses from a sequence back to its original source.
    state = restorableSequenceSnapshot(ctx, { ...state, sequence: null });
  }
  const restored = await window.ZipSequenceEditor.restore(ctx, state);
  if (restored !== true || edit !== ctx) throw Error("Couldn’t restore that edit state.");
  if (state.sequence == null) {
    if (ctx.sequenceState || ctx.sequenceMode || (ctx.f?.id || ctx.activeId) !== state.origin?.id)
      throw Error("Couldn’t restore the root clip.");
    return;
  }
  const selected = window.ZipSequenceEditor.selectedPart?.(ctx);
  if (!ctx.sequenceState || !ctx.sequenceMode || !selected ||
      selected.id !== (ctx.f?.id || ctx.activeId))
    throw Error("Couldn’t restore that sequence state.");
}
function restoreSingleHistory(ctx, state) {
  applyHistorySettings(state.settings);
  if (ctx.batch) {
    state.cuts.forEach((cut, i) => {
      if (ctx.highlights.cuts[i]) Object.assign(ctx.highlights.cuts[i], cut);
    });
    for (const box of $$("[data-highlight-check]"))
      box.checked = ctx.highlights.cuts[+box.dataset.highlightCheck]?.keep ?? false;
    for (const pick of $$("[data-highlight-index]")) {
      const cut = ctx.highlights.cuts[+pick.dataset.highlightIndex],
        label = pick.querySelector(".highlightTime");
      if (cut && label) label.textContent = cutLabel(cut);
    }
  }
  const cut = ctx.batch ? state.cuts[ctx.highlights.active] : state,
    clean = (value) =>
      typeof value === "number" && !Number.isFinite(value) ? "" : (value ?? "");
  if (Number(cut.start) !== $("#trimIn").valueAsNumber || Number(cut.end) !== $("#trimOut").valueAsNumber)
    ctx.trimPlay = false;
  $("#trimIn").value = $("#inRange").value = clean(cut.start);
  $("#trimOut").value = $("#outRange").value = clean(cut.end);
  syncTrackLevels();
  estimate();
}
async function moveHistory(ctx, direction) {
  if (edit !== ctx || !ctx?.history || ctx.busy || ctx.queueBusy) return;
  settleHistory(ctx);
  const fromMode = historyMode(ctx), bucket = ctx.history[fromMode],
    source = direction < 0 ? bucket.past : bucket.future;
  if (!source.length) return;
  const state = source.pop(), current = bucket.current || historySnapshot(ctx);
  if (direction < 0) {
    bucket.future.push(current);
    if (bucket.future.length > HISTORY_LIMIT) bucket.future.shift();
  } else {
    bucket.past.push(current);
    if (bucket.past.length > HISTORY_LIMIT) bucket.past.shift();
  }
  bucket.current = state;
  try {
    await restoreHistory(ctx, state);
    bucket.current = historySnapshot(ctx);
  } catch (error) {
    bucket.current = current;
    source.push(state);
    if (direction < 0) bucket.future.pop();
    else bucket.past.pop();
    throw error;
  }
  updateHistoryButtons(ctx);
}
function historyShortcut(e) {
  if (
    e.defaultPrevented || e.isComposing || e.keyCode === 229 || e.altKey ||
    !(e.ctrlKey || e.metaKey)
  )
    return false;
  const key = e.key?.toLowerCase();
  if ((key !== "z" && key !== "y") || (key === "y" && e.shiftKey)) return false;
  const field = e.target?.closest?.("input,textarea,select,[contenteditable]");
  if (
    field &&
    (field.tagName !== "INPUT" || !["range", "checkbox", "radio", "button"].includes(field.type))
  )
    return false;
  const modal = $("#modal");
  if (
    modalName !== "editor" || !modal?.open || !edit?.local ||
    !edit.info || !edit.history ||
    (e.target && e.target !== document && e.target !== document.body && !modal.contains(e.target))
  )
    return false;
  e.preventDefault();
  if (!edit.busy && !edit.queueBusy) go(() => moveHistory(edit, key === "z" && !e.shiftKey ? -1 : 1));
  return true;
}
async function moveViewer(step) {
  const session = viewerSession;
  if (!session || session.busy || edit?.busy || edit?.queueBusy || !$("#modal").open) return;
  const arrow = $("#modal .viewer-" + (step < 0 ? "prev" : "next"));
  if (!arrow || arrow.disabled) return;
  const neighbor = viewerNeighbor(session, step);
  if (!neighbor || (unsavedEdits() && !window.confirm("Discard your edits and open another file?"))) return;
  session.busy = true;
  syncViewerNav();
  try {
    let { file, page } = neighbor;
    if (!file) {
      // Keep the displayed page until a matching file is found, even across empty pages.
      const request = cloudReq;
      for (; page >= 1 && page <= cloud.pages; page += step) {
        const result = selectedGame ? gamePage(page) : await fetchCloudPage(page);
        if (session !== viewerSession || request !== cloudReq || tab !== "cloud") return;
        const pageFiles = selectedGame ? result.items : visibleRecords(result.items);
        const media = pageFiles.filter((f) => kind(f) !== "other" && f.id !== session.f.id);
        file = media.at(step < 0 ? -1 : 0);
        if (file) {
          ++cloudReq;
          cloudPage = page;
          cloud = result;
          library();
          break;
        }
      }
      if (!file) {
        (session.exhausted ??= {})[step] = request;
        return;
      }
    }
    __zipMotion.follow(file.id);
    return openFile(file, session.compress);
  } catch (e) {
    if (viewerSession === session) throw e;
  } finally {
    if (viewerSession === session) {
      session.busy = false;
      syncViewerNav();
    }
  }
}
async function openCloudEdit(f) {
  if (unsavedEdits() && !window.confirm("Discard your edits and open another file?")) return;
  const original = f, session = { f: original, compress: false, busy: true };
  releaseViewer();
  viewerSession = session;
  const request = { key: newCloudEditKey(), account: cloudAccount(), cancelled: false };
  cloudEditRequest = request;
  cloudEditKeys.add(request.key);
  modal(
    "editor",
    titlebar(displayTitle(original.name), "Opening a temporary working copy…", "film") +
      `<div class="modalBody stack"><p role="status">Preparing your clip for editing. The cloud original will not be changed.</p><div>${btn("cancelCloudEdit", "Cancel", "x", "secondary")}</div></div>`,
    "normal",
  );
  const current = () => !request.cancelled && cloudEditRequest === request &&
    viewerSession === session && modalName === "editor" && $("#modal").open &&
    request.account === cloudAccount() && !!S.user;
  try {
    const temporary = await call("editCloud", { id: original.id, key: request.key });
    if (!current()) {
      closeCloudEdit(request.key);
      return;
    }
    if (!temporary?.temporary || temporary.cloud || typeof temporary.id !== "string" ||
        !temporary.id.startsWith("edit-") || kind(temporary) !== "video")
      throw Error("Couldn’t prepare this clip for editing.");
    session.busy = false;
    await editor(temporary, false, request.key);
    if (cloudEditRequest === request) cloudEditRequest = null;
    if (edit?.cloudEditKey !== request.key) closeCloudEdit(request.key);
  } catch (e) {
    const valid = cloudEditRequest === request && viewerSession === session &&
      !request.cancelled && request.account === cloudAccount() && !!S.user &&
      modalName === "editor" && $("#modal").open;
    if (edit?.cloudEditKey === request.key) releaseViewer();
    else closeCloudEdit(request.key);
    if (!valid) return;
    cloudEditRequest = null;
    session.busy = false;
    viewerSession = session;
    modal(
      "file",
      titlebar(displayTitle(original.name), "Original in Library", "film") +
        `<div class="mediaView viewer-surface">${empty("circle-alert", "Couldn’t open this clip for editing", e.message, btn("edit", "Try again", "scissors", "secondary", original.id) + btn("close", "Close", "", "ghost"))}${viewerArrows()}</div>`,
      "normal",
    );
  }
}
function dismissMissingFile() {
  closeModal();
  toast("The file was moved or deleted.", "", "Removed from On this PC");
}
async function unavailableLocalFile(f, current) {
  const status = await call("refreshLocal", f.id);
  if (!current()) return true;
  if (status === "present") return false;
  if (status === "removed") dismissMissingFile();
  else {
    closeModal();
    toast("Check the drive or folder and try again.", "bad", "File unavailable");
  }
  return true;
}
async function openFile(f, compress = false) {
  if (!f.cloud && processingJob(f.id)) {
    toast("You can follow the upload in Transfers.", "", kind(f) === "video"
      ? "Video is still being processed" : "File is still being processed");
    return;
  }
  releaseViewer();
  if (kind(f) !== "other") viewerSession = { f, compress: compress || tab === "compress" };
  if (!f.cloud && kind(f) === "video") return editor(f, viewerSession.compress);
  const cloudVideo = f.cloud && kind(f) === "video";
  modal(
    "file",
    titlebar(
      displayTitle(f.name),
      when(f.created) + " · " + size(f.size) + (f.cloud ? " · Cloud" : " · On this PC"),
      symbols[kind(f)],
    ) +
      `<div class="mediaView viewer-surface">${mediaMarkup(f)}${viewerArrows()}</div><div class="modalFoot">${f.cloud ? btn("download", "Download", "download", "ghost", f.id) : tiny("reveal", "folder-open", "Show in Explorer", f.id)}<div class="spacer"></div>${cloudVideo ? btn("edit", "Edit clip", "scissors", "secondary", f.id) : ""}${links(f)}${f.cloud ? "" : S.user ? btn("upload", "Upload & share", "cloud-upload", "primary", f.id) : btn("account", "Connect to upload", "cloud", "primary")}</div>`,
    "normal",
  );
  if (!f.cloud) {
    const media = $("#modal .mediaView img, #modal .mediaView audio");
    const check = () => go(() => unavailableLocalFile(f, () => media.isConnected));
    if (media?.error || (media?.complete && !media.naturalWidth)) check();
    else media?.addEventListener("error", check, { once: true });
  }
  const video = $("#viewer");
  if (video)
    video.addEventListener("error", () => {
      if (modalName === "file" && video === $("#viewer"))
        video.outerHTML =
          `<div class="viewerPlaceholder">${icon("video", 34)}<p>Playback unavailable. Download this file to open it locally.</p></div>`;
    });
}
const encoderName = {
  auto: "Auto · Prefer graphics card",
  libx264: "Processor (CPU)",
  h264_nvenc: "NVIDIA graphics card",
  h264_qsv: "Intel graphics",
  h264_amf: "AMD graphics card",
};
function encoderChoices(selected) {
  const list = ["auto", ...new Set(["libx264", ...encoders])];
  if (selected && !list.includes(selected)) list.push(selected);
  return list.map((x) => [x, encoderName[x] || x]);
}
async function getEncoders() {
  if (!encoders.length) encoders = await call("encoders");
  for (const key of ["#enc", "#capEnc", "#defEnc"]) {
    const el = $(key);
    if (el) el.innerHTML = options(encoderChoices(el.value), el.value);
  }
}
function profileFor(f) {
  return (
    S.settings.profiles.find((p) => p.name.toLowerCase() === f.game?.toLowerCase()) ||
    S.settings.profiles.find(
      (p) =>
        p.match && [f.name, f.location].join(" ").toLowerCase().includes(p.match.toLowerCase()),
    )
  );
}
function bookmarkBar(f, duration) {
  const times = Array.isArray(f.bookmarks)
    ? [
        ...new Set(
          f.bookmarks.filter(
            (t) => typeof t === "number" && Number.isFinite(t) && t >= 0 && t <= duration,
          ),
        ),
      ].sort((a, b) => a - b)
    : [];
  if (!times.length) return "";
  return `<div class="bookmarkBar" aria-label="Bookmarks">${times
    .map(
      (t) =>
        `<button type="button" class="markChip" data-mark="${t}" title="Jump to ${esc(fmt(t))}" aria-label="Jump to bookmark ${esc(fmt(t))}">${esc(fmt(t))}</button>`,
    )
    .join("")}</div>`;
}
function markTrimFromPlayhead(side) {
  if (
    modalName !== "editor" ||
    !$("#modal")?.open ||
    !edit?.local ||
    !edit.info ||
    edit.busy
  )
    return;
  const v = $("#viewer");
  if (!(v instanceof HTMLVideoElement) || v.readyState < 1 || !Number.isFinite(v.currentTime)) return;
  trim(side, Math.round(v.currentTime * 100) / 100);
}
document.addEventListener("keydown", (e) => {
  if (historyShortcut(e)) return;
  if (
    e.repeat ||
    e.defaultPrevented ||
    e.isComposing ||
    e.keyCode === 229 ||
    e.ctrlKey ||
    e.metaKey ||
    e.altKey ||
    e.shiftKey ||
    e.target?.isContentEditable ||
    e.target?.closest?.("input:not(.trackVolume), textarea, select, [contenteditable=''], [contenteditable='true']")
  )
    return;
  const key = e.key?.toLowerCase();
  if (key !== "i" && key !== "o") return;
  if (
    modalName !== "editor" ||
    !$("#modal")?.open ||
    !edit?.local ||
    !edit.info ||
    edit.busy
  )
    return;
  const v = $("#viewer");
  if (!(v instanceof HTMLVideoElement) || v.readyState < 1 || !Number.isFinite(v.currentTime))
    return;
  e.preventDefault();
  markTrimFromPlayhead(key === "i" ? "in" : "out");
});
// Resizing must not rebuild the player or reset an edit.
function bindEditorSplit(context) {
  const grip = $("#editorSplit");
  if (!grip) return;
  const root = grip.parentElement;
  const key = "editorSplit";
  const initial = 68;
  let requested = Number(localStorage.getItem(key)) || initial;
  let drag = null, low, high, current;

  function layout() {
    if (!grip.offsetWidth) return;
    const width = root.clientWidth;
    // Leave room for both trim points and for the device and mute controls.
    low = Math.max(50, Math.ceil(100 * 510 / width));
    high = Math.min(80, Math.floor(100 * (width - grip.offsetWidth - 312) / width));
    current = Math.min(high, Math.max(low, requested));
    root.style.setProperty("--player-width", current + "%");
    grip.setAttribute("aria-valuemin", low);
    grip.setAttribute("aria-valuemax", high);
    grip.setAttribute("aria-valuenow", Math.round(current));
    grip.setAttribute("aria-valuetext", Math.round(current) + "% of editor width");
  }
  function remember(value) {
    requested = value;
    layout();
    if (value === initial) localStorage.removeItem(key);
    else {
      requested = current;
      localStorage.setItem(key, String(current));
    }
  }
  grip.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || !e.isPrimary) return;
    e.preventDefault();
    grip.focus({ preventScroll: true });
    grip.setPointerCapture(e.pointerId);
    drag = { id: e.pointerId, x: e.clientX, start: current, previous: requested };
    grip.classList.add("dragging");
  });
  grip.addEventListener("pointermove", (e) => {
    if (drag?.id !== e.pointerId) return;
    requested = drag.start + (e.clientX - drag.x) * 100 / root.clientWidth;
    layout();
  });
  function finish(e) {
    if (drag?.id !== e.pointerId) return;
    const { start, previous } = drag;
    drag = null;
    grip.classList.remove("dragging");
    if (e.type === "pointerup" && current !== start) remember(current);
    else {
      requested = previous;
      layout();
    }
  }
  for (const event of ["pointerup", "pointercancel", "lostpointercapture"])
    grip.addEventListener(event, finish);
  grip.addEventListener("dblclick", () => remember(initial));
  grip.addEventListener("keydown", (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
    const step = e.shiftKey ? 5 : 1;
    const sizes = { ArrowLeft: current - step, ArrowRight: current + step, Home: low, End: high, Enter: initial };
    if (!Object.hasOwn(sizes, e.key)) return;
    e.preventDefault();
    if (e.key === "Enter" || Math.min(high, Math.max(low, sizes[e.key])) !== current)
      remember(sizes[e.key]);
  });
  layout();
  const observer = new ResizeObserver(layout);
  observer.observe(root);
  context.disposeSplit = () => observer.disconnect();
}

async function editor(f, compress, cloudKey = "", session = null) {
  const switching = !!session?.context;
  const context = switching ? session.context : {
    f, local: true, compress, profile: null, index: 0, cloudEditKey: cloudKey,
    rootId: f.id, activeId: f.id, sequenceState: null, sequenceMode: false,
    sequenceSources: new Map(), sequenceOrigin: null, sequenceOperation: 0,
  };
  if (switching) {
    const current = () => edit === context && session.operation === context.sequenceOperation &&
      modalName === "editor" && $("#modal").open;
    if (!current()) return false;
    let info;
    try {
      info = session.info || await call("probe", f.id);
      if (!info?.duration) throw Error("Duration unavailable.");
    } catch (error) {
      if (current()) report(error);
      return false;
    }
    if (!current()) return false;
    releaseSequenceSource(context, true);
    context.f = f;
    context.cloudEditKey = cloudKey;
    context.activeId = f.id;
    context.info = info;
    edit = context;
  } else {
    edit = context;
  }
  modal("editor", titlebar(displayTitle(f.name), f.temporary ? "Temporary local working copy" : switching ? "Opening sequence piece…" : "Reading media…", "film") + (switching ? "" : spinner()), "wide");
  go(getEncoders);
  let info = context.info;
  if (!switching) {
    try {
      info = await call("probe", f.id);
      if (!info?.duration) throw Error("Duration unavailable.");
    } catch (e) {
      if (edit !== context) return;
      if (!f.temporary && await unavailableLocalFile(f, () => edit === context)) return;
      const cta = f.temporary
        ? btn("close", "Close", "", "secondary")
        : S.user
          ? btn("upload", "Upload original", "cloud-upload", "primary", f.id)
          : btn("account", "Connect Zipline", "cloud", "primary");
      modal(
        "editor",
        titlebar(displayTitle(f.name), f.temporary ? "Temporary local working copy · " + size(f.size) : size(f.size), "film") +
          `<div class="mediaView viewer-surface">${empty("circle-alert", "Couldn’t open this clip", e.message, cta)}${viewerArrows()}</div>`,
        "normal",
      );
      return;
    }
    if (edit !== context) return;
    edit.info = info;
    context.sequenceSources.set(f.id, { file: f, info, cloudKey, id: f.id });
    context.sequenceHost = sequenceBridge(context);
  }
  const ranges = switching ? [] : window.ZipPlan.highlightRanges(f.bookmarks, info.duration);
  if (ranges.length) {
    edit.highlights = {
      defaults: ranges,
      cuts: ranges.map((range) => ({ ...range, keep: true })),
      active: 0,
    };
  }
  const defaults = edit.profile || S.settings;
  const source = `${info.width} × ${info.height} &nbsp;·&nbsp; ${Math.round(info.fps * 10) / 10} fps &nbsp;·&nbsp; ${size(info.size)}`;
  modal(
    "editor",
    titlebar(
      displayTitle(f.name),
      f.temporary ? "Editing a copy · Original stays in Library" : edit.profile ? "Game profile · " + edit.profile.name : "On this PC · " + fmt(info.duration),
      "clapperboard",
    ) +
      `<div class="editGrid">
    <div class="editMain">
      <div class="editStage" id="editStage">
        <div class="row between editMeta"><small class="truncate">${source}</small><small class="truncate" id="playbackStatus" role="status"></small></div>
        <div class="player viewer-surface" id="player">${mediaMarkup(f, true)}${viewerArrows()}</div>
        <div class="error" id="editError" role="alert"></div>
        <div class="trimmer stack">
          <div class="row between"><h3 class="row">${icon("scissors", 16)}Trim</h3>
            ${ranges.length ? `<button type="button" class="small secondary" id="highlightToggle" data-act="highlights" aria-pressed="false">Highlights · ${ranges.length}</button>` : ""}
            <button type="button" class="small secondary" id="splitSegment" data-act="splitSegment">${icon("scissors", 16)}Split</button>
            <button type="button" class="small secondary" id="mergeClips" data-act="mergeClips" aria-pressed="false">Merge</button>
            <span class="spacer"></span><small id="clipLength">${fmt(info.duration)}</small><span class="row" style="gap:2px"><button type="button" class="plain small" id="undoEdit" title="Undo (Ctrl+Z)" aria-label="Undo" aria-keyshortcuts="Control+Z" disabled>Undo</button><button type="button" class="plain small" id="redoEdit" title="Redo (Ctrl+Y or Ctrl+Shift+Z)" aria-label="Redo" aria-keyshortcuts="Control+Y Control+Shift+Z" disabled>Redo</button></span>${btn("resetTrim", "Reset", "", "plain")}</div>
          <div class="range"><div class="track" role="slider" tabindex="0" aria-label="Seek and play" title="Click or use arrow keys to play from here" aria-valuemin="0" aria-valuemax="${info.duration}" aria-valuenow="0" aria-valuetext="0:00">
            <canvas id="frames" width="1040" height="72"></canvas><span id="selection"></span><i id="playhead"></i></div>
          <input type="range" min="0" max="${info.duration}" step="0.01" value="0" id="inRange" aria-label="Start point">
          <input type="range" min="0" max="${info.duration}" step="0.01" value="${info.duration}" id="outRange" aria-label="End point"></div>
          ${bookmarkBar(f, info.duration)}
          <div class="row between wrap"><span class="trimGroup"><label class="time">In (s)<input type="number" step=".01" min="0" max="${info.duration}" value="0" id="trimIn"></label><button type="button" class="trimKey" id="markIn" title="Set start at current position (I)" aria-label="Set start at current position (I)"><kbd>I</kbd></button></span>
            ${btn("playTrim", "Play selection", "play", "small")}
            <span class="trimGroup"><label class="time">Out (s)<input type="number" step=".01" min="0" max="${info.duration}" value="${info.duration}" id="trimOut"></label><button type="button" class="trimKey" id="markOut" title="Set end at current position (O)" aria-label="Set end at current position (O)"><kbd>O</kbd></button></span>
          </div>
        </div>
        <section id="sequencePanel" aria-label="Sequence pieces" hidden>
          <div id="sequenceTools" class="row wrap">
            <button type="button" class="small secondary" id="playSequence" data-act="playSequence">Play sequence</button>
            <button type="button" class="small secondary" id="moveSegmentLeft" data-act="moveSegmentLeft" aria-label="Move piece left" disabled>Left</button>
            <button type="button" class="small secondary" id="moveSegmentRight" data-act="moveSegmentRight" aria-label="Move piece right" disabled>Right</button>
            <button type="button" class="small secondary" id="removeSegment" data-act="removeSegment" disabled>Remove piece</button>
            <small id="sequenceDuration" role="status"></small>
          </div>
          <div id="sequenceTrack" aria-label="Sequence track"><div id="sequencePieces" style="display:contents"></div></div>
        </section>
        <div id="mergeTray" aria-label="Merge clips" hidden></div>
      </div>
      ${info.audio.length ? '<div id="editorSplit" role="separator" aria-orientation="vertical" aria-label="Video player width" aria-controls="editStage" tabindex="0" title="Drag to resize the video. Double-click to reset."></div>' : ""}
      <div class="editTools">
        ${
          info.audio.length
            ? `<div class="stack audioTracks"><div class="row between"><h3>Audio tracks</h3><small id="mixNote"></small></div>
          <div class="trackChoices">${info.audio.map((a) => `<div class="trackChoice" data-index="${a.index}">
            <div class="waveHeader">
              ${check("audio" + a.index, true, a.label)}<small>${esc(a.codec.toUpperCase())} · ${a.channels} ch</small>
              <button type="button" class="trackMute" data-index="${a.index}" aria-pressed="false" aria-label="Mute ${esc(a.label)}">Mute</button>
              <input type="range" class="trackVolume" id="volume${a.index}" min="0" max="100" step="1" value="100" aria-label="${esc(a.label)} volume">
              <output class="trackLevel" id="level${a.index}" for="volume${a.index}">100%</output>
            </div>
            <div class="waveLane">
              <canvas class="wavePeaks" aria-hidden="true"></canvas>
              <div class="waveSeek" tabindex="0" role="slider" aria-label="Seek in ${esc(a.label)}" aria-valuemin="0" aria-valuemax="${info.duration}" aria-valuenow="0" aria-valuetext="${cutTime(0)}"></div>
              <i class="wavePlayhead" aria-hidden="true"></i>
              <div class="waveGain" title="Drag up or down to change volume" aria-hidden="true"></div>
              <span class="waveStatus" role="status"></span>
            </div>
          </div>`).join("")}</div>
          </div>`
            : "<small>No audio tracks</small>"
        }
        <div class="stack" id="localDetails">
          ${compress ? `<div id="custom">${field("Maximum size (MiB)", `<input id="target" min="1" max="16384" type="number" value="${Math.max(1, Math.min(16384, Math.floor(info.size / MB / 2)))}">`, "Smaller files may lose detail.")}</div>` : ""}
          <details id="editorAdvanced" class="advanced"><summary>Advanced settings</summary><div class="stack">
            ${field("Video encoder", select("enc", encoderChoices(defaults.encoder), defaults.encoder || "auto"))}
            <div id="forceRow">${check("force", false, "Always re-encode video")}</div>
            <div class="chooser" id="estimate"></div>
          </div></details>
        </div>
      </div>
    </div>
  </div>
  <div class="modalFoot">${f.temporary ? "" : tiny("reveal", "folder-open", "Show in Explorer", f.id)}
    <small class="truncate" id="shareNote"></small><div class="spacer"></div>
    ${btn("export", "Save copy", "save", "secondary")}
    ${f.temporary && !S.user ? btn("account", "Connect to share", "cloud", "primary") : f.temporary ? btn("shareEdit", "Share as new clip", "cloud-upload", "primary") : S.user ? btn("shareEdit", "Share on Zipline", "cloud-upload", "primary") : btn("account", "Connect Zipline", "cloud", "primary")}
    ${f.temporary || !f.share?.url ? "" : btn("copy", "Copy link", "link", "primary", f.id)}
  </div>`,
    "wide",
  );
  if (!switching) {
    context.initialSettings = editorSettings();
    initHistory(context);
  } else {
    context.initialSettings ||= editorSettings();
    applySequencePart(context, session.part);
    updateHistoryButtons(context);
  }
  const sequencePlayback = switching ? context.sequencePlayback : null;
  if (sequencePlayback) context.sequencePlayback = null;
  try {
    window.ZipSequenceEditor?.mount?.(context, context.sequenceHost || sequenceBridge(context));
  } finally {
    if (sequencePlayback) context.sequencePlayback = sequencePlayback;
  }
  bindPlayer(context);
  bindTimeline(context);
  bindEditorSplit(context);
  $("#editorAdvanced").addEventListener("toggle", (event) => {
    const details = event.currentTarget;
    if (details.open) details.scrollIntoView({ block: "nearest" });
  });
  for (const [id, direction] of [["undoEdit", -1], ["redoEdit", 1]])
    $("#" + id).addEventListener("click", () => {
      if (edit === context) go(() => moveHistory(context, direction));
    });
  for (const button of $$(".trackChoice .trackMute")) {
    button.addEventListener("click", () => {
      if (edit !== context || edit.busy || edit.queueBusy) return;
      const index = button.dataset.index,
        checkbox = $("#audio" + index),
        volume = $("#volume" + index),
        transaction = historyTransaction(context),
        muted = !checkbox.checked || volume.valueAsNumber === 0;
      checkbox.checked = muted;
      if (muted && volume.valueAsNumber === 0) volume.value = 100;
      syncTrackLevels();
      estimate();
      commitHistory(transaction);
    });
  }
  for (const input of $$('.trimmer input[type="range"],.trackChoice input[type="range"]')) {
    input.addEventListener("pointerdown", () => {
      if (edit === context) beginHistoryCompound(context);
    });
    for (const type of ["change", "pointerup", "pointercancel", "blur"])
      input.addEventListener(type, () => endHistoryCompound(context));
  }
  for (const chip of $$(".bookmarkBar [data-mark]"))
    chip.addEventListener("click", () => {
      if (edit !== context || edit.busy) return;
      const t = Number(chip.dataset.mark);
      if (!Number.isFinite(t)) return;
      if (edit.batch) return pickHighlight(edit.highlights.cuts.findIndex((c) => c.mark === t));
      const v = $("#viewer");
      if (!(v instanceof HTMLVideoElement)) return;
      v.pause();
      v.currentTime = t;
      showPlayhead(t);
    });
  for (const [id, side] of [
    ["markIn", "in"],
    ["markOut", "out"],
  ])
    $("#" + id).addEventListener("click", () => {
      if (edit === context) markTrimFromPlayhead(side);
    });
  for (const el of $$("#localDetails input,#localDetails select,.trackChoice input")) {
    const track = el.closest(".trackChoice");
    if (track) {
      el.addEventListener("input", () => {
        if (edit !== context) return;
        const transaction = historyTransaction(context);
        syncTrackLevels();
        window.ZipSequenceEditor?.sync?.(context, true);
        estimate();
        commitHistory(transaction);
      });
    } else {
      el.addEventListener("focus", () => {
        if (edit === context) beginHistoryPending(context, el.id);
      });
      el.addEventListener("input", () => {
        if (edit !== context) return;
        beginHistoryPending(context, el.id);
        estimate();
      });
      el.addEventListener("change", () => {
        if (edit === context) endHistoryPending(context, el.id);
      });
      el.addEventListener("blur", () => {
        if (edit === context) endHistoryPending(context, el.id);
      });
    }
  }
  for (const [id, side] of [
    ["inRange", "in"],
    ["outRange", "out"],
    ["trimIn", "in"],
    ["trimOut", "out"],
  ]) {
    const input = $("#" + id);
    if (input.type === "range") {
      input.addEventListener("input", () => {
        if (edit === context) trim(side, +input.value);
      });
    } else {
      input.addEventListener("focus", () => {
        if (edit === context && context.batch) beginHistoryPending(context, input.id);
      });
      input.addEventListener("input", () => {
        if (edit !== context || !edit.batch || edit.busy || edit.queueBusy) return;
        beginHistoryPending(context, input.id);
        $("#" + side + "Range").value = input.value;
        estimate();
      });
      input.addEventListener("change", () => {
        if (edit !== context) return;
        if (!edit.batch) return trim(side, +input.value);
        if (validCut(editOptions())) seekTrim(side);
        endHistoryPending(context, input.id);
      });
      input.addEventListener("blur", () => {
        if (edit === context && context.batch) endHistoryPending(context, input.id);
      });
    }
  }
  filmstrip(context);
  estimate();
  window.ZipSequenceEditor?.refresh?.(context);
}
function showPlayhead(time) {
  const duration = edit.info.duration,
    t = Math.min(duration, Math.max(0, time)),
    timeline = $(".range .track"),
    percent = (100 * t) / duration + "%";
  $("#playhead").style.left = percent;
  $(".editMain").style.setProperty("--wave-head", percent);
  timeline.setAttribute("aria-valuenow", String(t));
  timeline.setAttribute("aria-valuetext", cutTime(t));
  for (const seek of $$(".waveSeek")) {
    seek.setAttribute("aria-valuenow", String(t));
    seek.setAttribute("aria-valuetext", cutTime(t));
  }
}
function bindTimeline(context) {
  const track = $(".range .track"),
    duration = context.info.duration;
  function playFrom(time) {
    const player = $("#viewer");
    if (edit !== context || edit.busy || edit.queueBusy || !player) return;
    // Seeking to the exact end would restart playback from the beginning.
    const t = Math.max(0, Math.min(time, duration - 1 / (context.info.fps || 30)));
    edit.trimPlay = false;
    player.currentTime = t;
    showPlayhead(t);
    player.play().catch((e) => {
      if (edit === context && e.name !== "AbortError") report(e);
    });
  }
  // The range thumbs are siblings. Dragging them never invokes this listener.
  track.addEventListener("click", (e) => {
    const { left, width } = track.getBoundingClientRect();
    if (width > 0) playFrom(((e.clientX - left) / width) * duration);
  });
  track.addEventListener("keydown", (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
    const time = +track.getAttribute("aria-valuenow");
    const targets = {
      ArrowLeft: time - 1, ArrowDown: time - 1,
      ArrowRight: time + 1, ArrowUp: time + 1,
      Home: 0, End: duration, Enter: time, " ": time,
    };
    if (!Object.hasOwn(targets, e.key)) return;
    e.preventDefault();
    playFrom(targets[e.key]);
  });
  if (context.info.audio.length) bindWaveforms(context, playFrom);
}
let waveEditorSerial = 0;

function bindWaveforms(context, playFrom) {
  context.disposeWaves?.();
  const root = $(".editMain");
  if (!root || !context.info?.audio?.length) {
    context.redrawWaves = () => {};
    context.disposeWaves = () => {};
    return;
  }

  const duration = context.info.duration;
  const tracks = [];
  const pending = new Set();
  const cleanups = [];
  let disposed = false,
    frame = null,
    observer = null,
    seekDrag = null,
    gainDrag = null,
    requestSerial = 0,
    ignoreClick = false,
    clickTimer = null;

  const random = new Uint32Array(2);
  try {
    window.crypto.getRandomValues(random);
  } catch {
    random[0] = Date.now();
    random[1] = waveEditorSerial + 1;
  }
  const session = `wave-${++waveEditorSerial}-${random[0].toString(36)}-${random[1].toString(36)}`;

  function active() {
    return !disposed && edit === context && root.isConnected !== false;
  }
  function on(target, type, listener) {
    target.addEventListener(type, listener);
    cleanups.push(() => target.removeEventListener(type, listener));
  }
  function focus(element) {
    try {
      element.focus({ preventScroll: true });
    } catch {
      element.focus();
    }
  }
  function cancel(key) {
    try {
      call("cancelWaveform", key).catch(() => {});
    } catch {}
  }
  function clampTime(time) {
    return Math.max(0, Math.min(duration, Number.isFinite(time) ? time : 0));
  }
  function currentTime() {
    const player = $("#viewer");
    return clampTime(player?.currentTime || 0);
  }
  function updateSeek(track, time) {
    const t = clampTime(time);
    track.seek.setAttribute("aria-valuenow", String(t));
    track.seek.setAttribute("aria-valuetext", cutTime(t));
  }
  function timeAt(track, clientX) {
    const rect = track.seek.getBoundingClientRect();
    return rect.width > 0
      ? clampTime(((clientX - rect.left) / rect.width) * duration)
      : currentTime();
  }
  function scrub(track, time) {
    if (!active() || context.busy || context.queueBusy) return null;
    const t = clampTime(time),
      player = $("#viewer");
    player?.pause?.();
    context.trimPlay = false;
    if (player) {
      try {
        player.currentTime = t;
      } catch {}
    }
    showPlayhead(t);
    updateSeek(track, t);
    return t;
  }
  function play(track, time) {
    if (!active() || context.busy || context.queueBusy) return;
    playFrom(time);
    updateSeek(
      track,
      Math.max(0, Math.min(time, duration - 1 / (context.info.fps || 30))),
    );
  }
  function endSeek(shouldPlay, time) {
    const drag = seekDrag;
    if (!drag) return;
    seekDrag = null;
    try {
      if (drag.track.seek.hasPointerCapture?.(drag.id))
        drag.track.seek.releasePointerCapture(drag.id);
    } catch {}
    if (!shouldPlay) return;
    ignoreClick = true;
    clearTimeout(clickTimer);
    clickTimer = setTimeout(() => {
      ignoreClick = false;
      clickTimer = null;
    }, 0);
    play(drag.track, Number.isFinite(time) ? time : drag.time);
  }
  function endGain() {
    const drag = gainDrag;
    if (!drag) return;
    gainDrag = null;
    try {
      if (drag.track.gain.hasPointerCapture?.(drag.id))
        drag.track.gain.releasePointerCapture(drag.id);
    } catch {}
    endHistoryCompound(context);
  }
  function gainAt(track, clientY, offset = 0) {
    const rect = track.lane.getBoundingClientRect(),
      usable = Math.max(1, rect.height - 12),
      ratio = Math.max(0, Math.min(1, (rect.bottom - 6 - clientY + offset) / usable));
    return Math.round(ratio * 100);
  }
  function setGain(track, clientY, drag) {
    const value = String(
      clientY === drag.startY
        ? drag.startValue
        : gainAt(track, clientY, drag.offset),
    );
    if (track.input.value === value) return;
    track.input.value = value;
    track.input.dispatchEvent(new Event("input", { bubbles: true }));
  }
  function peaksFrom(value) {
    if (!Array.isArray(value) || !value.length) return null;
    const peaks = new Uint8Array(value.length);
    for (let i = 0; i < value.length; i++) {
      const peak = value[i];
      if (
        typeof peak !== "number" ||
        !Number.isFinite(peak) ||
        peak < 0 ||
        peak > 255
      )
        return null;
      peaks[i] = Math.round(peak);
    }
    return peaks;
  }
  function draw(track) {
    if (!active() || track.lane.isConnected === false) return;
    try {
      const rect = track.lane.getBoundingClientRect(),
        width = Math.round(rect.width || track.lane.clientWidth),
        height = Math.round(rect.height || track.lane.clientHeight);
      if (width <= 0 || height <= 0) return;
      const dpr = Math.max(1, window.devicePixelRatio || 1),
        canvas = track.canvas;
      canvas.width = Math.max(1, Math.round(width * dpr));
      canvas.height = Math.max(1, Math.round(height * dpr));
      const g = canvas.getContext("2d");
      if (!g) throw Error("Canvas unavailable");
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, width, height);
      if (!track.peaks) return;
      const css = getComputedStyle(canvas);
      g.fillStyle = css.color || "#78c7d8";
      const middle = height / 2,
        usable = Math.max(1, height - 12),
        count = track.peaks.length;
      // Zero is a real flat line; nonzero bytes alone determine the bars.
      g.fillRect(0, middle - 0.5, width, 1);
      for (let x = 0; x < width; x++) {
        const from = Math.floor((x * count) / width),
          to = Math.min(
            count,
            Math.max(from + 1, Math.floor(((x + 1) * count) / width)),
          );
        let peak = 0;
        for (let i = from; i < to; i++) peak = Math.max(peak, track.peaks[i]);
        if (!peak) continue;
        // A square-root display curve keeps quiet, real passages legible.
        const amplitude = Math.max(1, Math.sqrt(peak / 255) * (usable / 2));
        g.fillRect(x, middle - amplitude, 1, amplitude * 2);
      }
    } catch {
      if (active() && track.status) track.status.textContent = "Waveform unavailable";
    }
  }
  function drawAll() {
    if (!active()) return;
    for (const track of tracks) draw(track);
  }
  function redraw() {
    if (!active() || frame !== null) return;
    if (typeof window.requestAnimationFrame !== "function") {
      drawAll();
      return;
    }
    frame = window.requestAnimationFrame(() => {
      frame = null;
      drawAll();
    });
  }
  function dispose() {
    if (disposed) return;
    endSeek(false);
    endGain();
    disposed = true;
    for (const key of pending) cancel(key);
    pending.clear();
    if (frame !== null) {
      window.cancelAnimationFrame?.(frame);
      frame = null;
    }
    observer?.disconnect();
    if (clickTimer !== null) clearTimeout(clickTimer);
    for (const off of cleanups.splice(0)) off();
  }

  context.redrawWaves = redraw;
  context.disposeWaves = dispose;

  const rows = [...root.querySelectorAll(".trackChoice")];
  for (const audio of context.info.audio) {
    const row = rows.find((el) => el.dataset.index === String(audio.index));
    const lane = row?.querySelector(".waveLane"),
      canvas = lane?.querySelector(".wavePeaks"),
      seek = lane?.querySelector(".waveSeek"),
      gain = lane?.querySelector(".waveGain"),
      status = lane?.querySelector(".waveStatus"),
      input = row?.querySelector(".trackVolume");
    if (!row || !lane || !canvas || !seek || !gain || !input) continue;
    const track = { audio, row, lane, canvas, seek, gain, status, input, peaks: null };
    tracks.push(track);
    const label = String(audio.label || `Track ${audio.index}`);
    seek.setAttribute("role", "slider");
    seek.setAttribute("tabindex", "0");
    seek.setAttribute("aria-label", `Seek in ${label}`);
    seek.setAttribute("aria-valuemin", "0");
    seek.setAttribute("aria-valuemax", String(duration));
    canvas.setAttribute("aria-hidden", "true");
    gain.setAttribute("aria-hidden", "true");
    gain.setAttribute("title", "Drag up or down to change volume");
    if (status) status.setAttribute("role", "status");
    updateSeek(track, currentTime());

    on(seek, "pointerdown", (e) => {
      if (e.button !== 0 || e.isPrimary === false || !active()) return;
      e.preventDefault();
      endSeek(false);
      endGain();
      const t = scrub(track, timeAt(track, e.clientX));
      if (t === null) return;
      seekDrag = { track, id: e.pointerId, time: t };
      try {
        seek.setPointerCapture?.(e.pointerId);
      } catch {}
      focus(seek);
    });
    on(seek, "pointermove", (e) => {
      if (seekDrag?.track !== track || seekDrag.id !== e.pointerId) return;
      e.preventDefault();
      const t = scrub(track, timeAt(track, e.clientX));
      if (t !== null) seekDrag.time = t;
    });
    on(seek, "pointerup", (e) => {
      if (seekDrag?.track !== track || seekDrag.id !== e.pointerId) return;
      e.preventDefault();
      const t = scrub(track, timeAt(track, e.clientX));
      endSeek(t !== null, t);
    });
    on(seek, "pointercancel", (e) => {
      if (seekDrag?.track === track && seekDrag.id === e.pointerId) endSeek(false);
    });
    on(seek, "lostpointercapture", (e) => {
      if (seekDrag?.track === track && seekDrag.id === e.pointerId) endSeek(false);
    });
    on(seek, "click", (e) => {
      if (ignoreClick) {
        ignoreClick = false;
        clearTimeout(clickTimer);
        clickTimer = null;
        return;
      }
      if (active()) play(track, timeAt(track, e.clientX));
    });
    on(seek, "keydown", (e) => {
      if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
      const time = Number(seek.getAttribute("aria-valuenow")),
        targets = {
          ArrowLeft: time - 1,
          ArrowDown: time - 1,
          ArrowRight: time + 1,
          ArrowUp: time + 1,
          Home: 0,
          End: duration,
          Enter: time,
          " ": time,
        };
      if (!Object.hasOwn(targets, e.key)) return;
      e.preventDefault();
      play(track, targets[e.key]);
    });

    on(gain, "pointerdown", (e) => {
      if (
        e.button !== 0 ||
        e.isPrimary === false ||
        !active() ||
        context.busy ||
        context.queueBusy ||
        input.disabled
      )
        return;
      e.preventDefault();
      e.stopPropagation();
      endSeek(false);
      endGain();
      const rect = gain.getBoundingClientRect();
      gainDrag = {
        track,
        id: e.pointerId,
        offset: e.clientY - (rect.top + rect.height / 2),
        startY: e.clientY,
        startValue: input.value,
      };
      try {
        gain.setPointerCapture?.(e.pointerId);
      } catch {}
      focus(input);
      beginHistoryCompound(context);
    });
    on(gain, "pointermove", (e) => {
      if (gainDrag?.track !== track || gainDrag.id !== e.pointerId) return;
      e.preventDefault();
      e.stopPropagation();
      setGain(track, e.clientY, gainDrag);
    });
    on(gain, "pointerup", (e) => {
      if (gainDrag?.track !== track || gainDrag.id !== e.pointerId) return;
      e.preventDefault();
      e.stopPropagation();
      setGain(track, e.clientY, gainDrag);
      endGain();
    });
    on(gain, "pointercancel", (e) => {
      if (gainDrag?.track === track && gainDrag.id === e.pointerId) endGain();
    });
    on(gain, "lostpointercapture", (e) => {
      if (gainDrag?.track === track && gainDrag.id === e.pointerId) endGain();
    });
    on(input, "blur", () => {
      if (gainDrag?.track === track) endGain();
    });
  }

  if (typeof window.ResizeObserver === "function") {
    observer = new window.ResizeObserver(redraw);
    for (const track of tracks) observer.observe(track.lane);
  }
  on(window, "resize", redraw);
  on(window, "blur", () => {
    endSeek(false);
    endGain();
  });

  async function load() {
    for (const track of tracks) {
      if (!active()) return;
      const key = `${session}-${++requestSerial}`;
      pending.add(key);
      if (track.status) track.status.textContent = "Loading waveform…";
      try {
        const value = await call("waveform", {
          id: context.f.id,
          index: track.audio.index,
          key,
        });
        if (!active()) return;
        const peaks = peaksFrom(value);
        if (!peaks) throw Error("Invalid waveform");
        track.peaks = peaks;
        if (track.status) track.status.textContent = "";
        draw(track);
      } catch {
        if (active()) {
          track.peaks = null;
          if (track.status) track.status.textContent = "Waveform unavailable";
          draw(track);
        }
      } finally {
        pending.delete(key);
        if (!active()) cancel(key);
      }
    }
  }
  load().catch(() => {});
}

function bindPlayer(context) {
  const player = $("#viewer");
  const current = () => edit === context && player === $("#viewer");
  const status = (text) => {
    if (current()) $("#playbackStatus").textContent = text;
  };
  const selectionEnd = () => context.trimPlay ? $("#trimOut").valueAsNumber : Infinity;
  if (context.info.audio.length) {
    try {
      context.mixer = window.createEditorMixer(player, {
        file: context.f, info: context.info, status, selectionEnd,
        cancel: (key) => call("cancelMonitor", key).catch(() => {}),
      });
    } catch {
      // If the audio engine is unavailable, never substitute an unedited track.
      player.muted = true;
      player.addEventListener("volumechange", () => { if (!player.muted) player.muted = true; });
      status("Audio unavailable. Reopen this clip to try again.");
    }
  }
  syncTrackLevels();
  player.addEventListener("error", () => {
    if (!current()) return;
    context.mixer?.close();
    context.mixer = null;
    status("");
    player.outerHTML = `<div class="viewerPlaceholder"><p>This video needs to be converted for playback.</p>${btn("proxy", "Prepare playback", "video", "secondary")}</div>`;
    estimate();
  });
  // timeupdate can be a quarter second apart. Also check video frames while
  // playing a selection so the out point remains useful for short cuts.
  let frame = 0;
  function checkEnd() {
    if (!current() || !context.trimPlay || player.currentTime < selectionEnd()) return;
    const end = selectionEnd();
    context.trimPlay = false;
    player.pause();
    if (player.currentTime > end) player.currentTime = end;
  }
  function checkFrame() {
    frame = 0;
    if (!current() || player.paused || !context.trimPlay) return;
    checkEnd();
    if (context.trimPlay) frame = requestAnimationFrame(checkFrame);
  }
  function watchSelection() {
    if (current() && context.trimPlay && !frame) frame = requestAnimationFrame(checkFrame);
  }
  player.addEventListener("playing", watchSelection);
  player.addEventListener("seeked", watchSelection);
  player.addEventListener("timeupdate", () => {
    if (!current()) return;
    checkEnd();
    showPlayhead(player.currentTime);
  });
  player.addEventListener("loadeddata", () => {
    if (current() && edit.local) filmstrip(context);
  });
}
function filmstrip(ctx) {
  if (ctx.strip || !$("#viewer")?.videoWidth) return;
  const canvas = $("#frames"),
    g = canvas.getContext("2d"),
    v = document.createElement("video");
  ctx.strip = v;
  v.muted = true;
  v.preload = "auto";
  const w = 104,
    h = 72,
    count = 10;
  let index = 0,
    timeout = setTimeout(release, 18000);
  function release() {
    clearTimeout(timeout);
    v.onseeked = v.onloadeddata = v.onerror = null;
    v.removeAttribute("src");
    v.load();
  }
  ctx.disposeStrip = release;
  function seek() {
    if (edit !== ctx || index === count) {
      release();
      return;
    }
    v.currentTime = ((index + 0.5) * v.duration) / count;
  }
  v.onloadeddata = seek;
  v.onerror = release;
  v.onseeked = () => {
    if (edit !== ctx || !v.videoWidth || !v.videoHeight) {
      release();
      return;
    }
    const ratio = Math.max(w / v.videoWidth, h / v.videoHeight);
    try {
      g.drawImage(
        v,
        (v.videoWidth - w / ratio) / 2,
        (v.videoHeight - h / ratio) / 2,
        w / ratio,
        h / ratio,
        index * w,
        0,
        w,
        h,
      );
    } catch {
      release();
      return;
    }
    index++;
    seek();
  };
  v.src = ctx.proxy || url(ctx.f);
}
function iconInline(name) {
  return `<span style="display:inline-block;vertical-align:middle">${icon(name, 15)}</span>`;
}
function cutTime(seconds) {
  const ticks = Math.round(seconds * 100);
  return fmt(ticks / 100) + "." + String(ticks % 100).padStart(2, "0");
}
function validCut({ start, end }) {
  return start >= 0 && end <= edit.info.duration && end - start >= 0.05;
}
function cutLabel(cut) {
  return validCut(cut) ? cutTime(cut.start) + " to " + cutTime(cut.end) : "Check trim points";
}
function highlightPanel({ cuts }) {
  return `<section class="highlightPanel" id="highlightPanel" aria-label="Highlights">
    <label class="highlightHead"><input type="checkbox" id="highlightAll" aria-label="Select all highlights">Select all<small id="highlightCount"></small></label>
    <div class="highlightList" role="group" aria-label="Choose highlights to export">${cuts
      .map((cut, i) => {
        const name = "Highlight " + String(i + 1).padStart(2, "0");
        return `<div class="highlightRow">
          <input type="checkbox" data-highlight-check="${i}" aria-label="Include ${name}" ${cut.keep ? "checked" : ""}>
          <button type="button" class="highlightPick" data-highlight-index="${i}" title="Bookmark at ${cutTime(cut.mark)}">
            <span class="highlightName">${name}</span><span class="highlightTime">${cutLabel(cut)}</span>
          </button></div>`;
      })
      .join("")}</div>
    <small class="highlightSummary" aria-live="polite"></small>
  </section>`;
}
function toggleHighlights() {
  if (!edit?.local || !edit.highlights || edit.busy || edit.queueBusy) return;
  const ctx = edit, draft = ctx.highlights,
    foot = $("#modal .modalFoot"),
    from = historyMode(ctx);
  settleHistory(ctx);
  if (ctx.history) ctx.history[from].current = historySnapshot(ctx);
  // Use the same controls for both modes, but keep their settings independent.
  const previous = draft.settings;
  draft.settings = editorSettings();
  if (previous) for (const [id, value] of Object.entries(previous)) {
    const el = $("#" + id);
    el[el.type === "checkbox" ? "checked" : "value"] = value;
  }
  syncTrackLevels();
  edit.batch = !edit.batch;
  $("#highlightToggle").setAttribute("aria-pressed", String(edit.batch));
  if (edit.batch) {
    draft.single = {
      start: $("#trimIn").valueAsNumber,
      end: $("#trimOut").valueAsNumber,
      mark: $("#viewer")?.currentTime || 0,
    };
    draft.footer = foot.innerHTML;
    foot.innerHTML = `<button type="button" class="secondary" id="highlightBack" data-act="highlights">Single clip</button>
      <div class="spacer"></div>
      <button type="button" class="primary" id="exportHighlights" data-act="exportHighlights"></button>`;
    $("#localDetails").insertAdjacentHTML("beforebegin", highlightPanel(draft));
    const panel = $("#highlightPanel");
    panel.addEventListener("click", (e) => {
      if (e.target.matches("input")) return;
      const pick = e.target.closest(".highlightRow")?.querySelector(".highlightPick");
      if (pick) pickHighlight(+pick.dataset.highlightIndex);
    });
    panel.addEventListener("change", (e) => {
      if (edit !== ctx || ctx.busy || ctx.queueBusy) return;
      settleHistory(ctx);
      const transaction = historyTransaction(ctx);
      if (e.target.id === "highlightAll") {
        for (const cut of draft.cuts) cut.keep = e.target.checked;
        for (const box of $$("[data-highlight-check]")) box.checked = e.target.checked;
      } else draft.cuts[+e.target.dataset.highlightCheck].keep = e.target.checked;
      estimate();
      commitHistory(transaction);
    });
    pickHighlight(draft.active);
  } else {
    $("#highlightPanel").remove();
    foot.innerHTML = draft.footer;
    loadCut(draft.single, false);
    $("#highlightToggle").focus();
  }
  if (ctx.history) {
    ctx.history[historyMode(ctx)].current = historySnapshot(ctx);
    updateHistoryButtons(ctx);
  }
}
function loadCut({ start, end, mark }, record = true) {
  const transaction = record ? historyTransaction(edit) : null;
  edit.trimPlay = false;
  $("#trimIn").value = $("#inRange").value = Number.isFinite(start) ? start : "";
  $("#trimOut").value = $("#outRange").value = Number.isFinite(end) ? end : "";
  const v = $("#viewer");
  if (v) {
    v.pause();
    v.currentTime = mark;
    showPlayhead(mark);
  }
  syncTrackLevels();
  estimate();
  commitHistory(transaction);
}
function pickHighlight(index) {
  if (!edit?.batch || edit.busy || edit.queueBusy || !edit.highlights.cuts[index]) return;
  const ctx = edit, draft = ctx.highlights,
    pick = $(`[data-highlight-index="${index}"]`);
  settleHistory(ctx);
  $(".highlightRow.is-active")?.classList.remove("is-active");
  $('.highlightPick[aria-current="true"]')?.removeAttribute("aria-current");
  pick.closest(".highlightRow").classList.add("is-active");
  pick.setAttribute("aria-current", "true");
  draft.active = index;
  loadCut(draft.cuts[index], false);
  if (ctx.history) ctx.history.batch.current = historySnapshot(ctx);
  updateHistoryButtons(ctx);
  pick.focus({ preventScroll: true });
  pick.scrollIntoView({ block: "nearest" });
}
function updateHighlights(o, invalidSettings) {
  const { cuts, active } = edit.highlights;
  Object.assign(cuts[active], { start: o.start, end: o.end });
  $(".highlightRow.is-active .highlightTime").textContent = cutLabel(cuts[active]);
  const selected = cuts.filter((c) => c.keep),
    count = selected.length,
    all = $("#highlightAll"),
    button = $("#exportHighlights");
  all.checked = count === cuts.length;
  all.indeterminate = count > 0 && count < cuts.length;
  $("#highlightCount").textContent = count + " selected";
  const length = selected.reduce((sum, c) => sum + (c.end - c.start), 0);
  $(".highlightSummary").textContent =
    (selected.every(validCut) ? cutTime(length) + " total" : "Check trim points") +
    " · Separate files on this PC only";
  button.textContent = `Export ${count} highlight${count === 1 ? "" : "s"}`;
  button.disabled = true;
  if (!count || invalidSettings) return;
  for (const cut of selected) {
    try {
      if (!validCut(cut)) throw Error("Choose valid trim points.");
      plan(edit.info, { ...o, start: cut.start, end: cut.end });
    } catch (e) {
      $("#editError").textContent = `Highlight ${cuts.indexOf(cut) + 1} · ${e.message}`;
      return;
    }
  }
  button.disabled = !!edit.busy || !!edit.queueBusy;
}
async function exportHighlights() {
  const ctx = edit;
  if (!ctx?.batch || !ctx.local || ctx.busy || ctx.queueBusy) return;
  estimate();
  if ($("#exportHighlights").disabled) return;
  const highlights = ctx.highlights.cuts
    .filter((cut) => cut.keep)
    .map(({ mark, start, end }) => ({ mark, start, end }));
  const options = { ...editOptions(), local: true, exportOnly: true, force: true };
  if (!validCut(options)) {
    options.start = highlights[0].start;
    options.end = highlights[0].end;
  }
  settleHistory(ctx);
  ctx.queueBusy = true;
  estimate();
  try {
    const jobs = await call("exportHighlights", { id: ctx.f.id, options, highlights });
    if (edit !== ctx) return;
    transferFilter = "all";
    navigate("transfers");
    toast(`${jobs.length} highlight${jobs.length === 1 ? "" : "s"} queued for export`);
  } catch (e) {
    if (edit !== ctx) return;
    ctx.queueBusy = false;
    estimate();
    $("#exportHighlights").focus();
    throw e;
  }
}
function audioMix() {
  const audio = [], volumes = {};
  for (const { index } of edit.info.audio) {
    const level = $("#volume" + index).valueAsNumber;
    if (!$("#audio" + index).checked) continue;
    audio.push(index);
    volumes[index] = level;
  }
  return { audio, volumes };
}
function syncTrackLevels() {
  const tracks = edit.info.audio;
  for (const { index, label: name } of tracks) {
    const input = $("#volume" + index),
      label = input.value + "%",
      level = input.valueAsNumber,
      track = input.closest(".trackChoice");
    $("#level" + index).value = label;
    input.setAttribute("aria-valuetext", label);
    const muted = !$("#audio" + index).checked || level === 0,
      button = track.querySelector(".trackMute");
    button.textContent = muted ? "Unmute" : "Mute";
    button.setAttribute("aria-pressed", String(muted));
    button.setAttribute("aria-label", (muted ? "Unmute " : "Mute ") + name);
    track.classList.toggle("is-muted", muted);
    track.style.setProperty("--wave-level", 100 - level + "%");
    track.style.setProperty("--gain-position", String((100 - level) / 100));
  }
  edit.mixer?.update(audioMix().volumes);
  edit?.redrawWaves?.();
}
function editOptions() {
  if (!edit?.info) throw Error("Wait for the clip to finish loading.");
  const compress = edit.compress && !edit.batch;
  return {
    local: true,
    force: !!edit.batch || $("#force").checked,
    preset: compress ? "custom" : "original",
    encoder: $("#enc").value,
    start: edit.batch ? $("#trimIn").valueAsNumber : +$("#trimIn").value,
    end: edit.batch ? $("#trimOut").valueAsNumber : +$("#trimOut").value,
    ...audioMix(),
    ...(compress ? {
      height: Math.min(edit.info.width, edit.info.height),
      fps: edit.info.fps || 60,
      size: +$("#target").value,
      kbps: 150000,
    } : {}),
  };
}
function estimate() {
  syncViewerNav();
  const o = editOptions(),
    info = edit.info,
    busy = !!edit.busy || !!edit.queueBusy,
    invalidCut = edit.batch && !validCut(o),
    invalidSettings = o.preset === "custom" && (!$("#target").value || !$("#target").checkValidity());
  if ($("#custom")) $("#custom").hidden = !!edit.batch;
  $("#forceRow").hidden = !!edit.batch;
  for (const el of $$(
    "#localDetails input,#localDetails select,.trimmer input,.trimmer button,.trackChoice input,.trackChoice button,#highlightPanel input,#highlightPanel button,#highlightBack,#player [data-act='proxy']",
  ))
    el.disabled = busy;
  $('[data-act="playTrim"]').disabled = busy || invalidCut || !$("#viewer");
  const sequenceState = edit.sequenceState,
    sequenceParts = Array.isArray(sequenceState) ? sequenceState : sequenceState?.parts || [],
    sequenceIndex = Array.isArray(sequenceState) ? 0 :
      sequenceState?.selected ?? sequenceState?.selectedIndex ?? sequenceState?.index ?? sequenceState?.active ?? 0,
    sequenceBusy = busy || !!edit.sequenceUI?.busy || !!edit.sequenceHost?.busy?.(),
    sequenceShare = !edit.batch && !!(edit.sequenceState || edit.sequenceMode);
  let sequenceDuration = 0, sequenceError = null;
  if (sequenceShare) {
    try {
      if (!sequenceParts.length || sequenceParts.length > 32 || !edit.rootId)
        throw Error("Sequence draft is not ready.");
      if (typeof window.ZipSequenceEditor?.validPart !== "function" ||
          typeof window.ZipSequenceEditor?.duration !== "function")
        throw Error("Sequence editing is unavailable. Reload the editor scripts.");
      for (const part of sequenceParts)
        window.ZipSequenceEditor.validPart(part, edit.sequenceHost?.info?.(part.id));
      sequenceDuration = window.ZipSequenceEditor.duration(edit);
    } catch (error) {
      sequenceError = error;
    }
  }
  const sequenceNote = `Sequence · ${sequenceParts.length} piece${sequenceParts.length === 1 ? "" : "s"} · ${fmt(Number(sequenceDuration) || 0)} · Original clips kept`;
  const split = $("#splitSegment");
  if (split) split.disabled = sequenceBusy || !!edit.batch || sequenceParts.length >= 32;
  const connect = $('#modal .modalFoot [data-act="account"]');
  if (connect) connect.disabled = sequenceBusy || !!edit.batch;
  if ($("#moveSegmentLeft")) $("#moveSegmentLeft").disabled = sequenceBusy || !edit.sequenceState || sequenceIndex <= 0;
  if ($("#moveSegmentRight")) $("#moveSegmentRight").disabled = sequenceBusy || !edit.sequenceState || sequenceIndex >= sequenceParts.length - 1;
  $("#selection").style.left = invalidCut ? "0%" : (100 * o.start) / info.duration + "%";
  $("#selection").style.width = invalidCut ? "0%" : (100 * (o.end - o.start)) / info.duration + "%";
  $(".editMain").style.setProperty("--wave-start", invalidCut ? "0%" : (100 * o.start) / info.duration + "%");
  $(".editMain").style.setProperty("--wave-end", invalidCut ? "0%" : (100 * o.end) / info.duration + "%");
  $("#clipLength").textContent = invalidCut ? "Invalid" : fmt(o.end - o.start);
  if ($("#mixNote"))
    $("#mixNote").textContent = !o.local
      ? "Original audio"
      : o.audio.length === 0
        ? "Muted"
        : o.audio.length > 1
          ? "Stereo mix"
          : "Single track";
  const actions = $$('[data-act="shareEdit"],[data-act="export"]');
  for (const b of actions) b.disabled = sequenceShare ? sequenceBusy || !!sequenceError : busy;
  $("#editError").textContent = "";
  const share = $('#modal [data-act="shareEdit"]');
  const copy = $('#modal [data-act="copy"]');
  if (copy) copy.hidden = true;
  if (share) share.hidden = false;
  if (edit.batch) updateHighlights(o, invalidSettings);
  try {
    if (sequenceError) throw sequenceError;
    if (invalidSettings) throw Error("Choose a size from 1 to 16,384 MiB.");
    if (invalidCut) throw Error("Choose valid trim points.");
    if (sequenceShare) {
      if (copy) copy.hidden = true;
      if (share) share.hidden = false;
      $("#shareNote").textContent = sequenceNote;
      $("#shareNote").title = "Sharing creates a new sequence clip. Original clips are not removed.";
      $("#estimate").innerHTML =
        `<div class="row"><small>Sequence</small><span class="tag">${sequenceParts.length} piece${sequenceParts.length === 1 ? "" : "s"}</span></div>
      <strong>${fmt(Number(sequenceDuration) || 0)}</strong>
      <div class="line"></div><div class="row"><small>Output</small><small>New clip · Originals kept</small></div>`;
    } else {
      const p = plan(info, o);
      if (!edit.batch) {
        if (copy) copy.hidden = !p.copy;
        if (share) share.hidden = !!copy && p.copy;
        const cleanup = share && !share.hidden && !edit.batch && !edit.cloudEditKey &&
          removableRecording(edit.f) && S.settings.removeAfterUpload !== false;
        const zpCapture = edit.f.captureKind || edit.f.recording || (edit.f.location === S.clips && edit.f.type === "video/mp4"),
          mixedCapture = zpCapture && info.audio.length > 1 && p.copy;
        $("#shareNote").textContent = (mixedCapture
          ? "Full clip · All audio tracks mixed locally"
          : p.copy ? "Full clip · All audio tracks" : o.audio.length ? "Selected clip and audio" : "Muted clip") +
          (cleanup ? p.copy ? " · Original removed after upload verification" : " · You’ll confirm before deleting the original" : "");
        $("#shareNote").title = (p.copy
          ? mixedCapture
            ? "Microphone and extra audio devices are mixed locally into one stereo soundtrack before upload."
            : "Sharing sends the full video with every audio track, including any microphone audio."
          : "Sharing sends your edit with the selected audio tracks.") +
          (cleanup ? p.copy
            ? " ZP control deletes the local original after Zipline verifies the upload."
            : " Before uploading, you’ll confirm that ZP control can delete the local original once Zipline verifies the edit." : "");
      }
      const bytes = p.estimate;
      const saved = Math.round((1 - bytes / info.size) * 100);
      $("#estimate").innerHTML =
        `<div class="row"><small>${p.copy ? "File size" : "Estimated size"}</small>${saved > 0 ? `<span class="tag good">−${saved}%</span>` : ""}</div>
      <strong>${size(bytes)}</strong>
      <div class="line"></div><div class="row"><small>Picture</small><small>${p.copy ? info.width + " × " + info.height : p.w + " × " + p.h} · ${Math.round(p.copy ? info.fps : p.fps)} fps</small></div>
      <div class="row"><small>Encoding</small><small>${p.copy ? "Original" : p.keepVideo ? "Video copied" : "H.264 · " + (p.kbps / 1000).toFixed(1) + " Mb/s"}</small></div>`;
    }
  } catch (e) {
    $("#editError").textContent = e.message;
    $("#estimate").innerHTML = "";
    if ($("#shareNote")) $("#shareNote").textContent = sequenceShare ? sequenceNote : "";
    for (const b of actions) b.disabled = true;
  }
  updateHistoryButtons();
}
function trim(side, n) {
  if (!edit.local || edit.busy || edit.queueBusy) return;
  beginHistoryTrim(edit);
  const max = edit.info.duration,
    min = Math.min(max, 0.1);
  let a = +$("#trimIn").value,
    b = +$("#trimOut").value;
  if (side === "in") a = Math.max(0, Math.min(n, b - min));
  else b = Math.min(max, Math.max(n, a + min));
  $("#inRange").value = $("#trimIn").value = a;
  $("#outRange").value = $("#trimOut").value = b;
  seekTrim(side);
  estimate();
}
function seekTrim(side) {
  edit.trimPlay = false;
  const { start, end } = editOptions();
  const v = $("#viewer");
  if (v) {
    v.pause();
    v.currentTime = side === "in" ? start : Math.max(start, end - 0.05);
  }
}
async function preparePlayback() {
  const ctx = edit;
  if (!ctx || ctx.busy || ctx.queueBusy || $("#viewer")) return;
  settleHistory(ctx);
  ctx.busy = true;
  estimate();
  $("#playbackStatus").textContent = "Preparing playback…";
  try {
    ctx.playbackKey = "player-" + crypto.getRandomValues(new Uint32Array(3)).join("-");
    const r = await call("preparePlayback", { id: ctx.f.id, key: ctx.playbackKey });
    if (edit !== ctx) return;
    $("#player .viewerPlaceholder").outerHTML = `<video src="${esc(r.src)}" controls playsinline id="viewer"></video>`;
    $("#playbackStatus").textContent = "";
    bindPlayer(ctx);
    if (ctx.batch) $("#viewer").currentTime = ctx.highlights.cuts[ctx.highlights.active].mark;
  } catch (e) {
    if (edit !== ctx) return;
    $("#playbackStatus").textContent = "";
    throw e;
  } finally {
    if (edit === ctx) {
      ctx.busy = false;
      estimate();
    }
  }
}
const removableRecording = (f) =>
  (f?.recording === true || ["replay", "highlight"].includes(f?.captureKind)) &&
  !f.favorite && !f.cloud && !f.temporary;
const recordingSelection = (f) =>
  JSON.stringify([f.id, !!f.cloud, f.recording === true, f.captureKind, !!f.favorite,
    !!f.temporary, f.name, f.location, f.size, f.created, f.type, f.share?.id]);
const recordingShare = (ctx, f, options, grants) =>
  !!ctx && ctx === edit && !!(grants.editorShare || grants.confirmDiscardOriginal) &&
  modalName === "editor" && !ctx.batch && !ctx.cloudEditKey && ctx.local && ctx.info &&
  !options.exportOnly && removableRecording(f) && S.settings.removeAfterUpload !== false;
function sameRecordingRequest(request) {
  if (edit !== request.ctx || modalName !== "editor" || !$("#modal").open || !edit.info) return false;
  const f = S.library.find((file) => file.id === request.id);
  if (!f || edit.f !== request.file) return false;
  let options;
  try {
    options = editOptions();
  } catch {
    return false;
  }
  return recordingShare(edit, f, options, { confirmDiscardOriginal: true }) &&
    recordingSelection(f) === request.selection && recordingSelection(edit.f) === request.selection &&
    JSON.stringify(options) === request.optionsKey &&
    cloudAccount() === request.account;
}
function confirmRecordingShare(ctx, f, options) {
  closeRecordingConfirm();
  const request = {
    ctx,
    file: f,
    id: f.id,
    selection: recordingSelection(f),
    optionsKey: JSON.stringify(options),
    account: cloudAccount(),
  };
  const dialog = document.createElement("dialog");
  dialog.className = "recordingConfirm";
  dialog.setAttribute("aria-labelledby", "recordingConfirmTitle");
  dialog.setAttribute("aria-describedby", "recordingConfirmText");
  dialog.innerHTML = `<div class="modalBody"><h2 id="recordingConfirmTitle">Share edit & delete original</h2>
    <p id="recordingConfirmText">Only the edited clip will be uploaded. After Zipline verifies it, ZP control deletes the original from this PC, including any audio or footage you cut. You can’t undo this edit.</p></div>
    <div class="modalFoot">${btn("cancelRecordingShare", "Cancel", "", "secondary")}${btn("confirmRecordingShare", "Share edit & delete original", "trash-2", "danger")}</div>`;
  dialog.querySelector('[data-act="cancelRecordingShare"]').id = "cancelRecordingShare";
  dialog.querySelector('[data-act="confirmRecordingShare"]').id = "confirmRecordingShare";
  document.body.append(dialog);
  request.dialog = dialog;
  recordingConfirm = request;
  dialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (recordingConfirm === request) closeRecordingConfirm(true);
  });
  dialog.addEventListener("close", () => {
    if (recordingConfirm === request) closeRecordingConfirm(true);
  });
  dialog.showModal();
  $("#cancelRecordingShare").focus({ preventScroll: true });
}
async function queueFile(f, options = {}, grants = {}) {
  if (edit?.batch || (recordingConfirm && !grants.confirmDiscardOriginal)) return;
  const ctx = edit, session = viewerSession;
  if (ctx?.queueBusy || session?.busy) return;
  if (grants.confirmDiscardOriginal) {
    const request = recordingConfirm;
    if (!request || !sameRecordingRequest(request)) {
      closeRecordingConfirm(true);
      throw Error("The clip, edit options, or Zipline account changed. Review the share again.");
    }
    closeRecordingConfirm();
  }
  const sequence = !!ctx && !!(ctx.sequenceState || ctx.sequenceMode) && !ctx.batch;
  if (!options.exportOnly && !S.user) {
    account(f.temporary ? "" : f.id);
    return;
  }
  let sequenceRequest = null;
  if (sequence) {
    const seqPayload = window.ZipSequenceEditor?.queue?.(ctx, { exportOnly: !!options.exportOnly });
    const seqParts = seqPayload?.sequence ?? seqPayload?.parts;
    const seqId = seqPayload?.id || ctx.rootId;
    if (!seqId || !Array.isArray(seqParts) || seqParts.length === 0)
      throw Error("Sequence draft is not ready. Add at least one piece before sharing or saving.");
    sequenceRequest = {
      id: seqId,
      sequence: seqParts,
      options: { ...seqPayload.options, local: true, force: true, exportOnly: !!options.exportOnly },
    };
  }
  const removeRecording = sequence ? false : recordingShare(ctx, f, options, grants);
  if (removeRecording && !plan(ctx.info, options).copy && !grants.confirmDiscardOriginal) {
    confirmRecordingShare(ctx, f, options);
    return;
  }
  if (ctx) settleHistory(ctx);
  if (ctx) ctx.queueBusy = true;
  if (session) session.busy = true;
  syncViewerNav();
  if (ctx) updateHistoryButtons(ctx);
  try {
    if (sequenceRequest) await call("queue", sequenceRequest);
    else await call("queue", {
      id: f.id,
      options,
      ...(removeRecording ? { removeRecording: true } : {}),
      ...(removeRecording && grants.confirmDiscardOriginal ? { confirmDiscardOriginal: true } : {}),
    });
  } finally {
    if (ctx) ctx.queueBusy = false;
    if (session) session.busy = false;
    syncViewerNav();
    if (ctx) updateHistoryButtons(ctx);
  }
  if (edit !== ctx || session !== viewerSession) return;
  closeModal();
  toast(options.exportOnly ? "Export queued" : "Upload queued");
  if (options.exportOnly || tab !== "library") navigate("transfers");
}
function account(id) {
  if (!S.user && edit?.info && !edit.batch && modalName === "editor") return connectInEditor(edit);
  if (id) restore = { id, options: edit?.info && edit.local ? editOptions() : null };
  else if (edit?.f?.temporary) restore = null;
  sectionTab = "account";
  navigate("settings");
}
async function picked(files, force = false) {
  if (!files?.length) return;
  S = await call("model");
  navigate("library");
  if (files.length === 1) {
    await openFile(files[0], force);
    return;
  }
  queuedImports = files;
  modal(
    "multi",
    titlebar(
      "Added " + files.length + " files",
      "On this PC · " + size(files.reduce((a, f) => a + f.size, 0)),
      "folder",
    ) +
      `<div class="modalBody stack"><p>Review files individually on this PC to trim them or adjust audio. Upload originals keeps every audio track unchanged. To mix selected ZP capture tracks locally, open a file and choose Share on Zipline.</p>
    ${files.map((f) => `<div class="row">${icon(symbols[kind(f)])}<span class="truncate">${esc(displayTitle(f.name))}</span><div class="spacer"></div><small>${size(f.size)}</small></div>`).join("")}</div>
    <div class="modalFoot">${btn("close", "Done", "", "secondary")}${S.user ? btn("sendAll", "Upload originals", "cloud-upload", "primary") : btn("account", "Connect Zipline", "cloud", "primary")}</div>`,
  );
}

let transferFilter = "all";
function transfers() {
  const issueCount = S.jobs.filter(transferIssue).length;
  const jobs = S.jobs.filter(
    (j) =>
      transferFilter === "all" ||
      (transferFilter === "active"
        ? active(j)
        : transferFilter === "issues"
          ? transferIssue(j)
          : j.stage === "Done"),
  );
  const previewLabels = {
    direct: "Ready to share",
    failed: "Preview failed",
    ready: "Ready to share",
    published: "Ready to share",
    unavailable: "Preview unavailable",
    unconfirmed: "Preview unconfirmed",
    processing: "Preview processing",
  };
  const stage = (j) =>
    j.stage === "Done"
      ? j.deleted
        ? "Deleted"
        : j.preview === "failed"
          ? previewLabels.failed
        : j.automatic
          ? "Uploaded"
        : j.exportOnly
          ? "Saved"
          : previewLabels[j.preview] || "Uploaded"
      : j.stage;
  const jobHtml = (j) => {
    const busy = active(j),
      fail = transferIssue(j),
      publishing = j.video && !j.remote && (j.stage === "Processing" ||
        (j.stage === "Uploading" && j.percent === 100)),
      link = !j.deleted && j.remote,
      waiting = ["Waiting for account", "Waiting for connection"].includes(j.stage),
      temporaryEdit = String(j.libraryId || "").startsWith("edit-") && !j.accepted,
      deadRetry = (temporaryEdit || (j.localRemoved && !j.accepted)) && ["Failed", "Interrupted", "Canceled"].includes(j.stage),
      retry = !j.automatic && !deadRetry && !busy && !j.deleted && (j.stage !== "Done" ||
        (link && ["unconfirmed", "processing", "failed", "unavailable"].includes(j.preview))),
      storage = j.localRemoved ? " · Local copy removed" : "";
    const c = busy ? "accent" : fail ? "red" : "muted";
    return `<article class="transfer${fail ? " failed" : ""}">
      <span class="transferIcon${fail ? " red" : ""}">${icon(j.exportOnly && !j.automatic ? "save" : "cloud-upload", 18)}</span>
      <div class="transferDetails">
        <div class="transferHead"><h4 class="truncate" title="${esc(displayTitle(j.name))}">${esc(displayTitle(j.name))}</h4><span class="${c} jobStage">${esc(publishing ? "Processing" : stage(j))}${busy && j.percent > 0 && j.percent < 100 ? " · " + j.percent + "%" : ""}</span></div>
        <div class="smalltext transferMeta">${j.automatic ? "Automatic · " : ""}${when(j.created)}${storage}</div>
        ${publishing ? `<div class="processingNote" role="status">${icon("loader-circle", 14)}Video is still being processed</div>`
          : busy && !waiting ? `<div class="progress"><span style="width:${j.percent}%"></span></div>` : ""}
        ${fail && transferError(j) ? `<div class="error">${esc(transferError(j))}${temporaryEdit && ["Failed", "Interrupted"].includes(j.stage) ? " Reopen the original in Library to try again." : ""}</div>` : ""}
        ${link ? `<div class="linkText truncate" title="${esc(link.url)}">${esc(link.url)}</div>` : ""}
      </div>
      <div class="row wrap transferButtons">${link ? btn("copyJob", "Copy link", "link", "small primary", j.id) + tiny("rawJob", "copy", "Copy raw link", j.id) : ""}
      ${j.output && !j.localRemoved ? btn("showJob", "Show file", "folder-open", "small", j.id) : ""}
      ${waiting && !S.user ? btn("account", "Connect Zipline", "cloud", "small secondary") : ""}
      ${retry ? btn("retry", j.accepted ? "Recheck" : "Retry", "refresh-cw", "small", j.id) : ""}
      ${busy ? tiny("cancel", "x", j.accepted ? "Stop checking" : "Cancel", j.id) : ""}</div>
    </article>`;
  };
  const blank = empty("arrow-up-down", "No transfers here", "Uploads, exports, and video processing will appear here.", btn("nav", "Browse local files", "layout-grid", "secondary", "library"));
  $("#page").innerHTML = `<div class="toolsView transfersView">${pageTitle(
    "Transfers",
    btn("clear", "Clear finished", "check-check", "ghost small"),
    issueCount || visibleJobs().length || null,
  )}<div class="toolbar">${[
    ["all", "All"],
    ["active", "Active"],
    ["done", "Completed"],
    ["issues", issueCount ? `Needs attention (${issueCount})` : "Needs attention"],
  ]
    .map(([key, title]) =>
      btn("transferFilter", title, "", "filter " + (key === transferFilter ? "on" : ""), key),
    )
    .join("")}</div><div class="transfersList">${jobs.length ? jobs.map(jobHtml).join("") : blank}</div></div>`;
}
const textInput = (id, value = "", placeholder = "", type = "text") =>
  `<input id="${id}" type="${type}" value="${esc(value)}" placeholder="${esc(placeholder)}" spellcheck="false" autocomplete="off">`;
const message = (html) => `<div class="notice">${icon("info", 16)}<span>${html}</span></div>`;
const toolsSection = (title, body, sub = "") =>
  `<section class="toolsSection"><div class="toolsSectionHead"><h2>${esc(title)}</h2>${sub ? `<p>${esc(sub)}</p>` : ""}</div>${body}</section>`;
const shortcutHelp = "Select a shortcut, then press keys or a mouse side button. Esc cancels. Backspace or Delete clears it.";
const shortcutPrompt = "Press your shortcut now. Mouse 4 and Mouse 5 work too. Esc cancels. Backspace or Delete clears it.";
const shortcutFields = () => [
  ["recordKey", "Start or stop recording"],
  ["replayKey", "Save instant replay"],
  ["startReplayKey", "Start or stop instant replay"],
  ["replay15Key", replayLabel(15)],
  ["replay30Key", replayLabel(30)],
  ["replay60Key", replayLabel(60)],
  ["bookmarkKey", "Add recording bookmark"],
  ["libraryKey", connected() ? "Open Library" : "Open local files"],
  ["pasteKey", "Review clipboard"],
];
let listening = null;
const shortcutModifiers = (e) =>
  [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Meta"].filter(Boolean);

// Use physical key codes recognized by both global-hotkey and Windows.
function shortcutKey(code) {
  if (/^(Key[A-Z]|Digit[0-9])$/.test(code)) return code.slice(-1);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
  if (/^Numpad([0-9]|Add|Clear|Comma|Decimal|Divide|Enter|Equal|Multiply|Subtract)$/.test(code)) return code;
  if ([
    "Space", "Enter", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End",
    "PageUp", "PageDown", "Insert", "Pause", "ScrollLock", "PrintScreen", "CapsLock", "NumLock",
    "Backquote", "Backslash", "BracketLeft", "BracketRight", "Comma", "Equal", "Minus",
    "Period", "Quote", "Semicolon", "Slash", "IntlBackslash", "IntlRo", "IntlYen",
    "AudioVolumeUp", "AudioVolumeDown", "AudioVolumeMute", "MediaPlayPause",
    "MediaStop", "MediaTrackNext", "MediaTrackPrevious", "MediaPlay", "MediaPause", "MediaSelect",
    "BrowserBack", "BrowserForward", "BrowserHome", "BrowserStop", "BrowserFavorites", "BrowserSearch",
    "BrowserRefresh", "LaunchApp1", "LaunchApp2", "LaunchMail", "ContextMenu", "Help",
    "Convert", "KanaMode", "NonConvert",
  ].includes(code)) return code;
}

function shortcutIdentity(value) {
  const aliases = { control: "ctrl", option: "alt", cmd: "meta", command: "meta", super: "meta",
    numpadenter: "enter", intlro: "intlbackslash", intlyen: "backslash" };
  return value.toLowerCase().split("+").map((part) => {
    const key = part.trim().replace(/^(?:key([a-z])|digit([0-9]))$/, "$1$2");
    return Object.hasOwn(aliases, key) ? aliases[key] : key;
  }).sort().join("+");
}

function showShortcut(input, text = "") {
  const hint = input.nextElementSibling;
  hint.textContent = text;
  hint.hidden = !text;
  input.style.color = text ? "transparent" : "";
  input.placeholder = text ? "" : "Disabled";
}
function endShortcut() {
  if (!listening) return;
  const { input, timer, status } = listening;
  listening = null;
  clearInterval(timer);
  showShortcut(input);
  status.textContent = shortcutHelp;
  call("shortcutCapture", { active: false }).catch(report);
  input.blur();
}

function beginShortcut(input) {
  if (listening?.input === input) return;
  endShortcut();
  const status = $("#shortcutStatus");
  const renew = () => {
    if (!input.isConnected || document.activeElement !== input) return endShortcut();
    call("shortcutCapture", { active: true }).then((active) => {
      if (active === false) throw Error("ZP control couldn't pause shortcuts. Select the field to try again.");
    }).catch((error) => {
      if (listening?.input === input) {
        endShortcut();
        report(error);
      }
    });
  };
  listening = { input, status, timer: setInterval(renew, 10000) };
  status.textContent = shortcutPrompt;
  showShortcut(input, "Press a shortcut…");
  renew();
}

function shortcutPress(e) {
  if (!listening || e.target !== listening.input) return;
  e.stopImmediatePropagation();
  if (e.key === "Tab") return;
  e.preventDefault();
  if (e.repeat || e.isComposing) return;
  const { input, status } = listening;
  if (e.key === "Escape") return endShortcut();
  const mods = shortcutModifiers(e);
  if (["Control", "Shift", "Alt", "Meta"].includes(e.key)) {
    status.textContent = mods.join("+") + "+…";
    showShortcut(input, status.textContent);
    return;
  }
  const clear = e.key === "Backspace" || e.key === "Delete";
  const key = shortcutKey(e.code);
  if (!clear && !key) {
    showShortcut(input, "Try again…");
    status.textContent = "Unsupported key. Try a letter, number or function key, such as Ctrl+Shift+F9, or mouse side button 4 or 5.";
    return;
  }
  const value = clear ? "" : [...mods, key].join("+");
  commitShortcut(input, value);
}

function commitShortcut(input, value) {
  const { status } = listening;
  const duplicate = value && shortcutFields().find(([id]) =>
    id !== input.id && shortcutIdentity($("#" + id).value) === shortcutIdentity(value));
  if (duplicate) {
    showShortcut(input, "Already used");
    status.textContent = value + " is already used for “" + duplicate[1] + "”. Choose another shortcut.";
    return;
  }
  input.value = value;
  endShortcut();
  status.textContent = (value || "Shortcut cleared") + " · Select Save settings to apply.";
}

let mouseShortcut = null;
function shortcutMouse(e) {
  if (e.type === "mousedown") {
    mouseShortcut = null;
    if (!listening || document.activeElement !== listening.input || !listening.input.isConnected || (e.button !== 3 && e.button !== 4)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    mouseShortcut = { button: e.button, up: false, aux: false };
    commitShortcut(listening.input, "Mouse " + (e.button + 1));
    return;
  }
  if (mouseShortcut?.button !== e.button) return;
  e.preventDefault();
  e.stopImmediatePropagation();
  if (e.type === "mouseup") mouseShortcut.up = true;
  else mouseShortcut.aux = true;
  if (mouseShortcut.up && mouseShortcut.aux) mouseShortcut = null;
}
window.addEventListener("keydown", (e) => {
  if (!recordingConfirm) return;
  e.stopImmediatePropagation();
  if (e.key === "Escape") {
    e.preventDefault();
    closeRecordingConfirm(true);
  } else if (e.key === "Tab") {
    e.preventDefault();
    const controls = $$(".recordingConfirm button:enabled"),
      index = controls.indexOf(document.activeElement),
      next = index < 0 ? (e.shiftKey ? controls.length - 1 : 0) :
        (index + (e.shiftKey ? -1 : 1) + controls.length) % controls.length;
    controls[next]?.focus({ preventScroll: true });
  }
}, true);
window.addEventListener("keydown", shortcutPress, true);
window.addEventListener("mousedown", shortcutMouse, true);
window.addEventListener("mouseup", shortcutMouse, true);
window.addEventListener("auxclick", shortcutMouse, true);
window.addEventListener("blur", endShortcut);
window.addEventListener("pagehide", () => {
  endShortcut();
  window.ZipMic.dispose();
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) endShortcut();
});

function settings() {
  endShortcut();
  const st = S.settings,
    tabs = [
      ["account", "Account"],
      ["library", "On this PC"],
      ["upload", "Sharing"],
      ["shortcuts", "Shortcuts"],
      ["system", "Windows"],
    ];
  const bar = `<div class="toolbar">${tabs.map(([k, n]) => btn("section", n, "", "filter " + (sectionTab === k ? "on" : ""), k)).join("")}</div>`;
  let html = "";
  if (sectionTab === "account") {
    const summary = S.user
      ? `<div class="accountRow row"><span class="avatar signed">${esc(S.user.name[0].toUpperCase())}</span><div class="spacer"><h3>${esc(S.user.name)}</h3><small>${esc(st.server)}</small></div>${btn("disconnect", "Disconnect", "cloud-off", "secondary")}</div>`
      : "";
    const metrics = stats
      ? `<div class="metrics">${[
          ["Storage used", size(stats.storageUsed)],
          ["Uploads", stats.filesUploaded],
          ["Views", stats.views],
          ["Favorites", stats.favoriteFiles],
        ]
          .map(([k, v]) => `<div><small>${k}</small><strong>${esc(v ?? "Unknown")}</strong></div>`)
          .join("")}</div>`
      : "";
    html =
      `<div class="accountOverview">${summary}${metrics}</div>` +
      toolsSection(
        S.user ? "Update connection" : "Connect your Zipline",
        `<div class="settingsRows">${connectionFields()}</div>
      <div class="settingsActions"><div class="help spacer">${iconInline("shield-check")} ${S.sessionOnly ? "Session only on this device." : "Encrypted for your Windows account."}</div>
      ${btn("connect", S.user ? "Test & update" : "Connect Zipline", "cloud", "primary")}</div><div class="error" id="connError"></div>`,
        "Connect to upload files and share links. You can still record offline.",
      );
  }
  if (sectionTab === "library") {
    html =
      toolsSection(
        "Watched folder",
        `<div class="settingsRows"><div class="watchRow"><input id="watch" value="${esc(st.watch)}" readonly placeholder="No external folder selected">${btn("browseWatch", "Browse", "folder-open", "secondary")}${tiny("removeWatch", "x", "Stop watching")}</div></div>
    ${S.scanError ? `<p class="error">${esc(S.scanError)}</p>` : ""}${message("Imported files stay local. Removing a watched folder leaves existing items in your library.")}`,
        "Import finished videos, images, and audio from one additional folder. Subfolders are excluded.",
      ) +
      toolsSection(
        "Playback",
        `<div class="settingsRows">${check(
          "hover",
          st.hover,
          "Play clips on hover",
          "Preview local videos silently when the pointer rests on a thumbnail.",
        )}</div>`,
      ) +
      toolsSection(
        "Local storage",
        `<div class="settingsRows">${[
          ["Recordings and clipboard", S.clips, "record"],
          ["Saved copies and highlights", S.exportsFolder, "export"],
        ]
          .map(
            ([name, value, k]) =>
              `<div class="storageRow"><div class="spacer truncate"><h4>${name}</h4><p class="path">${esc(value)}</p></div>${tiny("folder", "folder-open", "Open folder", k)}</div>`,
          )
          .join("")}</div>`,
      );
  }
  if (sectionTab === "upload") {
    html = toolsSection(
      "Share clips on Zipline",
      `<div class="settingsRows uploadDefaults">
    ${check("removeAfterUpload", st.removeAfterUpload !== false, "Remove local clips after verification",
      "When you share a recording, replay or highlight from the editor, ZP control removes the original after Zipline verifies the upload. Edits ask for confirmation. Favorites, imports and saved copies stay on this PC.")}
    ${field(
      "Copy after manual upload",
      select(
        "copyMode",
        [
          ["normal", "Share link"],
          ["raw", "Direct file link"],
          ["off", "Do not copy"],
        ],
        st.copy,
      ),
    )}
    <details id="uploadAdvanced" class="advanced"><summary>Advanced settings</summary><div class="settingsRows">
    ${field("Video encoder", select("defEnc", encoderChoices(st.encoder), st.encoder))}
    ${field(
      "Upload part size",
      select(
        "chunk",
        [1, 2, 4, 8, 16, 32, 64].map((x) => [x, x + " MiB"]),
        st.chunk,
      ),
      "Only affects how files transfer. Video quality stays the same.",
    )}
    </div></details></div>`,
      "Replays, recordings and highlights stay on this PC until you share them.",
    );
    go(getEncoders);
  }
  if (sectionTab === "shortcuts") {
    html = toolsSection(
      "Global shortcuts",
      `<div class="settingsRows shortcutRows">
      ${shortcutFields().map(([key, name]) => field(name,
        `<span class="shortcutInput" style="position:relative;min-width:0">
          <input id="${key}" readonly autocomplete="off" placeholder="Disabled" value="${esc(st[key])}" aria-describedby="shortcutStatus">
          <span class="shortcutPreview" aria-hidden="true" hidden style="position:absolute;inset:0;display:grid;place-items:center;pointer-events:none;color:var(--txt)"></span>
        </span>`,
      )).join("")}
    </div>
    <p id="shortcutStatus" class="help" role="status">${shortcutHelp}</p>
    ${message("Shortcuts work in the tray. Start replay uses your selection in Capture, then the active game or the only game open. With no game detected, it records the entire active display. If several games are open, focus the one you want.")}
    <div class="error">${esc(S.hotkeyError)}</div>`,
    );
  }
  if (sectionTab === "system") {
    html =
      toolsSection(
        "Desktop integration",
        `<div class="settingsRows">${check("tray", st.tray, "Close to the system tray", "Keep shortcuts available. Active capture and transfers always stay in the tray.")}
    ${check("notify", st.notify, "ZP control notifications", "Show uploads, previews and errors at the top of your screen.")}
    ${check("replaySound", st.replaySound !== false, "Play a sound when a replay is saved", "Works even when ZP control notifications are off.")}
    ${check("replayHud", st.replayHud !== false, "Show replay tips", "See the replay shortcut and save confirmation on your desktop and in windowed or borderless games.")}
    ${check("context", st.context, "Add “Upload to Zipline” to File Explorer", "Opens the selected file for review. Disable before moving or deleting ZP control. On Windows 11 check Show more options.")}
    </div>`,
      ) +
      toolsSection(
        "About",
        `<div class="aboutRow"><img alt="" src="/mark.svg" width="38"><div><h3>ZP control · ${esc(S.version)}</h3><p>${S.installedBuild ? "Installed" : "Portable"} · Windows x64</p></div></div>
        ${S.installedBuild
          ? `<div class="settingsRows">${check("autoUpdate", st.autoUpdate !== false, "Automatic updates", "Check GitHub at startup. Install signed updates immediately and restart ZP control.")}</div>
            <p class="help" id="updateStatus" role="status">${st.autoUpdate === false ? "Automatic updates are off." : esc(updateStatus || "Waiting to check for updates…")}</p>`
          : `<p class="help">To update, quit ZP control and extract the latest portable ZIP from GitHub.</p>`}`,
      );
  }
  $("#page").innerHTML = `<div class="toolsView settingsView">${pageTitle("Settings")}${bar}<div class="col settingsBody">${html}${sectionTab === "account" ? "" : `<div class="row settingsSaveRow"><div class="spacer"></div>${btn("saveSettings", "Save settings", "check", "primary")}</div>`}</div></div>`;
  for (const input of $$(".shortcutRows input")) {
    input.addEventListener("focus", () => beginShortcut(input));
    input.addEventListener("blur", endShortcut);
    input.addEventListener("keyup", (e) => {
      if (listening?.input !== input || !["Control", "Shift", "Alt", "Meta"].includes(e.key)) return;
      if (!listening.status.textContent.endsWith("+…")) return;
      const mods = shortcutModifiers(e);
      listening.status.textContent = mods.length ? mods.join("+") + "+…" : shortcutPrompt;
      showShortcut(input, mods.length ? mods.join("+") + "+…" : "Press a shortcut…");
    });
  }
  if ($("#server"))
    $("#server").addEventListener("input", () => {
      if ($("#cdn").value === st.cdn) $("#cdn").value = "";
    });
}
async function saveSettings() {
  const updates = {};
  if (sectionTab === "library") {
    updates.watch = $("#watch").value;
    updates.hover = $("#hover").checked;
  }
  if (sectionTab === "system") {
    for (const key of ["tray", "notify", "replaySound", "replayHud", "context"]) updates[key] = $("#" + key).checked;
    if (S.installedBuild) updates.autoUpdate = $("#autoUpdate").checked;
  }
  if (sectionTab === "shortcuts") {
    endShortcut();
    const assigned = new Map();
    for (const [key, name] of shortcutFields()) {
      const value = $("#" + key).value.trim();
      const id = shortcutIdentity(value);
      if (value && assigned.has(id))
        throw Error(value + " is used for both “" + assigned.get(id) + "” and “" + name + "”. Choose a different shortcut.");
      assigned.set(id, name);
      updates[key] = value;
    }
  }
  if (sectionTab === "upload")
    Object.assign(updates, {
      removeAfterUpload: $("#removeAfterUpload").checked,
      encoder: $("#defEnc").value,
      chunk: +$("#chunk").value,
      copy: $("#copyMode").value,
    });
  const justEnabled = updates.autoUpdate && !S.settings.autoUpdate;
  S = await call("settings", updates);
  if (justEnabled) updateStatus = "ZP control will check on the next launch.";
  renderShell();
  settings();
  toast("Settings saved");
}
function connectionFields(prefix = "") {
  const input = (id, value, placeholder, type) => textInput(prefix + id, value, placeholder, type);
  return `${field("Server address", input("server", S.settings.server, "https://zipline.example.com"))}
    ${field("Public link address", input("cdn", S.settings.cdn, "Leave blank to use the server"), "Optional address for shared files. ZP control never sends your API token here.")}
    ${field("API token", input("token", "", "Paste your token", "password"), "Use the token from your Zipline account settings.")}`;
}
async function connectAccount(prefix = "") {
  const read = id => $("#" + prefix + id), token = read("token");
  S = await call("connect", {
    server: read("server").value.trim(),
    cdn: read("cdn").value.trim(),
    token: token.value,
  });
  resetCloudAccount();
  token.value = "";
  toast("Connected to " + S.user.name);
  go(refreshStats);
}

// Keep the local timeline, undo stack and live mixer mounted throughout sign-in.
// Connecting never submits the edit. Sharing is a separate, explicit action.
function connectInEditor(ctx) {
  if ($("#editorAccount") || ctx.busy || ctx.queueBusy || ctx.sequenceHost?.busy?.()) return;
  window.ZipSequenceEditor.stop(ctx);
  $("#viewer")?.pause();
  const dialog = document.createElement("dialog");
  dialog.id = "editorAccount";
  dialog.setAttribute("aria-labelledby", "editorAccountTitle");
  dialog.innerHTML = `<div class="modalBody stack">
    <h2 id="editorAccountTitle">Connect Zipline</h2>
    ${connectionFields("editor-")}
    <small>${S.sessionOnly ? "Session only on this device." : "Encrypted for your Windows account."}</small>
    <div class="error" role="alert"></div>
    <div class="row"><span class="spacer"></span><button type="button" class="secondary">Cancel</button>
    <button type="button" class="primary">Connect</button></div></div>`;
  $("#modal").append(dialog);
  const cancel = dialog.querySelector(".secondary"), submit = dialog.querySelector(".primary");
  const error = dialog.querySelector(".error");
  dialog.addEventListener("keydown", event => {
    event.stopPropagation();
    if (event.key === "Enter" && event.target.id === "editor-token") submit.click();
  });
  dialog.addEventListener("cancel", event => {
    if (submit.disabled) event.preventDefault();
  });
  dialog.addEventListener("close", () => dialog.remove(), { once: true });
  cancel.onclick = () => dialog.close();
  submit.onclick = async () => {
    if (edit !== ctx || submit.disabled) return;
    submit.disabled = cancel.disabled = true;
    submit.textContent = "Connecting…";
    error.textContent = "";
    try {
      await connectAccount("editor-");
    } catch (e) {
      submit.disabled = cancel.disabled = false;
      submit.textContent = "Connect";
      error.textContent = e.message;
      return;
    }
    dialog.close();
    renderShell();
    if (edit !== ctx || modalName !== "editor") return;
    const action = $('#modal .modalFoot [data-act="account"]');
    if (action) action.outerHTML = btn("shareEdit", "Share on Zipline", "cloud-upload", "primary");
    if (ctx.sequenceMergeOpen) {
      ctx.sequenceMerge?.destroy();
      ctx.sequenceMerge = null;
      window.ZipSequenceEditor.mount(ctx, ctx.sequenceHost);
    }
    estimate();
    $('#modal .modalFoot [data-act="shareEdit"]')?.focus({ preventScroll: true });
  };
  dialog.showModal();
}
async function connect() {
  const b = $('[data-act="connect"]');
  b.disabled = true;
  b.textContent = "Connecting…";
  try {
    await connectAccount();
    if (restore) {
      const { id, options: o } = restore;
      restore = null;
      navigate("library");
      const file = S.library.find((f) => f.id === id);
      if (!file) return;
      await openFile(file, o?.preset === "custom");
      if (o && edit?.info && edit.f.id === id) {
        $("#enc").value = o.encoder;
        if ($("#target")) $("#target").value = o.size;
        $("#force").checked = o.force;
        $("#trimIn").value = $("#inRange").value = o.start;
        $("#trimOut").value = $("#outRange").value = o.end;
        for (const a of edit.info.audio) {
          $("#audio" + a.index).checked = o.audio.includes(a.index);
          $("#volume" + a.index).value = o.volumes?.[a.index] ?? 100;
        }
        syncTrackLevels();
        estimate();
      }
    } else {
      navigate(homeTab());
    }
  } catch (e) {
    if ($("#connError")) $("#connError").textContent = e.message;
    else report(e);
    b.disabled = false;
    b.textContent = "Connect Zipline";
  }
}

let lastCapture = null,
  capBusy = false,
  devicesRequest = 0,
  sourcesRequest = 0;
let captureAudioDevices = { inputs: [], outputs: [] },
  captureAudioDevicesReady = false;
let gameOnlyRequested,
  gameOnlyDisplayOptIn = false;
const gameOnlyHelp = "Includes in-game chat.";
function syncGameOnly() {
  const gameOnly = $("#cap_gameOnly"),
    system = $("#cap_system"),
    source = $("#source")?.value || "";
  if (!gameOnly) return;
  if (gameOnlyRequested === undefined) gameOnlyRequested = gameOnly.checked;
  const game = source.startsWith("hwnd:"),
    display = source.startsWith("hmonitor:");
  if (display && gameOnlyRequested === true && !gameOnlyDisplayOptIn && system)
    system.checked = false;
  gameOnly.disabled = !game;
  gameOnly.checked = game && gameOnlyRequested === true;
  if (gameOnly.checked && system) system.checked = true;
  const note = gameOnly.closest(".choice")?.querySelector("small");
  if (note)
    note.textContent =
      display && gameOnlyRequested === true && !gameOnlyDisplayOptIn
        ? "Turn on System audio to record other apps."
        : !game
          ? "Select a game window to use this."
          : gameOnlyHelp;
}
const captureKeys = [
  "game", "fps", "height", "seconds", "mbps", "system", "gameOnly", "mic",
  "cursor", "encoder", "micDevice", "micVolume", "outputDevice", "extraAudio",
];
function captureFields(value, keys = captureKeys) {
  return Object.fromEntries(
    keys.filter((key) => value?.[key] !== undefined).map((key) => [key, value[key]]),
  );
}
function captureSettings(cfg = captureForm(), keys = captureKeys) {
  const { game, ...fields } = captureFields(captureConfig(cfg, false), keys);
  return {
    ...captureFields(S.settings.capture),
    ...fields,
    game: S.settings.capture?.game ?? game ?? "",
  };
}
function captureConfig(cfg, replay) {
  const source = cfg?.source || "",
    display = source.startsWith("hmonitor:"),
    requested = cfg?.gameOnly === true,
    gameOnly = requested && !display,
    fields = captureFields(cfg);
  fields.gameOnly = gameOnly;
  if (display && requested) fields.system = false;
  return {
    source,
    sourceName: cfg?.sourceName || "",
    ...fields,
    replay,
  };
}
async function saveCaptureSettings(autoReplay, cfg = captureForm()) {
  const extraAudio = extraAudioDraft();
  validateExtraAudio({ ...cfg, extraAudio });
  cfg = { ...cfg, extraAudio: extraAudio.filter((device) => device.name) };
  const keys = autoReplay
    ? ["fps", "height", "seconds", "mbps", "cursor", "encoder", "mic", "micDevice", "micVolume", "outputDevice", "extraAudio"]
    : captureKeys;
  const updates = { capture: captureSettings(cfg, keys) };
  if (autoReplay) updates.autoReplay = autoReplay;
  S = await call("settings", updates);
  lastCapture = { ...lastCapture, ...cfg };
  renderShell();
}
function deviceChoices(names, selected, placeholder = "Windows default") {
  const list = Array.isArray(names) ? names : [];
  return [
    ["", placeholder],
    ...list.map((name) => [name, name]),
    ...(selected && !list.includes(selected)
      ? [[selected, selected + " (disconnected)"]]
      : []),
  ];
}
function extraAudioDraft() {
  const list = $("#extraAudio");
  if (list?.dataset.ready === "true") {
    return $$("#extraAudio .extraAudioRow").map((row) => ({
      kind: row.querySelector(".extraAudioKind").value,
      name: row.querySelector(".extraAudioName").value,
    }));
  }
  const saved = lastCapture?.extraAudio ?? S.settings.capture?.extraAudio ?? [];
  return Array.isArray(saved) ? saved.map((device) => ({
    kind: device?.kind === "output" ? "output" : "input",
    name: typeof device?.name === "string" ? device.name : "",
  })) : [];
}
function extraAudioRow(device = { kind: "input", name: "" }) {
  const kind = device.kind === "output" ? "output" : "input",
    name = typeof device.name === "string" ? device.name : "",
    row = document.createElement("div");
  row.className = "extraAudioRow";
  row.innerHTML = `<select class="extraAudioKind" aria-label="Additional audio device type">${options([["input", "Input"], ["output", "Output"]], kind)}</select>
    <select class="extraAudioName" aria-label="Additional audio device name">${options(deviceChoices(captureAudioDevices[kind === "input" ? "inputs" : "outputs"], name, "Choose device"), name)}</select>
    <button type="button" class="removeAudioDevice ghost icon" aria-label="Remove additional audio device" title="Remove device">${icon("x", 16)}</button>`;
  return row;
}
function syncExtraAudioWarning() {
  for (const name of $$("#extraAudio .extraAudioName"))
    name.title = name.value;
  const warning = $("#extraAudioWarning");
  if (!warning) return;
  const devices = extraAudioDraft(), messages = [], seen = new Set();
  if (devices.length > 6) messages.push("Choose at most 6 additional audio devices.");
  for (const device of devices) {
    const key = device.kind + "\0" + device.name;
    if (device.name && seen.has(key)) messages.push("Duplicate device: " + device.name + ".");
    seen.add(key);
    if (!device.name) {
      messages.push("Choose a device for every additional audio row, or remove the row.");
      continue;
    }
    const primary = device.kind === "input" ? $("#micDevice")?.value : $("#outputDevice")?.value;
    if (primary && primary === device.name)
      messages.push(device.name + " duplicates the selected primary " + (device.kind === "input" ? "microphone" : "system audio output") + ".");
    const available = captureAudioDevices[device.kind === "input" ? "inputs" : "outputs"];
    if (captureAudioDevicesReady && !available.includes(device.name))
      messages.push(device.name + " is disconnected. Refresh devices and choose it again.");
  }
  warning.textContent = [...new Set(messages)].join(" ");
}
function rememberExtraAudio() {
  if (!$("#extraAudio")) return;
  lastCapture = { ...lastCapture, extraAudio: extraAudioDraft() };
  syncExtraAudioWarning();
  const note = $("#autoPrivacy");
  if (note) note.dispatchEvent(new Event("extraAudioChange"));
}
function bindExtraAudioDevices() {
  const list = $("#extraAudio");
  if (!list) return;
  const devices = extraAudioDraft();
  list.dataset.ready = "true";
  list.replaceChildren(...devices.map(extraAudioRow));
  $("#addAudioDevice").disabled = list.children.length >= 6;
  list.addEventListener("change", (event) => {
    const row = event.target.closest(".extraAudioRow");
    if (!row) return;
    if (event.target.classList.contains("extraAudioKind")) {
      const name = row.querySelector(".extraAudioName");
      name.value = "";
      name.innerHTML = options(deviceChoices(captureAudioDevices[event.target.value === "output" ? "outputs" : "inputs"], "", "Choose device"), "");
    }
    rememberExtraAudio();
  });
  list.addEventListener("click", (event) => {
    const button = event.target.closest(".removeAudioDevice");
    if (!button) return;
    button.closest(".extraAudioRow").remove();
    $("#addAudioDevice").disabled = list.children.length >= 6;
    rememberExtraAudio();
  });
  $("#addAudioDevice").addEventListener("click", () => {
    if (list.children.length >= 6) return;
    list.append(extraAudioRow());
    $("#addAudioDevice").disabled = list.children.length >= 6;
    rememberExtraAudio();
    list.lastElementChild.querySelector(".extraAudioKind").focus();
  });
  window.ZipMic.mount();
  $("#micVolume").addEventListener("input", rememberCaptureForm);
  for (const id of ["micDevice", "outputDevice"])
    $("#" + id)?.addEventListener("change", () => {
      rememberCaptureForm();
      updateCaptureAudioWarnings();
    });
  syncExtraAudioWarning();
}
function updateCaptureAudioWarnings() {
  const note = $("#manualAudioNote");
  if (note) note.textContent = manualAudioNote();
  syncExtraAudioWarning();
}
function captureDeviceFields() {
  const c = { ...S.settings.capture, ...lastCapture };
  return `<div class="stack captureDevices"><div class="audioDeviceGroup">
    ${field("Microphone input", select("micDevice", deviceChoices([], c.micDevice || ""), c.micDevice || ""))}
    ${window.ZipMic.markup(c.micVolume)}
    ${field("System audio output", select("outputDevice", deviceChoices([], c.outputDevice || ""), c.outputDevice || ""))}
    </div><div class="audioDeviceGroup"><div class="audioGroupHead"><h3>Additional audio devices</h3>
    <button type="button" class="secondary small" id="addAudioDevice"${extraAudioDraft().length >= 6 ? " disabled" : ""}>${icon("plus", 15)}Add device</button></div>
    <div id="extraAudio"></div><div id="extraAudioWarning" class="help audioWarning" role="status" aria-live="polite"></div>
    <div id="extraAudioDisclosure" class="help">Each device records a separate track in all modes, even with system audio and microphone off. Avoid adding the same mix twice.</div>
    </div></div>
    <small class="help" id="deviceStatus" role="status">Loading audio devices...</small>`;
}
function rememberCaptureForm() {
  const form = $("#source");
  if (!form) return;
  const source = form.value || "";
  lastCapture = { ...lastCapture, ...captureForm(), extraAudio: extraAudioDraft(), source };
}
async function loadCaptureDevices() {
  window.ZipMic.discard();
  const request = ++devicesRequest;
  const status = $("#deviceStatus");
  if (status) status.textContent = "Loading audio devices...";
  try {
    const devices = await call("audioDevices");
    if (request !== devicesRequest || !$("#micDevice")?.isConnected) return;
    captureAudioDevices = {
      inputs: Array.isArray(devices?.inputs) ? devices.inputs : [],
      outputs: Array.isArray(devices?.outputs) ? devices.outputs : [],
    };
    captureAudioDevicesReady = true;
    for (const [id, kind] of [["micDevice", "inputs"], ["outputDevice", "outputs"]]) {
      const input = $("#" + id);
      if (!input) continue;
      const selected = input.value;
      input.innerHTML = options(deviceChoices(captureAudioDevices[kind], selected), selected);
      if (input.value !== selected) input.value = selected;
    }
    for (const row of $$("#extraAudio .extraAudioRow")) {
      const name = row.querySelector(".extraAudioName"), selected = name.value;
      name.innerHTML = options(deviceChoices(captureAudioDevices[row.querySelector(".extraAudioKind").value === "output" ? "outputs" : "inputs"], selected, "Choose device"), selected);
      if (name.value !== selected) name.value = selected;
    }
    syncExtraAudioWarning();
    if (status) status.textContent = "";
  } catch (error) {
    if (request === devicesRequest && status)
      status.textContent = "Couldn’t refresh devices. " + error.message;
  }
}
function manualAudioNote() {
  const source = $("#source")?.value || "";
  if (source.startsWith("hmonitor:"))
    return gameOnlyRequested === true && !gameOnlyDisplayOptIn && !$("#cap_system")?.checked
      ? "This display includes other apps and notifications. System audio is off."
      : "This display includes other apps and notifications.";
  if (source.startsWith("hwnd:") && $("#cap_gameOnly")?.checked)
    return "Only this window and its game audio are captured. Other audio tracks stay separate.";
  if (source) return "Captures only this window. System audio can include other apps.";
  return "Choose a source to record. Until then, replay uses the sound settings under Automatic replay.";
}
function captureForm() {
  const form = $("#source");
  const draft = form ? {} : lastCapture || {};
  const c = { ...S.settings.capture, ...draft };
  const source = form ? form.value || "" : draft.source || "";
  const gameOnly = $("#cap_gameOnly");
  const read = (id, fallback) => (form ? $("#" + id)?.value ?? fallback : fallback);
  const checked = (id, fallback) => (form ? $(id)?.checked ?? fallback : fallback);
  const display = source.startsWith("hmonitor:"),
    requested = form
      ? gameOnlyRequested === undefined
        ? !!gameOnly?.checked
        : gameOnlyRequested === true
      : !!c.gameOnly,
    gameOnlyValue =
      requested &&
      !display &&
      (!form || (!gameOnly?.disabled && !!gameOnly?.checked)),
    clearDisplayAudio = display && requested && (!form || !gameOnlyDisplayOptIn),
    system = checked("#cap_system", !!c.system);
  return {
    source,
    sourceName: form
      ? studio?.sources?.find((v) => v.id === source)?.name || ""
      : draft.sourceName || "",
    game: form
      ? source
        ? lastCapture?.source === source
          ? lastCapture.game ?? ""
          : ""
        : ""
      : draft.source
        ? draft.game ?? ""
        : c.game || "",
    fps: +read("cap_fps", c.fps),
    height: +read("cap_height", c.height),
    seconds: +read("cap_seconds", c.seconds),
    mbps: +read("cap_mbps", c.mbps),
    system: gameOnlyValue ? true : clearDisplayAudio ? false : system,
    gameOnly: gameOnlyValue,
    mic: checked("#cap_mic", c.mic !== false),
    cursor: checked("#cap_cursor", !!c.cursor),
    encoder: read("capEnc", c.encoder || "auto"),
    micDevice: read("micDevice", c.micDevice || ""),
    micVolume: +read("micVolume", c.micVolume ?? 100),
    outputDevice: read("outputDevice", c.outputDevice || ""),
    extraAudio: extraAudioDraft().filter((device) => device.name),
  };
}
function validateExtraAudio(cfg) {
  const devices = cfg.extraAudio || [];
  if (!Array.isArray(devices) || devices.length > 6)
    throw Error("Choose at most 6 additional audio devices.");
  const seen = new Set();
  for (const device of devices) {
    if (!device || !["input", "output"].includes(device.kind) || !device.name)
      throw Error("Choose a device for every additional audio row, or remove the row.");
    const key = device.kind + "\0" + device.name;
    if (seen.has(key)) throw Error("Remove the duplicate additional audio device: " + device.name + ".");
    seen.add(key);
    if (device.kind === "input" && cfg.mic && cfg.micDevice && cfg.micDevice === device.name)
      throw Error("Choose a different additional input from the primary microphone.");
    if (device.kind === "output" && cfg.system && cfg.outputDevice && cfg.outputDevice === device.name)
      throw Error("Choose a different additional output from System audio output.");
  }
}
function automaticReplayPanel(auto) {
  return `<section class="toolsSection autoReplay">
    <h2>${icon("gamepad-2")}Automatic replay</h2>
    ${check("autoReplayEnabled", auto.enabled, "Start replay when a game opens", "Replay stops when the game closes.")}
    <div class="autoTarget">
      ${field("What to capture", select("autoReplayMode", [["game", "Game only"], ["desktop", "Entire desktop"]], auto.mode, 'aria-describedby="autoPrivacy"'))}
      <p class="help" id="autoPrivacy" role="status"></p>
    </div>
    <div class="captureToggles">${check("autoReplaySound", auto.sound, "Include sound")}
      ${check("autoReplayMic", auto.mic, "Microphone")}</div>
    <div class="gameChoices">
      <div class="row between"><div><h3>Extra games</h3><p class="help">Add a game if detection misses it.</p></div>
      <button type="button" class="secondary small" id="addAutoGame">${icon("plus", 15)}Add game</button></div>
      <div class="stack" id="autoGames"></div>
    </div>
  </section>`;
}

function bindAutomaticReplay(auto) {
  const games = [...auto.games];
  const list = $("#autoGames"),
    mode = $("#autoReplayMode"),
    save = $("#saveAutoReplay"),
    addGame = $("#addAutoGame"),
    enabled = $("#autoReplayEnabled"),
    sound = $("#autoReplaySound"),
    mic = $("#autoReplayMic"),
    bitrate = $("#cap_mbps"),
    advanced = $("#captureAdvanced");
  if (!list || !mode || !save || !addGame || !enabled || !sound || !mic || !bitrate) return;
  function privacy() {
    const note = $("#autoPrivacy");
    if (!note) return;
    const disclosure = extraAudioDraft().length
      ? " Additional audio devices also record and may pick up other apps."
      : "";
    note.textContent = (mode.value === "desktop"
      ? "Records the whole display, including other apps and notifications."
      : "Records only the game window. Game audio can include in-game chat.") + disclosure;
  }
  function showGames() {
    list.innerHTML = games.map((path, i) => {
      const name = esc(path.split(/[\\/]/).pop());
      return `<div class="row"><span class="spacer truncate" title="${esc(path)}">${name}</span>
        <button type="button" class="ghost small" data-remove="${i}" aria-label="Remove ${name}">Remove</button></div>`;
    }).join("");
  }
  mode.addEventListener("change", privacy);
  $("#autoPrivacy")?.addEventListener("extraAudioChange", privacy);
  privacy();
  showGames();
  list.addEventListener("click", (e) => {
    const button = e.target.closest("button[data-remove]");
    if (!button) return;
    games.splice(Number(button.dataset.remove), 1);
    showGames();
  });
  addGame.addEventListener("click", () => go(async () => {
    const path = await call("pickGame");
    if (!path || !list.isConnected) return;
    if (games.some((v) => v.toLowerCase() === path.toLowerCase()))
      throw Error("That game is already on the list.");
    games.push(path);
    showGames();
  }));
  save.addEventListener("click", () => go(async () => {
    if (save.disabled || !save.isConnected) return;
    const autoReplay = {
      enabled: enabled.checked,
      mode: mode.value,
      games: [...games],
      sound: sound.checked,
      mic: mic.checked,
    };
    const cfg = captureForm();
    if (!bitrate.checkValidity() || !Number.isInteger(cfg.mbps) || cfg.mbps < 1 || cfg.mbps > 100) {
      if (advanced) advanced.open = true;
      bitrate.focus();
      throw Error("Choose a bitrate from 1 to 100 Mb/s.");
    }
    save.disabled = true;
    try {
      await saveCaptureSettings(autoReplay, cfg);
      toast("Capture settings saved");
    } finally {
      save.disabled = false;
    }
  }));
}

function captureSourceOptions(sources) {
  return [
    ["", "Automatic (replay only)"],
    ...sources.map((v) => [v.id, `${v.name} · ${v.width} × ${v.height}`]),
  ];
}

async function refreshCaptureSources() {
  const request = ++sourcesRequest,
    input = $("#source");
  if (!input) return;
  const selectedId = input.value,
    previous = studio?.sources?.find((v) => v.id === selectedId),
    sources = await call("sources");
  if (request !== sourcesRequest || input !== $("#source") || !input.isConnected || tab !== "capture" || capture) return;
  const source = sources.some((v) => v.id === selectedId && v.name === previous?.name) ? selectedId : "";
  const sourcePairs = captureSourceOptions(sources);
  studio = { ...studio, sources };
  input.innerHTML = options(sourcePairs, source);
  if (source !== selectedId) {
    input.value = "";
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }
}

async function capturePage(preserveDraft = true) {
  window.ZipMic.dispose();
  if (!preserveDraft) lastCapture = null;
  const st = S.settings,
    c = st.capture;
  const auto = { enabled: false, mode: "game", games: [], sound: true, mic: true, ...st.autoReplay };
  if (capture) {
    const cc = capture.config;
    const sourceName = capture.name;
    const audio =
      [
        cc.gameOnly ? "Game audio" : cc.system ? (cc.outputDevice || "System audio") : "",
        cc.mic ? (cc.micDevice || "Microphone") : "",
        ...(cc.extraAudio || []).map((device) => device.name),
      ].filter(Boolean).join(" · ") || "No audio";
    const bookmarks = capture.bookmarks || [];
    const bufferSeconds = capture.bufferSeconds || cc.seconds;
    const replayPresets = capture.replay ? [15, 30, 60].filter(
      (seconds) => st["replay" + seconds + "Key"] && seconds <= bufferSeconds,
    ) : [];
    const actions = capture.replay
      ? btn("replay", "Save replay", "history", "primary") +
        replayPresets.filter((seconds) => seconds !== Number(cc.seconds || 30)).map((seconds) => btn("replay" + seconds, replayLabel(seconds), "history", "secondary small")).join("")
      : btn("bookmark", "Add bookmark" + (bookmarks.length ? " · " + bookmarks.length : ""), "pin", "primary");
    const hotkey = (key, label) => `<span><kbd>${esc(key || "Off")}</kbd> ${esc(label)}</span>`;
    const shortcuts = capture.replay
      ? hotkey(st.replayKey, "Save replay") +
        replayPresets.map((seconds) => hotkey(st["replay" + seconds + "Key"], replayLabel(seconds))).join("")
      : st.bookmarkKey && !S.hotkeyError ? hotkey(st.bookmarkKey, "Add bookmark") : "";
    const hint = capture.replay
      ? clipNotice("Saved replays")
      : "Use bookmarks to find these moments in the editor.";
    $("#page").innerHTML = `<div class="toolsView captureView">${pageTitle("Capture")}
    <div class="captureLive">
      <div class="liveHead"><span class="liveCircle" aria-hidden="true"></span><div class="eyebrow red">${capture.replay ? (capture.automatic ? "Automatic replay is on" : "Replay is on") : "Recording"}</div></div>
      <div class="liveMain"><div class="liveClock"><span class="liveLabel">Elapsed</span><h1 class="liveTimer">${fmt((Date.now() - capture.started) / 1000)}</h1></div>
        <div class="liveSummary">
          <div class="liveSummaryRow"><span>Source</span><strong class="truncate" title="${esc(sourceName)}">${esc(sourceName)}</strong></div>
          <div class="liveSummaryRow"><span>Quality</span><strong>${esc(cc.height)}p · ${esc(cc.fps)} fps</strong></div>
          <details id="liveAdvanced" class="advanced"><summary>Advanced settings</summary>
          <div class="liveSummaryRow"><span>Bitrate</span><strong>${esc(cc.mbps)} Mb/s</strong></div>
          <div class="liveSummaryRow"><span>Encoder</span><strong>${esc(encoderName[capture.encoder] || capture.encoder)}</strong></div>
          ${capture.pipeline ? `<div class="liveSummaryRow"><span>Frame conversion</span><strong>${capture.pipeline === "yuv420p" ? "CPU" : "GPU"}</strong></div>` : ""}
          ${capture.replay && capture.buffer ? `<div class="liveSummaryRow"><span>Replay buffer</span><strong>${capture.buffer === "memory" ? "RAM" : "Disk"} · ${esc(bufferSeconds)}s</strong></div>` : ""}
          </details>
          <div class="liveSummaryRow"><span>Audio</span><strong>${esc(audio)}</strong></div>
          <div class="liveSummaryRow"><span>Cursor</span><strong>${cc.cursor ? "Included" : "Hidden"}</strong></div>
        </div></div>
      <div class="liveActions"><div class="row wrap livePrimary">${actions}${btn("stopCapture", capture.replay ? "Stop replay" : "Stop & save", "square", "live", "", capture.replay ? "Stop replay" : "Stop and save recording")}</div>
        <small>${capture.replay ? "Stopping discards unsaved footage." + (capture.automatic ? " Replay stays off until this game closes." : "") : "Stopping saves the full recording on this PC."}</small>
        <small>${cc.source?.startsWith("hmonitor:") ? "Other apps and notifications may be visible. " : ""}${hint}</small></div>
      <div class="liveHotkeys">${shortcuts}${hotkey(capture.replay ? st.startReplayKey || st.recordKey : st.recordKey, capture.replay ? "Stop replay" : "Stop & save")}</div>
    </div></div>`;
    return;
  }
  if (preserveDraft && $("#source")?.isConnected) rememberCaptureForm();
  $("#page").innerHTML = `<div class="toolsView captureView">${pageTitle("Capture", btn("folder", "Recordings", "folder-open", "secondary", "record"))}${spinner()}</div>`;
  const sources = await call("sources");
  if (tab !== "capture" || capture) return;
  studio = { sources };
  const remembered = lastCapture?.source || "";
  const source = sources.some(
    (v) => v.id === remembered && (!lastCapture || v.name === lastCapture.sourceName),
  )
    ? remembered
    : "";
  if (!source && remembered)
    lastCapture = { ...lastCapture, source: "", sourceName: "", game: "" };
  const value = (key) => lastCapture?.[key] ?? c[key];
  const sourcePairs = captureSourceOptions(sources);
  const shortcut = (label, key) =>
    `<span>${label} <kbd>${esc(key || "Off")}</kbd></span>`;
  $("#page").innerHTML = `<div class="toolsView captureView captureSetup">${pageTitle("Capture", btn("folder", "Recordings", "folder-open", "secondary", "record") + '<button type="button" class="primary" id="saveAutoReplay">Save changes</button>')}
    <div class="captureCommands">
      <section class="captureAction">
        <div class="row between"><h2>Instant replay</h2>
          ${btn("startReplay", "Start replay", "history", "primary")}</div>
        <p id="replaySourceHint">Uses your game or the active display, including other apps and notifications.</p>
        <div class="captureKeys">${shortcut("Start / stop", st.startReplayKey || st.recordKey)}${shortcut("Save replay", st.replayKey)}</div>
      </section>
      <section class="captureAction">
        <div class="row between"><h2>Full recording</h2>
          ${btn("startRec", '<span class="recDot"></span>Start recording', "", "secondary")}</div>
        <p>Records a window or display to an MP4 on this PC until you stop.</p>
        <div class="captureKeys">${shortcut("Start / stop", st.recordKey)}</div>
      </section>
    </div>
    <div class="studioGrid">
      <div class="studioColumn">
        <section id="manualCapture" class="toolsSection">
          <h2>${icon("monitor")}Manual capture</h2>
          <div class="sourceGroup">
            <label for="source">Window or display</label>
            <div class="row sourceField">${select("source", sourcePairs, source, 'aria-describedby="manualAudioNote"')}${tiny("refreshSources", "refresh-cw", "Refresh windows")}</div>
            <p class="help" id="manualAudioNote"></p>
          </div>
          <div class="captureToggles">
            ${check("cap_system", value("system"), "System audio", "Includes other apps on this output.")}
            ${check("cap_gameOnly", value("gameOnly"), "Game audio only", gameOnlyHelp)}
            ${check("cap_mic", value("mic") !== false, "Microphone", "Recorded on a separate track.")}
            ${check("cap_cursor", value("cursor"), "Include mouse cursor")}
          </div>
        </section>
        ${automaticReplayPanel(auto)}
        ${message(clipNotice("Replays and recordings"))}
      </div>
      <div class="studioColumn">
        <section class="toolsSection qualityPanel">
          <h2>${icon("sliders-horizontal")}Recording quality</h2>
          <div class="captureQuality">
            ${field("Replay length", select("cap_seconds", [15, 30, 60, 90, 120, 180, 300].map((x) => [x, x + " seconds"]), value("seconds")))}
            ${field("Resolution", select("cap_height", [480, 720, 1080, 1440, 2160].map((x) => [x, x + "p"]), value("height")))}
            ${field("Frame rate", select("cap_fps", [24, 30, 60, 90, 120].map((x) => [x, x + " fps"]), value("fps")))}
          </div>
          <details id="captureAdvanced" class="advanced"><summary>Advanced settings</summary><div class="fields">
            ${field("Video bitrate (Mb/s)", `<input type="number" min="1" max="100" step="1" id="cap_mbps" value="${esc(value("mbps"))}">`)}
            ${field("Encoder", select("capEnc", encoderChoices(value("encoder")), value("encoder")))}
          </div></details>
        </section>
        <section class="toolsSection audioDevices">
          <div class="row between"><h2>${icon("audio-lines")}Audio devices</h2>
            ${btn("refreshDevices", "Refresh devices", "refresh-cw", "ghost small")}</div>
          ${captureDeviceFields()}
        </section>
      </div>
    </div>
  </div>`;
  bindAutomaticReplay(auto);
  bindExtraAudioDevices();
  go(getEncoders);
  go(loadCaptureDevices);
  const updateManual = () => {
    syncGameOnly();
    const note = $("#manualAudioNote");
    if (note) note.textContent = manualAudioNote();
    const source = $("#source");
    source.title = source.selectedOptions[0]?.textContent || "";
    $("#replaySourceHint").textContent = source.value
      ? "Uses the window or display selected below instead of game detection."
      : "Uses your game or the active display, including other apps and notifications.";
    rememberCaptureForm();
    syncExtraAudioWarning();
  };
  const sourceSelect = $("#source");
  if (gameOnlyRequested === undefined || !preserveDraft)
    gameOnlyRequested = !!$("#cap_gameOnly")?.checked;
  if (!preserveDraft) gameOnlyDisplayOptIn = false;
  updateManual();
  sourceSelect?.addEventListener("change", () => {
    gameOnlyDisplayOptIn = false;
    updateManual();
  });
  $("#cap_gameOnly")?.addEventListener("change", (e) => {
    gameOnlyRequested = e.target.checked;
    gameOnlyDisplayOptIn = false;
    const system = $("#cap_system");
    if (gameOnlyRequested && system) system.checked = true;
    updateManual();
  });
  for (const id of ["cap_mic", "cap_cursor"])
    $("#" + id)?.addEventListener("change", () => {
      rememberCaptureForm();
      updateCaptureAudioWarnings();
    });
  $("#cap_system")?.addEventListener("change", (e) => {
    if (gameOnlyRequested === undefined)
      gameOnlyRequested = !!$("#cap_gameOnly")?.checked;
    const display = (sourceSelect?.value || "").startsWith("hmonitor:");
    if (display && e.target.checked && gameOnlyRequested === true) {
      gameOnlyDisplayOptIn = true;
    } else {
      gameOnlyDisplayOptIn = false;
      if (!e.target.checked) gameOnlyRequested = false;
    }
    updateManual();
  });
}
async function startCapture(replay, shortcut = false) {
  if (capBusy) return;
  if (capture) return replay ? toggleReplayAction() : undefined;
  const inStudio = tab === "capture" && $("#source");
  if (!inStudio && (!shortcut || !lastCapture?.source)) {
    navigate("capture");
    return;
  }
  const draft = inStudio ? captureForm() : lastCapture,
    extraAudio = inStudio ? extraAudioDraft() : (draft?.extraAudio || []);
  validateExtraAudio({ ...draft, extraAudio });
  const cfg = captureConfig({ ...draft, extraAudio: extraAudio.filter((device) => device.name) }, replay);
  if (!cfg.source) {
    const source = $("#source");
    source?.focus();
    if (source?.showPicker && navigator.userActivation?.isActive) {
      try { source.showPicker(); return; } catch {}
    }
    throw Error("Select a window or display first.");
  }
  if (cfg.gameOnly && !cfg.system)
    throw Error("Turn on System audio to capture game sound.");
  if (cfg.gameOnly && !String(cfg.source).startsWith("hwnd:"))
    throw Error("Select a game window to capture game audio only.");
  if (!Number.isInteger(cfg.mbps) || cfg.mbps < 1 || cfg.mbps > 100)
    throw Error("Choose a bitrate from 1 to 100 Mb/s.");
  window.ZipMic.discard();
  capBusy = true;
  const buttons = $$('[data-act="startRec"],[data-act="startReplay"]');
  buttons.forEach((b) => (b.disabled = true));
  try {
    lastCapture = cfg;
    S = await call("settings", { capture: captureSettings(cfg) });
    capture = await call("record", captureConfig(cfg, replay));
    renderShell();
    if (tab === "capture") await capturePage();
  } finally {
    capBusy = false;
    buttons.forEach((b) => (b.disabled = false));
  }
}

async function toggleReplayAction(target) {
  if (target) return;
  if (!capture) return startReplayShortcut();
  if (!capture.replay || listening || capBusy || replayBusy) return;
  return stopCapture({ replayOnly: true, started: capture.started });
}
async function startReplayShortcut() {
  if (listening || capture || capBusy || replayBusy) return;
  const inStudio = tab === "capture" && $("#source"),
    form = inStudio ? { ...captureForm(), extraAudio: extraAudioDraft() } : null,
    cfg = form?.source
      ? form
      : !inStudio && lastCapture?.source
        ? { ...lastCapture }
        : null;
  if (inStudio && !cfg) {
    const micDevice = form?.micDevice || "",
      outputDevice = form?.outputDevice || "",
      autoMic = $("#autoReplayMic")?.checked ?? true,
      autoSound = $("#autoReplaySound")?.checked ?? true;
    if (
      micDevice !== (S.settings.capture?.micDevice || "") ||
      (form?.micVolume ?? 100) !== (S.settings.capture?.micVolume ?? 100) ||
      outputDevice !== (S.settings.capture?.outputDevice || "") ||
      JSON.stringify(form?.extraAudio.filter((device) => device.name)) !== JSON.stringify(S.settings.capture?.extraAudio || []) ||
      form?.extraAudio.some((device) => !device.name) ||
      autoMic !== (S.settings.autoReplay?.mic !== false) ||
      autoSound !== (S.settings.autoReplay?.sound !== false)
    )
      throw Error("Save audio changes before replay.");
  }
  if (cfg) {
    const extraAudio = cfg.extraAudio || [];
    validateExtraAudio({ ...cfg, extraAudio });
    cfg.extraAudio = extraAudio.filter((device) => device.name);
  }
  const cfgOrNull = cfg ? captureConfig(cfg, true) : null;
  window.ZipMic.discard();
  capBusy = true;
  try {
    if (cfg) {
      lastCapture = cfg;
      S = await call("settings", { capture: captureSettings(cfg) });
    }
    const started = await call("startReplayShortcut", cfgOrNull);
    if (started?.config) capture = started;
    else if (!capture) capture = await call("captureState");
    renderShell();
    if (tab === "capture" && capture) await capturePage();
  } finally {
    capBusy = false;
  }
}

let replayOffer = null,
  dismissedOfferKey = "",
  bookmarkBusy = false;
async function saveReplay(seconds = null, target) {
  if (!(seconds === null || [15, 30, 60].includes(seconds)))
    throw Error("Choose a replay length of 15, 30, or 60 seconds.");
  if (capBusy || replayBusy) return;
  if (!capture) {
    if (target && seconds === null) navigate("capture");
    toast("Start instant replay first.", "info");
    return;
  }
  if (!capture.replay) return;
  replayBusy = true;
  capBusy = true;
  const buttons = $$('[data-act="replay"],[data-act="replay15"],[data-act="replay30"],[data-act="replay60"]');
  let progress;
  const timer = setTimeout(() => {
    if (!inTray && !document.hidden) progress = toast("Saving replay…", "pending");
  }, 450);
  try {
    buttons.forEach((b) => (b.disabled = true));
    await call("replay", seconds ? { seconds } : null);
  } finally {
    clearTimeout(timer);
    progress?.remove();
    replayBusy = false;
    capBusy = false;
    buttons.forEach((b) => (b.disabled = false));
  }
}
async function addBookmark() {
  if (!capture || capture.replay || capBusy || bookmarkBusy) return;
  bookmarkBusy = true;
  try {
    const result = await call("bookmark");
    toast(
      result?.added === false
        ? "Bookmark skipped (duplicate or limit reached)."
        : result?.bookmarks && Number.isFinite(result.at)
          ? `Bookmark ${result.bookmarks.length} saved at ${fmt(result.at)}`
          : "Bookmark saved",
      result?.added === false ? "info" : "",
    );
  } finally {
    bookmarkBusy = false;
  }
}
async function reviewReplayOffer() {
  if (!replayOffer || capture || capBusy) return;
  const offer = replayOffer;
  const live = await call("sources");
  if (replayOffer !== offer || capture || capBusy) return;
  const profileIndex = S.settings.profiles.findIndex(
    (p) => p.name === offer.profile && p.enabled !== false && p.offerReplay === true,
  );
  const profile = S.settings.profiles[profileIndex];
  const match = String(profile?.match || "").trim().toLowerCase();
  const source = live.find((s) => s.id === offer.source);
  if (
    !match ||
    !String(source?.id || "").startsWith("hwnd:") ||
    !String(source.name || "").toLowerCase().includes(match)
  ) {
    replayOffer = null;
    renderReplayOffer();
    toast("That game window or profile is no longer available.", "bad");
    return;
  }
  lastCapture = {
    ...captureFields(S.settings.capture),
    ...captureFields(profile),
    source: source.id,
    sourceName: source.name,
    game: profile.name,
  };
  replayOffer = null;
  renderReplayOffer();
  if (tab === "capture") return capturePage(false);
  navigate("capture", false);
}
function dismissReplayOffer() {
  if (replayOffer) dismissedOfferKey = replayOffer.source + "\0" + replayOffer.profile;
  replayOffer = null;
  renderReplayOffer();
}
async function stopCapture(payload = null) {
  if (!capture || capBusy || replayBusy) return;
  if (payload && (payload.replayOnly !== true || !capture.replay || payload.started !== capture.started)) return;
  const rec = capture;
  capBusy = true;
  try {
    if (payload) await call("stopCapture", payload);
    else await call("stopCapture");
    toast(rec.replay ? "Replay stopped" : "Recording saved on this PC");
  } finally {
    capBusy = false;
    capture = await call("captureState");
    renderShell();
    if (tab === "capture") await capturePage();
  }
}
function rename(f) {
  modal(
    "rename",
    titlebar("Rename title", "The file path and share link stay the same.", "pencil") +
      `<div class="modalBody">${field("Display name", textInput("title", f.name))}</div><div class="modalFoot">${btn("close", "Cancel", "", "ghost")}${btn("saveName", "Save title", "check", "primary", f.id)}</div>`,
  );
  $("#title").select();
}
function deleteSelection(f) {
  return JSON.stringify([tab, cloudAccount(), f.id, !!f.cloud, f.type, f.name, f.location,
    f.size, f.created, f.remoteId, f.stored, f.share?.id]);
}
function cancelDelete(token, review = deleteReview, invalidate = true) {
  if (invalidate && review) {
    review.closed = true;
    review.generation = (review.generation || 0) + 1;
    review.ready = false;
    review.token = null;
    review.cleanup?.();
    review.cleanup = null;
  }
  if (token) call("cancelDelete", { token }).catch(() => {});
}
function checkDeleteSelection(review) {
  const f = (review.cloud ? cloud.items : S.library).find((file) => file.id === review.id);
  if (!f || deleteSelection(f) !== review.selection || !records.some((file) => file.id === review.id))
    throw Error("The file or account changed. Select the file again.");
}
function selectedDeleteCopies() {
  const local = $('#deleteLocations input[name="copies"][value="local"]');
  const remote = $('#deleteLocations input[name="copies"][value="remote"]');
  if (!local || !remote) return null;
  if (local.checked) return remote.checked ? "both" : "local";
  return remote.checked ? "remote" : null;
}
async function reviewDelete(f, selection) {
  if (deleteReview || deleteBusy || $("#modal").open) return;
  const request = { id: f.id, cloud: !!f.cloud, video: kind(f) === "video" };
  const review = {
    ...request, selection, account: cloudAccount(), generation: 0, closed: false,
    ready: false, token: null, copies: null, linked: false, discovery: null,
    plan: null, discoveryKey: "", planKey: "", cleanup: null,
  };
  const dialog = $("#modal");
  const targetKey = (plan) => JSON.stringify({
    name: plan?.name,
    local: plan?.local ? { path: plan.local.path, size: plan.local.size } : null,
    remote: plan?.remote ? {
      server: plan.remote.server, name: plan.remote.name,
      stored: plan.remote.stored, id: plan.remote.id,
    } : null,
  });
  const validate = (plan, linked, scoped = false) => {
    const { local, remote, name } = plan || {};
    if (!plan || typeof name !== "string" || !name ||
        (review.cloud ? !remote : !local) || (!review.video && local) ||
        (linked && (!local || !remote)) ||
        (local && (typeof local.path !== "string" || !local.path || !Number.isFinite(local.size))) ||
        (remote && (typeof remote.name !== "string" || !remote.name ||
          typeof remote.id !== "string" || !remote.id ||
          typeof remote.stored !== "string" || !remote.stored ||
          typeof remote.server !== "string" || !remote.server)) ||
        (linked && !scoped ? plan.token != null : typeof plan.token !== "string" || !plan.token))
      throw Error("Couldn’t verify the file. Refresh your library and try again.");
  };
  const location = (key, glyph, title) => {
    const tag = review.linked ? "label" : "div";
    const checkbox = review.linked
      ? `<input type="checkbox" name="copies" value="${key}" aria-label="Delete from ${key === "local" ? "this PC" : "Zipline"}" aria-describedby="deleteNote-${key}" ${review.copies === key ? "checked" : ""}>`
      : "";
    return `<${tag} class="deleteLocation">${icon(glyph)}<span class="deleteLocationText"><strong>${esc(title)}</strong><span id="deleteNote-${key}"></span></span>${checkbox}</${tag}>`;
  };
  const detail = (label, value) => `<dt>${esc(label)}</dt><dd>${esc(value)}</dd>`;
  function bindCopies(box) {
    if (review.cleanup) return;
    const change = (e) => {
      const input = e.target;
      if (input?.name !== "copies" || !box.contains(input) || deleteReview !== review || review.closed) return;
      const copies = selectedDeleteCopies();
      if (copies === review.copies) return;
      review.copies = copies;
      loadPlan(copies).catch((error) => {
        if (deleteReview === review) closeModal();
        report(error);
      });
    };
    const keydown = (e) => {
      if (e.key !== "Tab" || deleteReview !== review || review.closed) return;
      const controls = [...dialog.querySelectorAll('button:enabled, summary, input[name="copies"]:enabled')];
      const index = controls.indexOf(document.activeElement);
      e.preventDefault();
      e.stopPropagation();
      const next = index < 0 ? dialog.querySelector("#cancelDelete") :
        controls[(index + (e.shiftKey ? -1 : 1) + controls.length) % controls.length];
      next?.focus();
    };
    box.addEventListener("change", change);
    dialog.addEventListener("keydown", keydown);
    review.cleanup = () => {
      box.removeEventListener("change", change);
      dialog.removeEventListener("keydown", keydown);
    };
  }
  function render() {
    const plan = review.discovery;
    if (!plan) return;
    const { local, remote, name } = plan, linked = review.linked, copies = review.copies;
    const localSelected = !linked || copies === "local" || copies === "both";
    const remoteSelected = !linked || copies === "remote" || copies === "both";
    // Keep both checkboxes mounted while a new selection is verified.
    const box = dialog.querySelector("#deleteLocations");
    if (!box.childElementCount) {
      dialog.querySelector("#deleteName").textContent = displayTitle(name);
      box.innerHTML =
        (local ? location("local", "hard-drive", "This PC · " + size(local.size)) : "") +
        (remote ? location("remote", "cloud", "Zipline") : "");
      if (linked) {
        box.setAttribute("role", "group");
        box.setAttribute("aria-label", "Copies to delete");
        bindCopies(box);
      }
      const details =
        (local ? detail("Local path", local.path) + detail("Size", local.size.toLocaleString() + " bytes") : "") +
        (remote ? detail("Server", remote.server) + detail("Zipline name", remote.name) +
          detail("File on Zipline", remote.stored) + detail("File ID", remote.id) : "");
      box.insertAdjacentHTML("afterend",
        `<details class="deleteDetails"><summary>Details</summary><dl>${details}</dl></details>`);
    }
    const summary = dialog.querySelector("#deleteSummary");
    const prompt = linked
      ? copies ? "Checked copies will be permanently deleted." : "Select a copy to delete."
      : `This permanently deletes the file from ${local ? "this PC" : "Zipline"} only.`;
    if (summary.textContent !== prompt) summary.textContent = prompt;
    if (local) dialog.querySelector("#deleteNote-local").textContent = localSelected
      ? "The file bypasses the Recycle Bin." : "The file stays on this PC.";
    if (remote) dialog.querySelector("#deleteNote-remote").textContent = remoteSelected
      ? "The shared link will stop working." : "The shared link will keep working.";
    const confirm = dialog.querySelector("#confirmDelete");
    const scope = linked ? copies : local ? "local" : "remote";
    confirm.textContent = scope === "both" ? "Delete both copies"
      : scope === "local" ? "Delete from PC" : scope === "remote" ? "Delete from Zipline" : "Delete";
    confirm.disabled = !scope || !review.ready || deleteBusy;
  }
  async function loadPlan(copies) {
    if (deleteReview !== review || review.closed || review.copies !== copies) return;
    const generation = ++review.generation, previousToken = review.token;
    review.ready = false;
    review.token = null;
    review.plan = null;
    review.planKey = "";
    if (previousToken) cancelDelete(previousToken, review, false);
    try {
      checkDeleteSelection(review);
      if (review.account !== cloudAccount()) throw Error("The file or account changed. Select the file again.");
      render();
      if (!copies) return;
      const plan = await call("prepareDelete", { ...request, copies });
      if (deleteReview !== review || review.closed || generation !== review.generation || review.copies !== copies) {
        cancelDelete(plan?.token, review, false);
        return;
      }
      review.token = plan?.token || null;
      checkDeleteSelection(review);
      const selected = selectedDeleteCopies();
      if (selected !== copies || review.copies !== copies)
        throw Error("The file or account changed. Select the file again.");
      const linked = !!(plan?.local && plan?.remote), key = targetKey(plan);
      validate(plan, linked, true);
      if (!linked || plan.copies !== copies || key !== review.discoveryKey)
        throw Error("Couldn’t verify the file. Refresh your library and try again.");
      review.plan = plan;
      review.planKey = key;
      review.ready = true;
      render();
    } catch (error) {
      if (deleteReview !== review || review.closed || generation !== review.generation || review.copies !== copies) return;
      throw error;
    }
  }
  checkDeleteSelection(review);
  deleteReview = review;
  try {
    modal("delete", `<div class="deletePanel">
      <div class="deleteHead"><span class="deleteIcon">${icon("trash-2", 21)}</span>
        <div><h2 id="deleteTitle">Delete this ${review.video ? "video" : "file"}?</h2>
        <p id="deleteSummary" role="status">Checking file locations…</p></div>
        ${tiny("close", "x", "Cancel deletion")}</div>
      <div id="deleteName" class="deleteName">${esc(displayTitle(f.name))}</div>
      <div id="deleteLocations" class="deleteLocations"></div>
      <div class="deleteFoot">
        <button type="button" class="secondary" id="cancelDelete" data-act="close" autofocus>Cancel</button>
        <button type="button" class="danger" id="confirmDelete" data-act="confirmDelete" disabled>Delete</button>
      </div>
    </div>`);
    $("#cancelDelete").focus();
    const generation = ++review.generation;
    const plan = await call("prepareDelete", request);
    if (deleteReview !== review || review.closed || generation !== review.generation)
      return cancelDelete(plan?.token, review, false);
    if (!request.cloud && plan?.missing) return dismissMissingFile();
    review.token = plan?.token || null;
    checkDeleteSelection(review);
    const linked = !!(plan?.local && plan?.remote);
    validate(plan, linked);
    review.discovery = plan;
    review.discoveryKey = targetKey(plan);
    review.linked = linked;
    if (linked) {
      review.copies = f.cloud ? "remote" : "local";
      await loadPlan(review.copies);
    } else {
      review.plan = plan;
      review.planKey = review.discoveryKey;
      review.ready = true;
      render();
    }
  } catch (error) {
    if (deleteReview !== review) return;
    closeModal();
    throw error;
  }
}
async function confirmDelete(target) {
  const review = deleteReview;
  if (!review?.ready || !review.token || deleteBusy || deletionScroll || !target ||
      target !== $("#confirmDelete") || target.disabled || modalName !== "delete" || !$("#modal").open) return;
  const { id, cloud, token, account, video, copies, linked } = review;
  const origin = tab, index = records.findIndex((f) => f.id === id);
  const removeLocal = video && (linked ? copies === "local" || copies === "both" : !!review.discovery?.local);
  const removeRemote = !video || (video && (linked ? copies === "remote" || copies === "both" : !!review.discovery?.remote));
  try {
    checkDeleteSelection(review);
    const selected = linked ? selectedDeleteCopies() : copies;
    if (review.account !== cloudAccount() || review.plan?.token !== token ||
        review.planKey !== review.discoveryKey ||
        (linked && (!["local", "remote", "both"].includes(copies) || review.plan?.copies !== copies || selected !== copies)))
      throw Error("The file or account changed. Select the file again.");
  } catch (error) {
    closeModal();
    throw error;
  }
  const scrollState = rememberDeletionScroll(id);
  if (!scrollState) {
    closeModal();
    return;
  }
  deleteBusy = true;
  target.disabled = true;
  let deleted = false;
  try {
    review.ready = false;
    review.token = null;
    closeModal();
    let result, failure;
    try {
      const confirmation = { id, cloud, confirmed: true, token };
      if (linked) confirmation.copies = copies;
      result = video
        ? await call("deleteVideo", confirmation)
        : await call("change", { id, op: "delete", value: null, confirmed: true, token });
      if (account !== cloudAccount() || !(video ? result.removed : result)) return;
      deleted = true;
      if (video) S = result.model;
    } catch (error) {
      failure = error;
      // A linked deletion may already have changed one location.
      const model = await call("model").catch(() => null);
      if (account !== cloudAccount()) return;
      if (model) S = model;
    }
    if (removeRemote) {
      clearPageCache();
      const remoteId = review.discovery?.remote?.id;
      if (remoteId) forgetPoster("/media/cover/" + encodeURIComponent("r-" + remoteId));
    }
    renderShell();
    if (tab === "cloud") {
      if (removeRemote) {
        if (deleted && cloudPage > 1 && cloud.items.length === 1 && cloud.items[0].id === id)
          scrollState.automaticPage = true;
        const loaded = await loadCloud(scrollState, true);
        if (loaded) deleted = !loaded.items.some((file) => file.id === id);
      } else if (deletionScroll === scrollState) {
        renderDeletion(scrollState, library);
        deleted = video && removeLocal ? !S.library.some((file) => file.id === id) : deleted;
      }
    } else if (browsing()) {
      if (deletionScroll === scrollState) renderDeletion(scrollState, library);
      deleted = video && removeLocal ? !S.library.some((file) => file.id === id) : deleted;
    } else if (tab === "transfers") transfers();
    go(refreshStats);
    if (account !== cloudAccount()) return;
    restoreDeletionFocus(origin, index, id);
    finishDeletionScroll(scrollState, deleted);
    if (failure) throw failure;
    toast(video ? result.message || (removeLocal && removeRemote
      ? "Video deleted from Zipline and this PC." : removeLocal ? "Video deleted from this PC." : "Video deleted from Zipline.")
      : "File deleted from Library");
  } finally {
    finishDeletionScroll(scrollState, deleted);
    deleteBusy = false;
  }
}
async function change(f, op, value) {
  if (f.cloud) {
    const account = cloudAccount();
    const updated = await call("change", { id: f.id, op, value });
    if (!S.user || account !== cloudAccount()) return;
    clearPageCache();
    if (tab !== "cloud") return;
    if (op === "favorite") go(refreshStats);
    if (selectedGame || gameIndex || cloudFav || $("#query").value.trim() || $(".gameStatus")) {
      if (op === "rename") closeModal();
      return loadCloud();
    }
    // A background response started before this edit must not undo it.
    if ($("#page .loading")) return loadCloud();
    ++cloudReq;
    cloud.items = cloud.items.map((item) => (item.id === updated.id ? updated : item));
  } else S = await call(op, op === "rename" ? { id: f.id, name: value } : f.id);
  if (op === "rename") closeModal();
  renderShell();
  library();
}
async function copyLink(link) {
  await call("copy", link);
  toast("Link copied");
}
function onPick(f) {
  if ($("#modal").open) closeModal();
  go(() => picked(f));
}
function preserveActionFocus(target) {
  if (!target || document.activeElement !== target) return null;
  const region = target.closest("#nav, #page");
  if (!region && target.dataset.act !== "rail") return null;
  const act = target.dataset.act,
    id = target.dataset.id || "";
  return () => {
    const rebuilt = target.isConnected
      ? target
      : $$(`[data-act="${act}"]`).find(
          (el) =>
            (el.dataset.id || "") === id &&
            (!region || el.closest("#nav, #page") === region),
        );
    rebuilt?.focus();
  };
}
function resetCloudAccount() {
  mediaSelection.reset();
  abandonDeletionScroll();
  pendingJobs = pendingLibrary = null;
  pendingUpload = false;
  if (deleteReview) closeModal();
  clearCloudEdits();
  clearPreviewCache();
  ++cloudReq;
  ++statsReq;
  gameIndex = null;
  cloud = { items: [], pages: 1, total: 0 };
  stats = null;
  if (tab === "cloud") {
    selectedGame = "";
    cloudPage = 1;
    go(loadCloud);
  }
}
async function action(key, id, target) {
  if (recordingConfirm) {
    if (key === "cancelRecordingShare") {
      if (target === $("#cancelRecordingShare")) closeRecordingConfirm(true);
      return;
    }
    if (key === "confirmRecordingShare") {
      const request = recordingConfirm,
        cancel = $("#cancelRecordingShare");
      if (target !== $("#confirmRecordingShare") || target.disabled ||
          request.busy || request.ctx.queueBusy || request.ctx.busy) return;
      request.busy = true;
      target.disabled = true;
      cancel.disabled = true;
      try {
        return await queueFile(request.file, JSON.parse(request.optionsKey), {
          confirmDiscardOriginal: true,
        });
      } finally {
        if (recordingConfirm === request) {
          request.busy = false;
          target.disabled = false;
          cancel.disabled = false;
        }
      }
    }
    return;
  }
  if (edit?.batch && ["export", "upload", "shareEdit", "sendAll", "account"].includes(key)) return;
  const job = () => S.jobs.find((j) => j.id === id);
  switch (key) {
    case "nav":
      return navigate(id);
    case "capture":
      return navigate("capture");
    case "account":
      return account(edit?.f?.temporary ? "" : edit?.f?.id || id);
    case "connect":
      return connect();
    case "disconnect":
      S = await call("disconnect");
      resetCloudAccount();
      renderShell();
      settings();
      return;
    case "watch":
      sectionTab = "library";
      navigate("settings");
      return;
    case "browseWatch": {
      const d = await call("chooseWatch");
      if (d && $("#watch")) $("#watch").value = d;
      return;
    }
    case "removeWatch":
      $("#watch").value = "";
      return;
    case "section":
      sectionTab = id;
      settings();
      return;
    case "saveSettings":
      return saveSettings();
    case "folder":
      return call("folder", id);
    case "import":
    case "compressPick": {
      const files = await call("import");
      return picked(files, key === "compressPick");
    }
    case "paste":
      return picked(await call("paste"));
    case "scope": {
      if (!["all", "local", "shared", "favorites"].includes(id)) return;
      if (tab !== "library") return;
      abandonDeletionScroll();
      const restoreFocus = preserveActionFocus(target);
      scopeView = id;
      renderShell();
      library();
      restoreFocus?.();
      return;
    }
    case "games":
      return toggleGames(target);
    case "gameFilter":
      abandonDeletionScroll();
      selectedGame = id;
      cloudPage = 1;
      ++cloudReq;
      if (tab === "cloud" && (!selectedGame || !gameIndex)) await loadCloud();
      else library();
      $(".gameTrigger")?.focus();
      return;
    case "filter": {
      abandonDeletionScroll();
      const restoreFocus = preserveActionFocus(target);
      filter = id;
      if (selectedGame) cloudPage = 1;
      renderShell();
      library();
      restoreFocus?.();
      return;
    }
    case "transferFilter":
      transferFilter = id;
      transfers();
      return;
    case "layout":
      abandonDeletionScroll();
      layout = id;
      localStorage.setItem("view", id);
      library();
      return;
    case "reset":
      abandonDeletionScroll();
      selectedGame = "";
      $("#query").value = "";
      filter = "all";
      scopeView = "all";
      cloudFav = false;
      cloudPage = 1;
      renderShell();
      render();
      return;
    case "rail": {
      const restoreFocus = preserveActionFocus(target);
      const collapsed = document.body.classList.toggle("railSmall");
      localStorage.setItem("railSmall", collapsed ? "1" : "0");
      renderShell();
      restoreFocus?.();
      return;
    }
    case "prev":
    case "next":
      abandonDeletionScroll();
      cloudPage += key === "prev" ? -1 : 1;
      if (selectedGame) return library();
      return loadCloud();
    case "cloudFav":
      abandonDeletionScroll();
      cloudFav = !cloudFav;
      cloudPage = 1;
      renderShell();
      return loadCloud();
    case "refresh":
      abandonDeletionScroll();
      go(refreshStats);
      return loadCloud();
    case "viewer-prev":
    case "viewer-next":
      if (target?.isConnected) return moveViewer(key === "viewer-prev" ? -1 : 1);
      return;
    case "open":
      return openFile(item(id));
    case "edit": {
      const f = item(id);
      if (f.cloud && kind(f) === "video") return openCloudEdit(f);
      return openFile(f);
    }
    case "cancelCloudEdit":
      return closeModal();
    case "fav": {
      const f = item(id);
      return change(f, "favorite", !f.favorite);
    }
    case "more":
      return more(id, target);
    case "copy":
    case "raw": {
      const f = item(id);
      return copyLink((f.cloud ? f : f.share)[key === "copy" ? "url" : "raw"]);
    }
    case "download":
      return call("download", id);
    case "selectMedia":
      return mediaSelection.start();
    case "selectAll":
      return mediaSelection.toggleAll();
    case "exitSelection":
      return mediaSelection.exit(true);
    case "deleteSelected":
      return mediaSelection.review();
    case "stopDeletion":
      return mediaSelection.stop(target);
    case "confirmDelete":
      return deleteReview?.batch ? mediaSelection.confirm(target) : confirmDelete(target);
    case "delete":
    case "remove": {
      if (!target?.isConnected || !target.deleteSelection || deleteReview || deleteBusy || $("#modal").open) return;
      const f = item(id);
      if (deleteSelection(f) !== target.deleteSelection || !!f.cloud !== (key === "delete"))
        throw Error("The file or account changed. Select the file again.");
      if (kind(f) === "video" || f.cloud) return reviewDelete(f, target.deleteSelection);
      deleteBusy = true;
      const scrollState = rememberDeletionScroll(id);
      if (!scrollState) {
        deleteBusy = false;
        return;
      }
      const index = records.findIndex((file) => file.id === id);
      const origin = tab;
      let removed = false;
      try {
        S = await call("remove", id);
        removed = !S.library.some((file) => file.id === id);
        renderShell();
        if (browsing() && deletionScroll === scrollState) renderDeletion(scrollState, library);
        if (removed) restoreDeletionFocus(origin, index, id);
        finishDeletionScroll(scrollState, removed);
        toast("Removed from library. File kept on disk.");
      } finally {
        finishDeletionScroll(scrollState, removed);
        deleteBusy = false;
      }
      return;
    }
    case "rename":
      return rename(item(id));
    case "saveName":
      if (!$("#title").value.trim()) throw Error("Enter a title.");
      return change(item(id), "rename", $("#title").value.trim());
    case "reveal":
      return call("reveal", id);
    case "close":
      return closeModal();
    case "highlights":
      return toggleHighlights();
    case "exportHighlights":
      return exportHighlights();
    case "splitSegment":
      return !edit?.batch && window.ZipSequenceEditor?.split?.(edit);
    case "mergeClips":
      return !edit?.batch && window.ZipSequenceEditor?.toggleMerge?.(edit);
    case "playSequence":
      if (edit?.batch) return;
      if (edit?.sequencePlayback?.active) return window.ZipSequenceEditor?.stop?.(edit);
      return window.ZipSequenceEditor?.play?.(edit);
    case "removeSegment":
      return !edit?.batch && window.ZipSequenceEditor?.remove?.(edit);
    case "moveSegmentLeft":
      return !edit?.batch && window.ZipSequenceEditor?.move?.(edit, -1);
    case "moveSegmentRight":
      return !edit?.batch && window.ZipSequenceEditor?.move?.(edit, 1);
    case "resetTrim":
      if (edit.batch) return loadCut(edit.highlights.defaults[edit.highlights.active]);
      if (edit.sequenceState || edit.sequenceMode) return resetSequence();
      trim("in", 0);
      trim("out", edit.info.duration);
      syncTrackLevels();
      if ($("#viewer")) $("#viewer").currentTime = 0;
      return;
    case "playTrim": {
      const v = $("#viewer");
      if (!v) return;
      v.currentTime = editOptions().start;
      edit.trimPlay = true;
      return v.play();
    }
    case "proxy":
      return preparePlayback();
    case "export":
      return queueFile(edit.f, { ...editOptions(), exportOnly: true });
    case "shareEdit":
      return queueFile(edit.f, editOptions(), { editorShare: true });
    case "upload":
      return queueFile(item(id));
    case "sendAll": {
      const files = queuedImports;
      queuedImports = [];
      closeModal();
      navigate("transfers");
      for (const f of files) await call("queue", { id: f.id, options: { local: false } });
      return;
    }
    case "copyJob":
    case "rawJob":
      return copyLink(job().remote[key === "copyJob" ? "url" : "raw"]);
    case "cancel":
    case "retry":
    case "showJob":
      return call("job", { id, action: key === "showJob" ? "show" : key });
    case "clear":
      return call("clear");
    case "record":
      return capture ? stopCapture() : startCapture(false, !target);
    case "startRec":
      return startCapture(false);
    case "startReplay": return target && $("#source")?.value ? startCapture(true) : capture ? toggleReplayAction(target) : startReplayShortcut();
    case "quickStartReplay":
      return startReplayShortcut();
    case "replay":
      return saveReplay(null, target);
    case "replay15":
      return saveReplay(15);
    case "replay30":
      return saveReplay(30);
    case "replay60":
      return saveReplay(60);
    case "bookmark":
      return addBookmark();
    case "reviewReplay":
      return reviewReplayOffer();
    case "dismissReplay":
      return dismissReplayOffer();
    case "stopCapture":
      return stopCapture();
    case "refreshSources":
      return refreshCaptureSources();
    case "refreshDevices":
      return loadCaptureDevices();
    case "library":
      if (unsavedEdits() && !window.confirm("Discard your edits and open Library?")) return;
      return navigate(homeTab());
    case "settings":
      return navigate("settings");
  }
}
function refreshCloudAfterModal() {
  if (tab === "cloud" && !$("#modal").open) go(loadCloud);
}
function refreshCloudAfterUpload() {
  clearPageCache();
  if (tab !== "cloud") return;
  const dialog = $("#modal");
  if (dialog.open) dialog.addEventListener("close", refreshCloudAfterModal, { once: true });
  else go(loadCloud);
}
function startupProgress({ phase, version, percent }) {
  if (S) return;
  let panel = $("#startupUpdate");
  if (!panel) {
    panel = document.createElement("dialog");
    panel.id = "startupUpdate";
    panel.setAttribute("aria-labelledby", "startupTitle");
    panel.innerHTML = `
      <img src="/mark.svg" width="60" height="60" alt="">
      <h2 id="startupTitle" tabindex="-1" autofocus>ZP control</h2>
      <p role="status"></p>
      <progress max="100" aria-label="Update progress"></progress>`;
    panel.oncancel = (e) => e.preventDefault();
    document.body.append(panel);
    panel.showModal();
  }
  const meter = panel.querySelector("progress");
  const label = panel.querySelector("p");
  if (phase === "download") {
    meter.value = percent;
    label.textContent = `Downloading ${version} · ${percent}%`;
  } else {
    meter.removeAttribute("value");
    label.textContent = phase === "install" ? "Installing update and restarting…" : "Checking for updates…";
  }
}
let updateStatus = "";
function receive(kind, v) {
  if (kind === "startupProgress") return startupProgress(v);
  if (kind === "updateStatus") {
    updateStatus = v;
    const label = $("#updateStatus");
    if (label && S?.settings.autoUpdate !== false) label.textContent = updateStatus;
    return;
  }
  if (kind === "reply") {
    const p = pending.get(v.id);
    pending.delete(v.id);
    if (p) {
      if (v.error) p.reject(Object.assign(Error(v.error), {
        notified: v.notified === true,
        replayError: v.replayError,
      }));
      else p.resolve(v.data);
    }
    return;
  }
  if (!S) return;
  if (inTray || document.hidden) {
    if (kind === "jobs") { pendingJobs = v; return; }
    if (kind === "library") { pendingLibrary = v; return; }
    if (kind === "uploaded") {
      clearPageCache();
      pendingUpload = true;
      return;
    }
  }
  switch (kind) {
    case "duration": {
      const f = S.library.find((f) => f.id === v.id);
      if (f) f.duration = v.length;
      const label = $('[data-file="' + CSS.escape(v.id) + '"] .duration');
      if (label) {
        label.textContent = fmt(v.length);
        label.hidden = false;
      }
      break;
    }
    case "library": {
      const current = new Set(v.map((f) => f.id));
      const removed = S.library.filter((f) => !current.has(f.id));
      for (const f of removed) forgetPoster("/media/thumb/" + encodeURIComponent(f.id));
      if (removed.some((f) => $("#popup [data-id]")?.dataset.id === f.id)) popupHide();
      S.library = v;
      renderShell();
      const preserving = deletionScroll && deletionScroll.view === deletionView();
      if (["library", "favorites", "compress"].includes(tab) && !preserving) {
        const top = $("#page").scrollTop;
        library();
        if (removed.length) $("#page").scrollTop = top;
      }
      break;
    }
    case "deleteProgress":
      return mediaSelection.progress(v);
    case "jobs": {
      S.jobs = v;
      updateTransferNav();
      if (tab === "transfers") transfers();
      // Job progress updates can arrive several times a second. Keep hover playback intact.
      if (["library", "favorites", "compress"].includes(tab)) {
        let changed = false;
        for (const el of $$(".card .clipProcessing")) {
          const busy = processingJob(el.closest(".card").dataset.file);
          if (el.hidden === busy) {
            changed = true;
            el.hidden = !busy;
            if (busy) el.parentElement.setAttribute("aria-busy", "true");
            else el.parentElement.removeAttribute("aria-busy");
          }
        }
        if (changed) mediaSelection.sync(true);
      }
      break;
    }
    case "replayFeedback": {
      if (inTray || document.hidden) return;
      const detail = "Saved on this PC.";
      if (v) announce("Replay saved. " + detail);
      else toast(detail, "saved", "Replay saved");
      break;
    }
    case "uploaded":
      toast("Uploaded " + v + (S.settings.copy !== "off" ? " · Link copied" : ""));
      go(refreshStats);
      refreshCloudAfterUpload();
      break;
    case "notice":
      toast(v, "bad");
      break;
    case "action": {
      if (v && typeof v === "object") {
        if (v.repeat || v.repeated) return;
        return;
      }
      if (typeof v !== "string" || !v) return;
      if (listening && ["record", "startReplay", "replay", "replay15", "replay30", "replay60", "bookmark", "library", "paste"].includes(v)) return;
      go(() => action(v, ""));
      break;
    }
    case "micLevel":
      window.ZipMic.level(v);
      break;
    case "picked":
      onPick(v);
      break;
    case "drag":
      $("#drop").hidden = !v;
      break;
    case "shown":
      inTray = false;
      resumeView();
      break;
    case "hidden":
      inTray = true;
      window.ZipMic.discard();
      $("#editorAccount")?.close();
      refreshRecord();
      if (deleteReview) closeModal();
      endShortcut();
      endHover();
      for (const v of $$("video,audio")) v.pause();
      break;
    case "capture":
      capture = v;
      if (v) {
        replayOffer = null;
        renderReplayOffer();
      }
      renderShell();
      if (tab === "capture") go(capturePage);
      break;
    case "replayOffer":
      if (!v || capture) {
        replayOffer = null;
        if (!v) dismissedOfferKey = "";
        renderReplayOffer();
      } else if (
        v.source &&
        v.profile &&
        v.source + "\0" + v.profile !== dismissedOfferKey
      ) {
        replayOffer = v;
        renderReplayOffer();
      }
      break;
    case "playbackProgress":
      if (edit?.busy && edit.playbackKey === v.key && $("#playbackStatus"))
        $("#playbackStatus").textContent = "Preparing playback · " + Math.round(v.progress * 100) + "%";
      break;
  }
}
window.receiveZipline = receive;
document.addEventListener("focusin", (e) => {
  if (!e.target.closest(".gamePicker")) closeGames();
});
document.addEventListener("click", (e) => {
  const target = e.target.closest("button[data-act]");
  if (!e.target.closest(".gamePicker")) closeGames();
  popupHide();
  if (mediaSelection.click(e)) return;
  if (!target || target.disabled) return;
  if (target.dataset.act === "account" && target.id !== "add" && !edit) restore = null;
  go(() => action(target.dataset.act, target.dataset.id || "", target));
});
document.addEventListener("keydown", (e) => {
  if (deleteReview && e.key === "Tab") {
    const controls = $$("#modal button:enabled, #modal summary, #modal .batchFiles[tabindex]");
    const index = controls.indexOf(document.activeElement);
    e.preventDefault();
    const next = index < 0 ? $("#cancelDelete")
      : controls[(index + (e.shiftKey ? -1 : 1) + controls.length) % controls.length];
    next?.focus();
    return;
  }
  if (e.key === "Escape" && $("#gameMenu:not([hidden])")) {
    e.preventDefault();
    closeGames(true);
    return;
  }
  if (!e.isComposing && e.target.closest?.(".gamePicker") && ["ArrowUp", "ArrowDown"].includes(e.key)) {
    e.preventDefault();
    if ($("#gameMenu").hidden) return $(".gameTrigger").click();
    const choices = $$(".gameOption");
    if (!choices.length) return;
    const current = choices.indexOf(e.target);
    const next = e.key === "ArrowDown" ? current + 1 : current < 1 ? choices.length - 1 : current - 1;
    choices[next % choices.length]?.focus();
    return;
  }
  if (viewerSession && (e.key === "ArrowLeft" || e.key === "ArrowRight") &&
      !e.defaultPrevented && !e.repeat && !e.isComposing && !e.ctrlKey && !e.metaKey && !e.altKey &&
      !e.shiftKey && !e.target.isContentEditable && !document.fullscreenElement &&
      !e.target.closest?.("input, textarea, select, video, audio, [role=slider], [contenteditable]")) {
    e.preventDefault();
    go(() => moveViewer(e.key === "ArrowLeft" ? -1 : 1));
    return;
  }
  if (mediaSelection.keydown(e)) return;
  if (e.key === "Escape") {
    popupHide();
    closeModal();
  }
  if (e.key === "Enter" && e.target.id === "title") $('[data-act="saveName"]').click();
  if (e.key === "Enter" && e.target.id === "token") $('[data-act="connect"]').click();
  if (e.ctrlKey && e.key.toLowerCase() === "k" && !$("#modal").open) {
    e.preventDefault();
    if (!["library", "cloud", "favorites"].includes(tab)) navigate(homeTab());
    $("#query").select();
  }
  if (["INPUT", "TEXTAREA", "SELECT"].includes(e.target.tagName) || $("#modal").open) return;
  if (e.ctrlKey && e.key.toLowerCase() === "v") {
    e.preventDefault();
    go(() => action("paste"));
  }
  if (e.ctrlKey && e.key.toLowerCase() === "o") {
    e.preventDefault();
    go(() => action("import"));
  }
});
document.addEventListener("change", (e) => {
  if (e.target.id === "sort") {
    abandonDeletionScroll();
    sort = e.target.value;
    if (selectedGame) cloudPage = 1;
    library();
  }
});
function outsideModal(dialog, e) {
  const bounds = dialog.getBoundingClientRect();
  return e.clientX < bounds.left || e.clientX >= bounds.right ||
    e.clientY < bounds.top || e.clientY >= bounds.bottom;
}
function viewerBackdrop(dialog, e) {
  return e.target === dialog && dialog.open && ["file", "editor"].includes(modalName) &&
    !$$("dialog[open]").some((other) => other !== dialog) && outsideModal(dialog, e);
}
$("#modal").addEventListener("pointerdown", (e) => {
  viewerBackdropDown = null;
  const dialog = e.currentTarget;
  if (e.button !== 0 || e.isPrimary === false || !viewerBackdrop(dialog, e)) return;
  viewerBackdropDown = {
    pointerId: e.pointerId, x: e.clientX, y: e.clientY, ready: false,
  };
});
$("#modal").addEventListener("pointermove", (e) => {
  const down = viewerBackdropDown;
  if (down && e.pointerId === down.pointerId &&
      Math.hypot(e.clientX - down.x, e.clientY - down.y) > 5)
    viewerBackdropDown = null;
});
$("#modal").addEventListener("pointerup", (e) => {
  const down = viewerBackdropDown;
  if (!down) return;
  if (e.pointerId === down.pointerId && e.button === 0 && e.isPrimary !== false &&
      viewerBackdrop(e.currentTarget, e) &&
      Math.hypot(e.clientX - down.x, e.clientY - down.y) <= 5) {
    down.ready = true;
  } else {
    viewerBackdropDown = null;
  }
});
$("#modal").addEventListener("pointercancel", () => {
  viewerBackdropDown = null;
});
$("#modal").addEventListener("click", (e) => {
  const dialog = e.currentTarget;
  if (deleteReview) {
    if (e.target !== dialog) return;
    const bounds = dialog.getBoundingClientRect();
    if (e.clientX < bounds.left || e.clientX >= bounds.right ||
        e.clientY < bounds.top || e.clientY >= bounds.bottom) closeModal();
    return;
  }
  const down = viewerBackdropDown;
  viewerBackdropDown = null;
  if (!(down?.ready && viewerBackdrop(dialog, e))) return;
  e.preventDefault();
  e.stopPropagation();
  closeModal();
});
$("#modal").addEventListener("cancel", (e) => {
  e.preventDefault();
  closeModal();
});
$("#query").addEventListener("input", () => {
  mediaSelection.exit();
  clearTimeout(searchTimer);
  abandonDeletionScroll();
  cloudPage = 1;
  if (tab === "cloud") {
    ++cloudReq;
    gameIndex = null;
    closeGames();
    searchTimer = setTimeout(() => go(loadCloud), 330);
  } else library();
});
function endHover() {
  __zipMotion.endHover();
}
(() => {
  let hoverVideo, hoverDelay, hoverCard;
  function end() {
    clearTimeout(hoverDelay);
    hoverDelay = null;
    hoverCard = null;
    if (hoverVideo) {
      hoverVideo.pause();
      hoverVideo.removeAttribute("src");
      hoverVideo.load();
      hoverVideo.remove();
      hoverVideo = null;
    }
  }
  __zipMotion.setHover({ end });
  $("#page").addEventListener("pointerover", (e) => {
    const card = e.target.closest(".grid .poster");
    if (
      !card ||
      card === hoverCard ||
      mediaSelection.active() ||
      deleteBusy ||
      !S?.settings.hover ||
      tab === "cloud" ||
      $("#modal").open ||
      capture ||
      document.hidden ||
      __zipMotion.reduced()
    )
      return;
    const f = S.library.find((f) => f.id === card.dataset.id);
    if (!f || kind(f) !== "video") return;
    end();
    hoverCard = card;
    hoverDelay = setTimeout(() => {
      if (
        !card.isConnected ||
        !card.matches(":hover") ||
        deleteBusy ||
        !S?.settings.hover ||
        tab === "cloud" ||
        $("#modal").open ||
        capture ||
        document.hidden ||
        __zipMotion.reduced()
      ) {
        end();
        return;
      }
      const v = document.createElement("video");
      hoverVideo = v;
      v.muted = true;
      v.playsInline = true;
      v.loop = true;
      v.preload = "metadata";
      v.addEventListener(
        "playing",
        () => {
          if (v === hoverVideo) v.classList.add("visible");
        },
        { once: true },
      );
      v.onloadedmetadata = () => {
        if (v === hoverVideo && Number.isFinite(v.duration))
          v.currentTime = Math.min(4, v.duration * 0.1);
      };
      v.src = url(f);
      card.insertBefore(v, card.querySelector(".overType") || null);
      v.play().catch(() => {
        if (hoverVideo === v) end();
      });
    }, 520);
  });
  $("#page").addEventListener("pointerout", (e) => {
    if (hoverCard && !hoverCard.contains(e.relatedTarget)) end();
  });
  $("#page").addEventListener("scroll", () => {
    popupHide();
    end();
    __zipMotion.cancel();
  });
  window.addEventListener("blur", endHover);
  window.addEventListener("resize", popupHide);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) end();
  });
  document.addEventListener(
    "error",
    (e) => {
      if (e.target instanceof HTMLImageElement && e.target.closest(".poster")) e.target.remove();
    },
    true,
  );
})();
for (const el of $$("i[data-icon]")) el.outerHTML = icon(el.dataset.icon);
async function boot() {
  const idle = setTimeout(() => {
    if (!S && !$("#startupUpdate"))
      $("#page").innerHTML = empty(
        "circle-alert",
        "Couldn’t load your library",
        "Restart ZP control. If this keeps happening, check the WebView2 Runtime and run the offline check included with the app.",
      );
  }, 12000);
  try {
    S = await call("model");
    $("#startupUpdate")?.remove();
    capture = S.capture;
    tab = homeTab();
    refreshLocal();
    renderShell();
    render();
    go(refreshStats);
  } finally {
    clearTimeout(idle);
  }
}
go(boot);
