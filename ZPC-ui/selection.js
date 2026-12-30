"use strict";

// Only files on the current, filtered page participate. Keep stable IDs and
// their review fingerprints, never card indexes or an implicit "all" flag.
const mediaSelection = (() => {
  let view = "", renderedView = "", anchor = "";
  const chosen = new Map();
  const eligible = (f) => f.cloud ? !f.pending : kind(f) !== "other" && !processingJob(f.id);
  const supported = () => ["cloud", "library", "favorites"].includes(tab);
  const count = (n) => `${n.toLocaleString()} ${n === 1 ? "file" : "files"}`;

  function reset() {
    view = anchor = "";
    chosen.clear();
  }

  function tools() {
    renderedView = deletionView();
    if (!supported() || !records.some((f) => f.cloud || kind(f) !== "other")) {
      reset();
      return "";
    }
    const label = tab === "cloud" && cloud.pages > 1 ? "Select page" : "Select all";
    return `<button type="button" class="ghost small selectMedia" data-act="selectMedia"
        title="Select files (Ctrl+click). Shift+click selects a range."${records.some(eligible) ? "" : " disabled"}>${icon("check-check", 16)}Select</button>
      <div class="selectionBar" role="group" aria-label="File selection">
        <strong role="status" id="selectionCount"></strong>
        <button type="button" class="ghost small" data-act="selectAll" data-label="${label}" aria-keyshortcuts="Control+A">${label}</button>
        <div class="spacer"></div>
        <button type="button" class="ghost small" data-act="exitSelection" aria-keyshortcuts="Escape">Cancel</button>
        <button type="button" class="danger small" data-act="deleteSelected" aria-keyshortcuts="Delete" disabled>${icon("trash-2", 16)}Delete</button>
      </div>`;
  }

  function check(f) {
    if (!supported()) return "";
    return `<button type="button" class="fileCheck" role="checkbox" aria-checked="false"
      aria-label="Select ${esc(displayTitle(f.name))}" tabindex="-1" data-act="selectFile"
      ${eligible(f) ? "" : "disabled"}><span>${icon("check", 14)}</span></button>`;
  }

  // Update the existing cards in place. Selecting a file never remounts its preview.
  function paint() {
    const grid = $(".mediaGrid"), bar = $(".selectionBar");
    if (!grid || !bar) return reset();
    if (view && view !== renderedView) reset();
    const available = new Map(records.filter(eligible).map((f) => [f.id, f]));
    for (const [id, key] of chosen) {
      if (!available.has(id) || deleteSelection(available.get(id)) !== key) chosen.delete(id);
    }
    if (!available.has(anchor)) anchor = "";
    const selecting = !!view;
    grid.classList.toggle("selecting", selecting);
    bar.parentElement.classList.toggle("selecting", selecting);
    $(".selectMedia").disabled = !available.size;
    for (const card of grid.children) {
      const id = card.dataset.file, button = card.querySelector(".fileCheck");
      const disabled = !available.has(id);
      if (button.disabled !== disabled) button.disabled = disabled;
      if (button.tabIndex !== (selecting ? 0 : -1)) {
        button.tabIndex = selecting ? 0 : -1;
        card.querySelector(".poster").inert = selecting;
        card.querySelector(".cardInfo").inert = selecting;
      }
      if (card.classList.contains("selected") !== chosen.has(id)) {
        button.setAttribute("aria-checked", String(chosen.has(id)));
        card.classList.toggle("selected", chosen.has(id));
      }
    }
    const all = bar.querySelector('[data-act="selectAll"]');
    all.textContent = chosen.size && chosen.size === available.size ? "Clear" : all.dataset.label;
    $("#selectionCount").textContent = `${chosen.size.toLocaleString()} selected`;
    bar.querySelector('[data-act="deleteSelected"]').disabled = !chosen.size || deleteBusy;
  }

  function begin() {
    // A previous page can still be visible while a search is debounced.
    if (deleteBusy || deleteReview || $("#modal").open || !$(".selectMedia:enabled") ||
        renderedView !== deletionView()) return false;
    endHover();
    popupHide();
    if (view !== renderedView) reset();
    view = renderedView;
    return true;
  }

  function exit(focus = false) {
    if (!view) return;
    reset();
    paint();
    if (focus) $(".selectMedia")?.focus({ preventScroll: true });
  }

  function selectAll(toggle) {
    if (!begin()) return;
    const files = records.filter(eligible);
    if (toggle && chosen.size === files.length) chosen.clear();
    else for (const f of files) chosen.set(f.id, deleteSelection(f));
    anchor = "";
    paint();
  }

  function click(e) {
    const card = e.target.closest(".mediaGrid .card");
    if (!card || !supported() || (!view && !e.target.closest(".fileCheck") &&
        !(e.ctrlKey || e.metaKey || e.shiftKey))) return false;
    if (!view && e.target.closest(".cardActions")) return false;
    const id = card.dataset.file;
    const index = records.findIndex((f) => f.id === id);
    if (index < 0 || !eligible(records[index]) || !begin()) return true;
    const from = e.shiftKey && anchor ? records.findIndex((f) => f.id === anchor) : -1;
    if (from >= 0 && from !== index) {
      for (const f of records.slice(Math.min(from, index), Math.max(from, index) + 1))
        if (eligible(f)) chosen.set(f.id, deleteSelection(f));
    } else {
      if (chosen.has(id)) chosen.delete(id);
      else chosen.set(id, deleteSelection(records[index]));
      anchor = id;
    }
    paint();
    card.querySelector(".fileCheck").focus({ preventScroll: true });
    return true;
  }

  function keydown(e) {
    if (e.defaultPrevented || e.isComposing || e.altKey || $("#modal").open || !$(".selectionBar") ||
        e.target.isContentEditable || e.target.closest("input,textarea,select,video,audio,[contenteditable]")) return false;
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "a") {
      selectAll(false);
    } else if (view && e.key === "Escape") {
      exit(true);
    } else if (view && e.key === "Delete" && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      if (!e.repeat) go(review);
    } else return false;
    e.preventDefault();
    return true;
  }

  function unchanged(request) {
    if (view !== deletionView() || request.view !== view || chosen.size !== request.ids.length) return false;
    const current = new Map((request.cloud ? cloud.items : S.library).map((f) => [f.id, f]));
    const visible = new Set(records.map((f) => f.id));
    return request.ids.every((id) => {
      const f = current.get(id);
      return f && visible.has(id) && eligible(f) && chosen.get(id) === deleteSelection(f);
    });
  }

  async function review() {
    if (!view || !chosen.size || deleteBusy || deleteReview || $("#modal").open) return;
    const cloud = tab === "cloud";
    const files = records.filter((f) => chosen.has(f.id));
    const ids = files.map((f) => f.id);
    // The WebView bridge caps messages at 256 KiB. Never send a truncated selection.
    if (new TextEncoder().encode(JSON.stringify(ids)).length > 250000)
      throw Error("Too many files for one deletion. Select a smaller group.");
    const request = { batch: true, cloud, ids, view, account: cloudAccount(), ready: false };
    if (!unchanged(request)) throw Error("The selection changed. Select the files again.");
    deleteReview = request;
    const place = cloud ? "Zipline" : "this PC";
    const warning = cloud
      ? "Shared links will stop working. Files on this PC will stay where they are."
      : "This permanently deletes the original files without using the Recycle Bin. Zipline copies and links will stay available.";
    modal("delete", `<div class="deletePanel batchPanel">
      <div class="deleteHead"><span class="deleteIcon">${icon("trash-2", 21)}</span>
        <h2 id="deleteTitle">Delete ${count(files.length)} from ${place}?</h2></div>
      <p id="deleteName">${warning}</p>
      <div id="deleteLocations" class="batchFiles" role="list" aria-label="Files to delete"></div>
      <div class="deleteFoot"><span id="deleteSummary" role="status">Checking files...</span>
        <button type="button" class="secondary" id="cancelDelete" data-act="close" autofocus>Cancel</button>
        <button type="button" class="danger" id="confirmDelete" data-act="confirmDelete" disabled>Delete ${count(files.length)}</button>
      </div></div>`);
    $("#cancelDelete").focus();
    try {
      const plan = await call("prepareDeleteBatch", { cloud, ids });
      if (deleteReview !== request) return cancelDelete(plan?.token, request, false);
      request.token = plan?.token;
      if (!request.token || plan.cloud !== cloud || !unchanged(request) ||
          !Array.isArray(plan.files) || plan.files.length !== files.length ||
          !plan.files.every((row, i) => {
            const f = files[i];
            return row.id === f.id && row.name === f.name && row.type === f.type &&
              row.size === f.size && row.created === f.created &&
              (cloud ? row.server === S.settings.server && row.stored === f.stored :
                row.path && row.location === f.location);
          })) throw Error("The selected files changed. Check the list and try again.");
      const list = $("#deleteLocations");
      list.innerHTML = plan.files.map((row) =>
        `<div role="listitem">${icon(symbols[kind(row)], 17)}<div><strong>${esc(displayTitle(row.name))}</strong>
         <small>${esc(cloud ? row.server + " / " + row.stored : row.path)}</small></div></div>`).join("");
      if (list.scrollHeight > list.clientHeight) list.tabIndex = 0;
      $("#deleteSummary").textContent = size(files.reduce((n, f) => n + Number(f.size || 0), 0));
      request.ready = true;
      $("#confirmDelete").disabled = false;
    } catch (error) {
      if (deleteReview !== request) return;
      closeModal();
      if (!cloud) refreshLocal();
      throw error;
    }
  }

  function progress(v) {
    if (deleteReview?.batch && deleteReview.token === v.token && deleteBusy)
      $("#deleteSummary").textContent = `${v.done} of ${v.total}`;
  }

  async function confirm(target) {
    const request = deleteReview;
    if (!request?.batch || !request.ready || !request.token || deleteBusy || deletionScroll ||
        target !== $("#confirmDelete") || target.disabled || !$("#modal").open) return;
    if (!unchanged(request)) {
      closeModal();
      throw Error("The files changed. Review the selection again.");
    }
    const { ids, cloud: remote, token } = request;
    const origin = tab, index = records.findIndex((f) => f.id === ids[0]);
    const scroll = rememberDeletionScroll(null);
    if (!scroll) return;
    deleteBusy = true;
    request.ready = false;
    target.disabled = true;
    $("#deleteTitle").textContent = `Deleting ${count(ids.length)}`;
    $("#deleteSummary").textContent = "Deleting...";
    const stop = $("#cancelDelete");
    stop.textContent = "Stop";
    stop.dataset.act = "stopDeletion";
    stop.focus({ preventScroll: true });
    try {
      const result = await call("deleteBatch", { cloud: remote, ids, token, confirmed: true });
      if (request.account !== cloudAccount()) return;
      const removed = new Set(result.removed);
      for (const id of removed) {
        chosen.delete(id);
        forgetPoster("/media/" + (remote ? "cover/" : "thumb/") + encodeURIComponent(id));
      }
      if (!chosen.size) reset();
      // Keep successful deletions out of the grid even if the refresh fails.
      if (remote) {
        clearPageCache();
        if (deletionScroll === scroll) {
          cloud.items = cloud.items.filter((f) => !removed.has(f.id));
          cloud.total = Math.max(0, cloud.total - removed.size);
          if (gameIndex) {
            gameIndex.files = gameIndex.files.filter((f) => !removed.has(f.id));
            gameIndex.order = "";
          }
          scroll.automaticPage = true;
        }
      } else {
        S.library = S.library.filter((f) => !removed.has(f.id));
      }
      renderShell();
      if (deletionScroll === scroll) {
        const page = cloudPage;
        renderDeletion(scroll, library);
        if (remote && page !== cloudPage) scroll.view = deletionView();
        if (remote) await loadCloud(scroll, true);
      } else if (remote && tab === "cloud") await loadCloud();
      if (remote) go(refreshStats);
      request.token = null;
      if (deleteReview === request) closeModal();
      if (request.account !== cloudAccount()) return;
      const done = removed.size;
      if (result.failed.length || result.stopped) {
        const summary = `${done} of ${ids.length} deleted`;
        const failure = result.failed[0];
        const file = failure && records.find((f) => f.id === failure.id);
        toast(failure ? `${file ? displayTitle(file.name) + ". " : ""}${failure.error}` : "Deletion stopped.",
          failure ? "bad" : "info", summary);
      } else {
        toast(`Deleted ${count(done)} from ${remote ? "Zipline" : "this PC"}.`);
      }
      if (result.unsaved) toast("Library changes could not be saved. Check free space.", "bad");
      if (view) $(".fileCheck[aria-checked=true]")?.focus({ preventScroll: true });
      else restoreDeletionFocus(origin, index, ids[0]);
    } finally {
      if (deleteReview === request) closeModal();
      finishDeletionScroll(scroll, false);
      deleteBusy = false;
      if (view) paint();
    }
  }

  function stop(target) {
    if (target !== $("#cancelDelete") || !deleteBusy || !deleteReview?.batch) return;
    target.disabled = true;
    target.textContent = "Stopping...";
    cancelDelete(deleteReview.token, deleteReview, false);
  }

  return {
    active: () => !!view, reset, exit, tools, check, click, keydown, progress, confirm, stop, review,
    sync(jobsChanged = false) { if (view || (jobsChanged && $(".selectionBar"))) paint(); },
    start() {
      if (!begin()) return;
      paint();
      $(".fileCheck:enabled")?.focus({ preventScroll: true });
    },
    toggleAll() { selectAll(true); },
  };
})();
