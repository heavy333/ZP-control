(function (env) {
  "use strict";

  const mounts = new WeakMap();

  function mount(root, hooks) {
    if (!root || !root.ownerDocument || typeof root.querySelector !== "function")
      throw new TypeError("ZipMerge.mount requires a root element");
    hooks = hooks || {};
    const doc = root.ownerDocument;
    const win = doc.defaultView || env;
    const cloud = typeof hooks.cloud === "function" ? hooks.cloud : null;
    const mounted = mounts.get(root);
    if (mounted) mounted.destroy();

    let source = "local";
    let page = 1;
    let pages = 1;
    let serial = 0;
    let timer = null;
    let loading = false;
    let destroyed = false;
    let drag = null;
    let ghost = null;
    let cancelledDrag = null;
    let localFiles = [];
    let observer = null;
    const cardFiles = new WeakMap();
    const tabs = [];

    function node(tag, className, text) {
      const element = doc.createElement(tag);
      if (className) element.className = className;
      if (text !== undefined) element.textContent = text;
      return element;
    }


    const controls = node("div", "mergeControls");
    function addTab(name, label) {
      const tab = node("button", "mergeTab", label);
      tab.type = "button";
      tab.dataset.source = name;
      tab.dataset.tab = name;
      tab.setAttribute("aria-pressed", "false");
      controls.append(tab);
      tabs.push(tab);
    }
    addTab("local", "On this PC");
    if (cloud) addTab("cloud", "Library");

    const search = node("input", "mergeSearch");
    search.type = "search";
    search.placeholder = "Search clips";
    search.setAttribute("aria-label", "Search clips");
    search.spellcheck = false;
    controls.append(search);

    const pagination = node("div", "mergePagination");
    pagination.hidden = true;
    const previous = node("button", "mergePrev", "Previous");
    previous.type = "button";
    previous.dataset.page = "prev";
    const pageLabel = node("span", "mergePage");
    const next = node("button", "mergeNext", "Next");
    next.type = "button";
    next.dataset.page = "next";
    pagination.append(previous, pageLabel, next);
    controls.append(pagination);

    const status = node("div", "mergeStatus");
    status.setAttribute("role", "status");
    status.setAttribute("aria-live", "polite");
    status.setAttribute("aria-atomic", "true");
    const list = node("div", "mergeList");
    list.setAttribute("role", "list");
    root.replaceChildren(controls, status, list);

    function text(value) {
      try {
        return String(value ?? "");
      } catch {
        return "";
      }
    }

    function errorText(err) {
      let message;
      try {
        message = text(err && err.message ? err.message : err).replace(/\s+/g, " ").trim();
      } catch {
        message = "";
      }
      return (message || "Unknown error").slice(0, 160);
    }

    function reportError(err) {
      try {
        if (typeof hooks.error === "function") hooks.error(err);
      } catch {
        // An error reporter must not prevent drag cleanup or another request.
      }
    }

    function setStatus(message, state) {
      status.textContent = message;
      status.hidden = !message;
      status.dataset.state = state || "";
      status.classList.toggle("error", state === "error");
    }

    function countLabel(count) {
      return count + (count === 1 ? " clip" : " clips");
    }

    function updateTabs() {
      for (const tab of tabs) {
        const active = tab.dataset.source === source;
        tab.setAttribute("aria-pressed", String(active));
        tab.classList.toggle("active", active);
      }
    }

    function updatePagination() {
      const visible = source === "cloud" && !!cloud && pages > 1;
      pagination.hidden = !visible;
      pageLabel.textContent = "Page " + page + " of " + pages;
      previous.disabled = loading || page <= 1;
      next.disabled = loading || page >= pages;
    }

    function clearMarkers(active) {
      for (const piece of doc.querySelectorAll("#sequenceTrack [data-piece]"))
        piece.classList.remove("dropBefore", "dropAfter");
      if (active && active.target) active.target.classList.remove("dropBefore", "dropAfter");
    }

    function cleanupDrag(preserveCancellation = false) {
      const active = drag;
      drag = null;
      if (!preserveCancellation) clearCancelledDrag();
      win.removeEventListener("pointermove", onPointerMove);
      win.removeEventListener("pointerup", onPointerUp);
      win.removeEventListener("pointercancel", onPointerCancel);
      win.removeEventListener("resize", checkRoot);
      if (observer) {
        observer.disconnect();
        observer = null;
      }
      if (active) active.card.classList.remove("mergeDragging");
      if (ghost) {
        ghost.remove();
        ghost = null;
      }
      clearMarkers(active);
    }

    function renderCards(files) {
      cleanupDrag();
      list.replaceChildren();
      for (const file of files) {
        const card = node("article", "mergeCard");
        card.dataset.clipId = text(file.id);
        card.draggable = false;
        card.setAttribute("role", "listitem");
        cardFiles.set(card, file);

        const preview = node("div", "mergeThumb");
        preview.setAttribute("aria-hidden", "true");
        let url = "";
        try {
          url = safeThumb(hooks.thumb(file));
        } catch (err) {
          reportError(err);
        }
        if (url) {
          const image = node("img");
          image.setAttribute("src", url);
          image.setAttribute("alt", "");
          image.setAttribute("aria-hidden", "true");
          image.setAttribute("draggable", "false");
          image.setAttribute("loading", "lazy");
          image.setAttribute("decoding", "async");
          preview.append(image);
        } else {
          preview.append(node("span", "mergeThumbEmpty", "Clip"));
        }
        card.append(preview);

        const info = node("div", "mergeCardBody");
        const name = node("div", "mergeCardTitle", text(file.name));
        name.title = text(file.name);
        const meta = node(
          "div",
          "mergeCardMeta",
          [text(file.game), formatDuration(file.duration), formatSize(file.size), formatDate(file.created)]
            .filter(Boolean)
            .join(" · "),
        );
        info.append(name, meta);
        card.append(info);

        const actions = node("div", "mergeActions");
        for (const side of ["before", "after"]) {
          const button = node("button", "mergeInsert", side === "before" ? "Before" : "After");
          button.type = "button";
          button.dataset.insert = side;
          button.setAttribute("aria-label", "Insert " + side);
          button.title = "Insert " + side;
          actions.append(button);
        }
        card.append(actions);
        list.append(card);
      }
    }

    function safeThumb(value) {
      if (typeof value !== "string") return "";
      const url = value.trim();
      if (!url || /[\u0000-\u001f\u007f\\]/.test(url)) return "";
      if (/^data:image\//i.test(url)) return /^data:image\/svg/i.test(url) ? "" : url;
      if (url[0] === "/" && url[1] !== "/") return url;
      return "";
    }

    function formatDuration(value) {
      try {
        const seconds = Number(value);
        if (value == null || value === "" || !Number.isFinite(seconds) || seconds < 0) return "";
        const whole = Math.floor(seconds);
        return (
          (whole >= 3600 ? Math.floor(whole / 3600) + ":" : "") +
          String(Math.floor(whole / 60) % 60).padStart(2, "0") +
          ":" +
          String(whole % 60).padStart(2, "0")
        );
      } catch {
        return "";
      }
    }

    function formatSize(value) {
      try {
        const bytes = Number(value);
        if (value == null || value === "" || !Number.isFinite(bytes) || bytes < 0) return "";
        const unit = Math.min(4, Math.floor(Math.log(Math.max(1, bytes)) / Math.log(1024)));
        return (
          (bytes / 1024 ** unit).toFixed(unit === 0 ? 0 : 1).replace(/\.0$/, "") +
          " " +
          ["B", "KiB", "MiB", "GiB", "TiB"][unit]
        );
      } catch {
        return "";
      }
    }

    function formatDate(value) {
      if (value == null || value === "") return "";
      try {
        const date = new Date(value);
        return Number.isNaN(date.getTime()) ? "" : date.toLocaleDateString();
      } catch {
        return "";
      }
    }

    function validateFiles(value, label) {
      if (!Array.isArray(value)) throw new Error("Invalid " + label + " clip list");
      for (const file of value) {
        if (
          !file ||
          typeof file !== "object" ||
          Array.isArray(file) ||
          !["string", "number"].includes(typeof file.id) ||
          (typeof file.id === "number" && !Number.isFinite(file.id)) ||
          !text(file.id) ||
          typeof file.name !== "string"
        )
          throw new Error("Invalid " + label + " clip metadata");
      }
      return value;
    }

    function validateCloud(result) {
      if (
        !result ||
        typeof result !== "object" ||
        !Array.isArray(result.items) ||
        !Number.isSafeInteger(result.pages) ||
        result.pages < 0
      )
        throw new Error("Invalid Library response");
      validateFiles(result.items, "Library");
      return { items: result.items, pages: Math.max(1, result.pages) };
    }

    function showError(err) {
      loading = false;
      pages = 1;
      renderCards([]);
      updatePagination();
      setStatus("Could not load clips: " + errorText(err), "error");
      reportError(err);
    }

    function renderLocal() {
      const query = search.value.trim().toLowerCase();
      const files = localFiles.filter((file) => {
        if (!query) return true;
        return (text(file.name) + " " + text(file.game)).toLowerCase().includes(query);
      });
      page = 1;
      pages = 1;
      loading = false;
      renderCards(files);
      updatePagination();
      setStatus(files.length ? countLabel(files.length) : "No clips found", files.length ? "ready" : "empty");
    }

    function loadLocal() {
      if (destroyed || source !== "local") return;
      serial++;
      loading = false;
      try {
        localFiles = validateFiles(hooks.local(), "local").slice();
      } catch (err) {
        localFiles = [];
        showError(err);
        return;
      }
      renderLocal();
    }

    function currentRequest(request, query) {
      return (
        !destroyed &&
        source === "cloud" &&
        request === serial &&
        root.isConnected !== false &&
        query === search.value.trim()
      );
    }

    function cloudError(err, request, query) {
      if (!currentRequest(request, query)) return;
      showError(err);
    }

    function loadCloud(requestedPage) {
      if (destroyed || source !== "cloud" || !cloud || root.isConnected === false)
        return Promise.resolve();
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      const request = ++serial;
      const query = search.value.trim();
      const numericPage = Number(requestedPage);
      const requested = Number.isFinite(numericPage) ? Math.max(1, Math.floor(numericPage)) : 1;
      page = requested;
      loading = true;
      renderCards([]);
      setStatus("Loading clips...", "loading");
      updatePagination();

      let pending;
      try {
        pending = cloud(requested, query);
      } catch (err) {
        cloudError(err, request, query);
        return Promise.resolve();
      }
      return Promise.resolve(pending)
        .then((result) => {
          if (!currentRequest(request, query)) return;
          const valid = validateCloud(result);
          if (requested > valid.pages) return loadCloud(valid.pages);
          page = requested;
          pages = valid.pages;
          loading = false;
          renderCards(valid.items);
          updatePagination();
          setStatus(
            valid.items.length ? countLabel(valid.items.length) : "No clips found",
            valid.items.length ? "ready" : "empty",
          );
        })
        .catch((err) => cloudError(err, request, query));
    }

    function insertFile(file, side, index) {
      cleanupDrag();
      if (destroyed || hooks.busy()) return;
      let pending;
      try {
        pending = hooks.insert(file, side, index);
      } catch (err) {
        reportError(err);
        return;
      }
      Promise.resolve(pending).catch((err) => reportError(err));
    }

    function setSource(nextSource) {
      if (destroyed || !["local", "cloud"].includes(nextSource)) return;
      if (nextSource === "cloud" && !cloud) return;
      if (source === nextSource) return;
      cleanupDrag();
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      serial++;
      source = nextSource;
      page = 1;
      pages = 1;
      loading = false;
      updateTabs();
      updatePagination();
      if (source === "cloud") loadCloud(1);
      else loadLocal();
    }

    function clearCancelledDrag() {
      cancelledDrag = null;
      win.removeEventListener("pointerup", onPointerUpCapture, true);
      win.removeEventListener("pointercancel", onPointerCancelCapture, true);
    }

    function onPointerDownCapture(event) {
      if (!cancelledDrag) return;
      if (cancelledDrag.released || event.pointerId === cancelledDrag.pointerId)
        clearCancelledDrag();
    }

    function onPointerUpCapture(event) {
      if (!cancelledDrag || event.pointerId !== cancelledDrag.pointerId) return;
      cancelledDrag.released = true;
      win.removeEventListener("pointerup", onPointerUpCapture, true);
      win.removeEventListener("pointercancel", onPointerCancelCapture, true);
      event.preventDefault();
      event.stopImmediatePropagation();
    }

    function onPointerCancelCapture(event) {
      if (!cancelledDrag || event.pointerId !== cancelledDrag.pointerId) return;
      clearCancelledDrag();
    }

    function onClickCapture(event) {
      if (!cancelledDrag?.released || event.detail === 0 ||
          event.pointerId !== cancelledDrag.pointerId) return;
      clearCancelledDrag();
      event.preventDefault();
      event.stopImmediatePropagation();
    }

    function onClick(event) {
      const target = event.target;
      const tab = target && target.closest ? target.closest("[data-source]") : null;
      if (tab && root.contains(tab) && tabs.includes(tab)) {
        setSource(tab.dataset.source);
        return;
      }
      const pageButton = target && target.closest ? target.closest("[data-page]") : null;
      if (pageButton && root.contains(pageButton)) {
        if (loading || source !== "cloud") return;
        const direction = pageButton.dataset.page;
        const destination = direction === "prev" ? page - 1 : page + 1;
        if (destination >= 1 && destination <= pages && destination !== page) loadCloud(destination);
        return;
      }
      const button = target && target.closest ? target.closest("[data-insert]") : null;
      if (!button || !root.contains(button)) return;
      const card = button.closest(".mergeCard");
      const file = card && cardFiles.get(card);
      const side = button.dataset.insert;
      if (!file || !["before", "after"].includes(side) || hooks.busy()) return;
      event.preventDefault();
      insertFile(file, side, hooks.current());
    }

    function onSearch() {
      if (destroyed) return;
      serial++;
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      if (source === "local") {
        renderLocal();
        return;
      }
      page = 1;
      pages = 1;
      loading = true;
      renderCards([]);
      setStatus("Loading clips...", "loading");
      updatePagination();
      const request = serial;
      timer = setTimeout(() => {
        timer = null;
        if (!destroyed && source === "cloud" && request === serial) loadCloud(1);
      }, 250);
    }

    function ownedCard(target) {
      const card = target && target.closest ? target.closest(".mergeCard") : null;
      return card && root.contains(card) && list.contains(card) ? card : null;
    }

    function onPointerDown(event) {
      if (destroyed || drag || rootHidden() || event.button !== 0 || event.isPrimary === false) return;
      const card = ownedCard(event.target);
      if (!card) return;
      const interactive = event.target && event.target.closest
        ? event.target.closest("button, input, select, a")
        : null;
      if (interactive || hooks.busy()) return;
      const file = cardFiles.get(card);
      if (!file) return;
      event.preventDefault();
      drag = {
        pointerId: event.pointerId,
        card,
        file,
        startX: event.clientX,
        startY: event.clientY,
        active: false,
        target: null,
        side: null,
        index: null,
      };
      win.addEventListener("pointermove", onPointerMove, { passive: false });
      win.addEventListener("pointerup", onPointerUp);
      win.addEventListener("pointercancel", onPointerCancel);
      win.addEventListener("resize", checkRoot);
      if (typeof win.MutationObserver === "function" && doc.documentElement) {
        observer = new win.MutationObserver(checkRoot);
        observer.observe(doc.documentElement, {
          subtree: true,
          childList: true,
          attributes: true,
          attributeFilter: ["hidden", "style", "class", "aria-hidden"],
        });
      }
    }

    function moveGhost(x, y) {
      if (!ghost) return;
      ghost.style.left = x + 12 + "px";
      ghost.style.top = y + 12 + "px";
    }

    function hitTest(x, y) {
      if (!drag) return;
      const track = doc.getElementById("sequenceTrack");
      const pieces = track ? [...track.querySelectorAll("[data-piece]")] : [];
      let target = null;
      let side = null;
      let index = null;
      for (const piece of pieces) {
        const rect = piece.getBoundingClientRect();
        const width = Number.isFinite(rect.width) ? rect.width : rect.right - rect.left;
        const height = Number.isFinite(rect.height) ? rect.height : rect.bottom - rect.top;
        const right = Number.isFinite(rect.right) ? rect.right : rect.left + width;
        const bottom = Number.isFinite(rect.bottom) ? rect.bottom : rect.top + height;
        if (x < rect.left || x > right || y < rect.top || y > bottom) continue;
        const raw = piece.dataset.piece;
        const parsed = Number(raw);
        if (raw == null || String(raw).trim() === "" || !Number.isInteger(parsed) || parsed < 0) continue;
        if (!target) {
          target = piece;
          side = x < rect.left + width / 2 ? "before" : "after";
          index = parsed;
        }
      }
      clearMarkers(drag);
      if (target) target.classList.add(side === "before" ? "dropBefore" : "dropAfter");
      drag.target = target;
      drag.side = side;
      drag.index = index;
    }

    function onPointerMove(event) {
      if (!drag || event.pointerId !== drag.pointerId) return;
      if (rootHidden()) {
        cleanupDrag();
        return;
      }
      const x = event.clientX;
      const y = event.clientY;
      if (!drag.active) {
        if (Math.hypot(x - drag.startX, y - drag.startY) < 6) return;
        drag.active = true;
        drag.card.classList.add("mergeDragging");
        ghost = node("div", "mergeGhost", text(drag.file.name));
        ghost.setAttribute("aria-hidden", "true");
        ghost.draggable = false;
        (root.closest("dialog") || doc.body || root).append(ghost);
      }
      event.preventDefault();
      moveGhost(x, y);
      hitTest(x, y);
    }

    function onPointerUp(event) {
      if (!drag || event.pointerId !== drag.pointerId) return;
      if (rootHidden()) {
        cleanupDrag();
        return;
      }
      const active = drag;
      if (active.active) {
        event.preventDefault();
        moveGhost(event.clientX, event.clientY);
        hitTest(event.clientX, event.clientY);
      }
      const shouldInsert = active.active && active.target && active.side && Number.isInteger(active.index);
      const file = active.file;
      const side = active.side;
      const index = active.index;
      if (shouldInsert) insertFile(file, side, index);
      else cleanupDrag();
    }

    function onPointerCancel(event) {
      if (drag && (event.pointerId === undefined || event.pointerId === drag.pointerId)) cleanupDrag();
    }

    function onKeyDown(event) {
      if (event.key !== "Escape" || !drag || event.target === search) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      clearCancelledDrag();
      cancelledDrag = { pointerId: drag.pointerId, released: false };
      cleanupDrag(true);
      win.addEventListener("pointerup", onPointerUpCapture, true);
      win.addEventListener("pointercancel", onPointerCancelCapture, true);
    }

    function onWindowBlur() {
      cleanupDrag();
    }

    function onDragStart(event) {
      event.preventDefault();
      cleanupDrag();
    }

    function rootHidden() {
      if (root.isConnected === false || root.hidden || root.closest("[hidden], [aria-hidden='true']"))
        return true;
      if (typeof win.getComputedStyle !== "function") return false;
      for (let element = root; element; element = element.parentElement) {
        const computed = win.getComputedStyle(element);
        if (computed.display === "none" || computed.visibility === "hidden" || computed.visibility === "collapse")
          return true;
      }
      return false;
    }

    function checkRoot() {
      if (!destroyed && drag && rootHidden()) cleanupDrag();
    }

    function refresh() {
      if (destroyed) return Promise.resolve();
      cleanupDrag();
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      serial++;
      if (source === "cloud" && cloud) return loadCloud(page);
      loadLocal();
      return Promise.resolve();
    }

    function destroy() {
      if (destroyed) return;
      destroyed = true;
      clearCancelledDrag();
      serial++;
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      cleanupDrag();
      if (observer) observer.disconnect();
      root.removeEventListener("click", onClick);
      root.removeEventListener("pointerdown", onPointerDown);
      root.removeEventListener("dragstart", onDragStart, true);
      search.removeEventListener("input", onSearch);
      win.removeEventListener("blur", onWindowBlur);
      win.removeEventListener("keydown", onKeyDown, true);
      doc.removeEventListener("keydown", onKeyDown, true);
      doc.removeEventListener("pointerdown", onPointerDownCapture, true);
      doc.removeEventListener("click", onClickCapture, true);
      root.replaceChildren();
      if (mounts.get(root) === api) mounts.delete(root);
    }

    root.addEventListener("click", onClick);
    root.addEventListener("pointerdown", onPointerDown);
    root.addEventListener("dragstart", onDragStart, true);
    search.addEventListener("input", onSearch);
    win.addEventListener("blur", onWindowBlur);
    win.addEventListener("keydown", onKeyDown, true);
    doc.addEventListener("keydown", onKeyDown, true);
    doc.addEventListener("pointerdown", onPointerDownCapture, true);
    doc.addEventListener("click", onClickCapture, true);

    const api = { destroy, refresh };
    mounts.set(root, api);
    updateTabs();
    updatePagination();
    refresh();
    return api;
  }

  env.ZipMerge = { mount };
})(typeof window !== "undefined" ? window : globalThis);
