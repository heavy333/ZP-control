// Driver for local, opt-in tests. No network services beyond a loopback Zipline fixture.
const path = require("node:path"),
  fs = require("node:fs"),
  assert = require("node:assert/strict");
const http = require("node:http"),
  readline = require("node:readline"),
  { spawn, execFileSync } = require("node:child_process");
const { chromium } = require("playwright-core");
const ui = path.resolve(__dirname, "../ZPC-ui");
const root = path.resolve(process.env.QA_ROOT || "qa");
fs.mkdirSync(root, { recursive: true });
const run = fs.mkdtempSync(path.join(root, "session-"));
const input = path.join(run, "Tracks.mkv");
execFileSync("ffmpeg", [
  "-hide_banner",
  "-loglevel",
  "error",
  "-f",
  "lavfi",
  "-i",
  "testsrc2=s=640x360:r=30:d=12",
  "-f",
  "lavfi",
  "-i",
  "sine=frequency=360:duration=12",
  "-f",
  "lavfi",
  "-i",
  "sine=frequency=760:duration=12",
  "-map",
  "0",
  "-map",
  "1",
  "-map",
  "2",
  "-metadata:s:a:0",
  "title=Game",
  "-metadata:s:a:1",
  "title=Voice",
  "-c:v",
  "libx264",
  "-preset",
  "ultrafast",
  "-c:a",
  "aac",
  input,
]);
const rust = spawn(
  path.resolve(process.env.CARGO_TARGET_DIR || "target", "debug", "zipline-desktop"),
  ["--qa", run, input],
  { stdio: ["pipe", "pipe", "inherit"] },
);
let id = 0,
  client,
  pending = new Map(),
  clipboard = "",
  server,
  browser,
  events = [],
  errors = [],
  calls = [],
  sourcePresentAtDelete = false,
  requestCount = 0,
  uploads = [],
  gameFiles = [],
  coverRequests = 0,
  retry = false,
  partNo = 0;
function send(op, value) {
  return new Promise((ok, fail) => {
    const key = ++id;
    pending.set(key, { ok, fail });
    rust.stdin.write(JSON.stringify({ id: key, op, value }) + "\n");
  });
}
const result = async (...args) => {
  const a = await send(...args);
  if (a.error) throw Error(a.error);
  return a.data;
};
readline.createInterface({ input: rust.stdout }).on("line", (line) => {
  const r = JSON.parse(line);
  if (r.event) {
    if (r.event === "clipboard") clipboard = r.value;
    events.push(r.event);
    if (client)
      client
        .evaluate(([n, v]) => window.receiveZipline?.(n, v), [r.event, r.value])
        .catch(() => {});
  } else {
    pending.get(r.id)?.ok(r);
    pending.delete(r.id);
  }
});
const mime = {
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".html": "text/html",
  ".js": "text/javascript",
  ".css": "text/css",
  ".woff2": "font/woff2",
};
async function fixture() {
  let remote = null,
    previewChecks = 0,
    assemblyChecks = 0;
  server = http.createServer(async (req, res) => {
    const reply = (data, code = 200) => {
      res.writeHead(code, { "Content-Type": "application/json" });
      res.end(JSON.stringify(data));
    };
    const u = new URL(req.url, "http://127.0.0.1");
    const r = u.pathname;
    calls.push(req.method + " " + req.url);
    if (req.headers.authorization !== "qa-only") {
      reply({ error: "auth" }, 401);
      return;
    }
    if (r === "/api/user")
      return reply({ user: { id: "local-user", username: "Player" }, token: "never-echo" });
    if (r === "/api/user/stats")
      return reply({
        filesUploaded: remote ? 1 : 0,
        storageUsed: remote?.size || 0,
        views: 7,
        favoriteFiles: 0,
      });
    if (r === "/api/user/files") {
      const query = u.searchParams.get("searchQuery"), field = u.searchParams.get("searchField");
      const files = (remote ? [remote, ...gameFiles] : gameFiles)
        .filter((f) => !query || String(f[field]).includes(query));
      const perPage = Number(u.searchParams.get("perpage") || 60);
      const start = (Number(u.searchParams.get("page") || 1) - 1) * perPage;
      return reply({
        page: files.slice(start, start + perPage),
        total: files.length,
        pages: Math.max(1, Math.ceil(files.length / perPage)),
      });
    }
    if (r === "/api/user/files/incomplete")
      return reply([
        {
          status: assemblyChecks++ ? "COMPLETE" : "PROCESSING",
          metadata: { file: { id: "file-id" } },
        },
      ]);
    if (r === "/api/user/files/short-id/preview-status") return reply({}, 404);
    if (r === "/api/user/files/short-id") return reply(remote);
    if (r === "/api/user/files/file-id/preview-status")
      return reply({ state: previewChecks++ ? "ready" : "processing" });
    if (r === "/api/user/files/file-id/raw" || /^\/api\/user\/files\/game-\d+\/raw$/.test(r)) {
      const buf = Buffer.concat(uploads);
      let [a, b] = req.headers.range?.slice(6).split("-").map(Number) || [0, buf.length - 1];
      b = Math.min(b, buf.length - 1);
      res.writeHead(206, {
        "Content-Length": String(b - a + 1),
        "Content-Type": r.includes("/game-") ? "video/mp4" : "video/x-matroska",
        "Content-Range": "bytes " + a + "-" + b + "/" + buf.length,
      });
      res.end(buf.subarray(a, b + 1));
      return;
    }
    if (r === "/api/user/files/file-id") {
      if (req.method === "PATCH") {
        let payload = "";
        for await (const b of req) payload += b;
        remote = { ...remote, ...JSON.parse(payload) };
      }
      if (req.method === "DELETE") {
        sourcePresentAtDelete = fs.existsSync(input);
        const old = remote;
        remote = null;
        return reply(old);
      }
      return reply(remote);
    }
    if (r === "/api/upload/partial" || r === "/api/upload") {
      const chunks = [];
      for await (const b of req) chunks.push(b);
      const data = Buffer.concat(chunks),
        sep = data.indexOf(Buffer.from("\r\n\r\n"));
      const boundary = req.headers["content-type"].match(/boundary=(.+)$/)[1];
      const raw = data.subarray(sep + 4, data.lastIndexOf(Buffer.from("\r\n--" + boundary)));
      requestCount++;
      if (r.endsWith("partial")) {
        if (!retry) {
          retry = true;
          return reply({}, 429);
        }
        if (!req.headers["x-zipline-p-token"]) {
          uploads = [];
          partNo = 0;
        }
        if (partNo && req.headers["x-zipline-p-token"] !== "token-" + partNo) return reply({}, 400);
        const n = uploads.reduce((a, f) => a + f.length, 0);
        if (
          req.headers["content-range"] !==
          "bytes " + n + "-" + (n + raw.length - 1) + "/" + fs.statSync(input).size
        )
          return reply({}, 400);
        uploads.push(raw);
        partNo++;
        if (req.headers["x-zipline-p-lastchunk"] !== "true")
          return reply({ files: [], partialToken: "token-" + partNo });
      } else {
        uploads = [raw];
        remote = {
          id: "short-id",
          originalName: "Short.mp4",
          name: "short.mp4",
          url: "/u/short.mp4",
          type: "video/mp4",
          size: raw.length,
          createdAt: new Date().toISOString(),
          views: 0,
          favorite: false,
        };
        return reply({ files: [remote] });
      }
      remote = {
        id: "file-id",
        originalName: "Tracks.mkv",
        name: "test.mkv",
        thumbnail: { path: "test-cover" },
        url: "/u/test.mkv",
        type: "video/x-matroska",
        size: Buffer.concat(uploads).length,
        createdAt: new Date().toISOString(),
        views: 7,
        favorite: false,
      };
      return reply({ files: [{ ...remote, pending: true }] });
    }
    return reply({}, 404);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return "http://127.0.0.1:" + server.address().port;
}
async function start() {
  const host = await fixture();
  browser = await chromium.launch({
    executablePath: process.env.CHROMIUM || "/usr/bin/chromium",
    headless: true,
    args: ["--disable-dev-shm-usage", "--no-sandbox"],
  });
  client = await browser.newPage({ viewport: { width: 1360, height: 850 } });
  client.setDefaultTimeout(18000);
  client.on("pageerror", (e) => {
    errors.push(e.message);
    console.error("UI error", e.message);
  });
  client.on("console", (m) => {
    if (m.type() === "error") console.log(m.text().slice(0, 200));
  });
  await client.route("**/*", async (r) => {
    const url = new URL(r.request().url()),
      p = url.pathname;
    if (url.hostname !== "zipline.localhost") return r.abort();
    if (p === "/media/cover/r-file-id") {
      coverRequests++;
      return r.fulfill({ contentType: "image/png", headers: { "cache-control": "no-store" },
        path: path.resolve(ui, "../resources/mark.png") });
    }
    if (p.startsWith("/media/")) {
      const data = await send("serve", { path: p, range: r.request().headers().range });
      if (!data.data) return r.fulfill({ status: 404, body: "" });
      return r.fulfill({
        status: data.data.status,
        headers: Object.fromEntries(data.data.headers),
        body: Buffer.from(data.data.base64, "base64"),
      });
    }
    const f = p === "/mark.svg" ? path.resolve(ui, "../resources/mark.svg") : path.join(ui, p === "/" ? "index.html" : p);
    return r.fulfill({ contentType: mime[path.extname(f)], body: fs.readFileSync(f) });
  });
  let captureRequests = null, replayErrorShown = null, deletePlan;
  const deleteRequests = [];
  await client.exposeFunction("relay", async (msg) => {
    const a = JSON.parse(msg);
    if (a.op === "startReplayShortcut" && replayErrorShown !== null)
      return {id:a.id, error:"No game window found. Go to Capture to select a window or add a game.",
        replayError:"Replay didn't start", notified: replayErrorShown};
    if (a.op === "sources") return { id: a.id, data: [
      { id: "hwnd:1", name: "Synthetic Game", width: 1280, height: 720, kind: "Window" },
      { id: "hmonitor:2", name: "Display 2", width: 1920, height: 1080, kind: "Display" },
    ] };
    if (a.op === "audioDevices") return { id: a.id, data: { inputs: ["Test mic"], outputs: ["Test speakers"] } };
    if (captureRequests && ["bookmark", "replay"].includes(a.op)) {
      captureRequests.push(a.op);
      return { id: a.id, data: { added: true } };
    }
    if (["prepareDelete", "cancelDelete", "deleteVideo"].includes(a.op) ||
        (a.op === "change" && a.value.op === "delete"))
      deleteRequests.push([a.op, a.value]);
    const r = await send(a.op, a.value);
    if (a.op === "prepareDelete") deletePlan = r.data;
    return { ...r, id: a.id };
  });
  await client.addInitScript(() => {
    // Hold the initial model reply just as the installed app does during a check.
    let first = true;
    window.chrome.webview = {
      postMessage: (s) => {
        const send = () => window.relay(s).then((v) => window.receiveZipline("reply", v));
        if (first && JSON.parse(s).op === "model") {
          first = false;
          window.completeCheck = send;
          window.receiveZipline("startupProgress", { phase: "check" });
          return;
        }
        return send();
      },
    };
    Object.defineProperty(window, "ipc", {
      value: Object.freeze({ postMessage: (s) => window.chrome.webview.postMessage(s) }),
    });
  });
  await client.goto("http://zipline.localhost/");
  const page = client;
  const $ = (s) => page.locator(s);
  const progress = $("#startupUpdate:modal");
  await progress.waitFor();
  assert.match(await progress.innerText(), /Checking for updates/);
  assert.equal(await progress.locator("button, a").count(), 0);
  await page.evaluate(() => window.receiveZipline("startupProgress", {
    phase: "download", version: "1.2.3", percent: 64,
  }));
  assert.match(await progress.innerText(), /1\.2\.3.*64%/);
  assert.equal(await progress.locator("button, a").count(), 0);
  await page.keyboard.press("Escape");
  assert(await progress.isVisible(), "A pending download keeps the startup screen open");
  await page.evaluate(() => window.completeCheck());
  await $("#startupUpdate").waitFor({ state: "detached" });
  const button = (act, root = "") => $(root + ' [data-act="' + act + '"]').first();
  const snap = async (n) => {
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(140);
    await page.screenshot({ path: path.join(root, n + ".png") });
  };
  const small = async () => page.setViewportSize({ width: 980, height: 645 });
  const large = async () => page.setViewportSize({ width: 1360, height: 850 });
  const nav = async (k) => await $('[data-act="nav"][data-id="' + k + '"]').click();
  const gameOption = (name) => $('#gameMenu [data-act="gameFilter"][data-id="' + name + '"]');
  const cardIds = () => $(".mediaGrid .card").evaluateAll((cards) => cards.map((c) => c.dataset.file));
  const clearGame = async () => {
    await button("games").click();
    assert.equal(await gameOption("").locator(".truncate").innerText(), "All games");
    await gameOption("").click();
    assert.equal((await button("games").innerText()).trim(), "Games");
  };
  const expandAdvanced = async (id, controls) => {
    const details = $("details#" + id);
    const summary = details.locator(":scope > summary");
    await summary.waitFor({ state: "visible" });
    assert.equal((await summary.innerText()).trim(), "Advanced settings");
    assert.equal(await details.evaluate((el) => el.open), false, id + " must start collapsed");
    for (const selector of controls) {
      const control = details.locator(selector);
      assert.equal(await control.count(), 1, selector + " belongs in " + id);
      assert.equal(await control.isVisible(), false, selector + " must start hidden");
    }
    await summary.click();
    assert.equal(await details.evaluate((el) => el.open), true);
    for (const selector of controls) {
      const control = details.locator(selector);
      await control.waitFor({ state: "visible" });
      assert(
        await control.evaluate((el) => el.labels?.[0]?.innerText.trim()),
        selector + " needs a label",
      );
    }
  };
  const expectNoOverflow = async () =>
    assert.equal(
      await page.evaluate(
        () =>
          document.documentElement.scrollWidth <= innerWidth + 1 &&
          document.querySelector("#page").scrollWidth <=
            document.querySelector("#page").clientWidth + 1,
      ),
      true,
      "Page must not overflow horizontally",
    );
  const expectWithinViewport = async (selector, height) => {
    const box = await $(selector).boundingBox();
    const viewport = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
    assert(box, selector + " must have a layout box");
    assert(
      box.x >= -1 && box.x + box.width <= viewport.width + 1,
      selector + " must stay within viewport width",
    );
    assert(
      box.y >= -1 && box.y + box.height <= (height ?? viewport.height) + 1,
      selector + " must stay within viewport height",
    );
  };
  const checkEmptyLibrary = async () => {
    await $(".libraryStart").waitFor({ state: "visible" });
    assert.equal(await $(".hero").count(), 0);
    assert.equal(await $(".quick").count(), 0);
    const primary = $('.libraryStart [data-act="import"].primary');
    await primary.waitFor({ state: "visible" });
    for (const act of ["import", "watch", "paste", "compressPick"]) {
      const control = $('.libraryStart [data-act="' + act + '"]');
      await control.waitFor({ state: "visible" });
      assert.equal(await control.evaluate((el) => el.tagName), "BUTTON");
      assert(
        (await control.getAttribute("aria-label")) || (await control.innerText()).trim(),
        act + " must have an accessible name",
      );
    }
    assert.equal(await $("#add").count(), 0, "Empty library must not render #add");
    await $('header [data-act="record"]').waitFor({ state: "visible" });
    assert.equal(await $('header [data-act="record"]:visible').count(), 1);
    await expectWithinViewport('header [data-act="record"]');
    assert.equal(await $('.libraryStart [data-act="import"].primary').count(), 1);
    await $('#page .toolbar [data-act="layout"][data-id="grid"]').waitFor({ state: "visible" });
    await $('#page .toolbar [data-act="layout"][data-id="list"]').waitFor({ state: "visible" });
    assert.equal(await $("#pageLabel").evaluate((el) => el.textContent.trim()), "");
    assert.equal(await $("#pageLabel").isVisible(), false, "Empty library must have one main h1");
    assert.equal(await $("#page h1:visible").count(), 1);
    await expectWithinViewport(".libraryStart .primary[data-act='import']");
    await expectNoOverflow();
  };
  const checkEditorControls = async () => {
    for (const selector of [
      "#player",
      "#viewer",
      "#frames",
      "#selection",
      "#playhead",
      "#inRange",
      "#outRange",
      "#trimIn",
      "#trimOut",
      ".modalFoot",
    ])
      await $(selector).waitFor({ state: "visible" });
    assert.equal(await $("#mode, #preset, #cloudDetails").count(), 0);
    assert.equal(await $(".editGrid > *").count(), 1);
    assert.equal(await $(".editGrid").evaluate((el) =>
      getComputedStyle(el).gridTemplateColumns.split(" ").length), 1);
    assert.equal(await $("#editorAdvanced").evaluate((el) => el.open), false);
    for (const selector of ["#trimIn", "#trimOut", "#audio1", "#audio2", "#markIn", "#markOut"])
      assert(await $(selector).isEnabled(), selector + " must start enabled");
    for (const selector of [
      "#inRange", "#outRange", ".track[role=slider]", "#volume1", "#volume2",
    ]) {
      const range = $(selector);
      assert((await range.getAttribute("aria-label"))?.trim(), selector + " needs an accessible name");
      assert(await range.isVisible() && await range.isEnabled(), selector + " must be usable");
      await range.focus();
      assert.equal(await range.evaluate((el) => el === document.activeElement), true);
    }
  };
  const setGain = async (index, percent) => {
    const control = $("#volume" + index);
    await control.fill(String(percent));
    assert.equal(await control.inputValue(), String(percent));
    assert.equal(await control.getAttribute("aria-valuetext"), percent + "%");
    assert.equal(await $("#level" + index).textContent(), percent + "%");
  };
  const checkTimeline = async () => {
    const track = $(".track[role=slider]");
    const { width, height } = await track.boundingBox();
    const midpoint = Number(await track.getAttribute("aria-valuemax")) / 2;
    const trim = () => page.evaluate(() => [
      document.querySelector("#trimIn").value, document.querySelector("#trimOut").value,
    ]);
    const initial = await trim();
    await track.click({ position: { x: width / 2, y: height / 2 } });
    await page.waitForFunction((t) => {
      const viewer = document.querySelector("#viewer");
      return !viewer.paused && !viewer.seeking && viewer.currentTime > t + 0.05 &&
        viewer.currentTime < t + 1 && Math.abs(+document.querySelector(".track[role=slider]")
          .getAttribute("aria-valuenow") - t) < 1;
    }, midpoint);
    await $("#viewer").evaluate((el) => el.pause());
    assert.deepEqual(await trim(), initial, "Seeking must leave the trim handles in place");
  };
  const checkPopulatedLibrary = async () => {
    await $(".mediaGrid.grid").waitFor({ state: "visible" });
    const add = $('#page .pageTop.libraryHead #add[data-act="import"]');
    await add.waitFor({ state: "visible" });
    await expectWithinViewport("#page .pageTop.libraryHead #add");
    assert.equal(await $("header #add").count(), 0, "#add must move out of the header");
    const rail = $('[data-act="rail"]');
    await rail.waitFor({ state: "visible" });
    await rail.click();
    await page.waitForFunction(() => document.body.classList.contains("railSmall"));
    assert.equal(await page.evaluate(() => document.body.classList.contains("railSmall")), true);
    await expectNoOverflow();
    await rail.click();
    await page.waitForFunction(() => !document.body.classList.contains("railSmall"));
    assert.equal(await page.evaluate(() => document.body.classList.contains("railSmall")), false);
    await expectNoOverflow();
    const scope = (id) => $('#page [data-act="scope"][data-id="' + id + '"]');
    const filter = (id) => $('#page [data-act="filter"][data-id="' + id + '"]');
    await scope("shared").click();
    await $(".empty").waitFor({ state: "visible" });
    await scope("local").click();
    await $(".card[data-file]").first().waitFor();
    await scope("all").click();
    await $(".card[data-file]").first().waitFor();
    await filter("audio").click();
    await $(".empty").waitFor({ state: "visible" });
    await $('#page [data-act="reset"]').click();
    await $(".card[data-file]").first().waitFor();
    await filter("video").click();
    await $(".card[data-file]").first().waitFor();
    await filter("all").click();
    await $(".card[data-file]").first().waitFor();
    await $("#page #sort").waitFor({ state: "visible" });
    await $("#page #sort").selectOption("name");
    await $(".card[data-file]").first().waitFor();
    await $("#page #sort").selectOption("new");
    await $(".card[data-file]").first().waitFor();
    await $('#page [data-act="layout"][data-id="list"]').click();
    await $(".mediaGrid.list .card").first().waitFor();
    await $('#page [data-act="layout"][data-id="grid"]').click();
    await $(".mediaGrid.grid .card").first().waitFor();
    await expectNoOverflow();
  };
  const checkGrid = async (width, height, columns) => {
    await page.setViewportSize({ width, height });
    const grid = $(".mediaGrid.grid");
    await grid.waitFor({ state: "visible" });
    const metrics = await grid.evaluate((el) => ({
      tracks: getComputedStyle(el).gridTemplateColumns.split(" ").filter(Boolean).length,
      width: el.getBoundingClientRect().width,
      cardWidth: el.querySelector(".card").getBoundingClientRect().width,
      posterRatio:
        el.querySelector(".poster").getBoundingClientRect().width /
        el.querySelector(".poster").getBoundingClientRect().height,
    }));
    assert.equal(metrics.tracks, columns, width + "px grid column count");
    assert(metrics.cardWidth < metrics.width * 0.5, "Cards must not stretch full grid width");
    assert(Math.abs(metrics.posterRatio - 16 / 9) < 0.02, "Poster must remain 16:9");
    await expectNoOverflow();
  };
  await checkEmptyLibrary();
  await snap("start");
  await small();
  await checkEmptyLibrary();
  await snap("start-small");
  await page.setViewportSize({ width: 920, height: 620 });
  await checkEmptyLibrary();
  await large();
  if (process.env.EDITOR_SHOT) {
    const checkEditorTracks = async () => {
      for (const selector of ["#player", "#audio1", "#audio2"])
        await $(selector).waitFor({ state: "visible" });
      for (const selector of ["#audio1", "#audio2"])
        assert.equal(await $(selector).isEnabled(), true, selector + " must be enabled");
      const main = $(".editMain");
      const mainBox = await main.boundingBox();
      assert(mainBox, ".editMain must have a layout box");
      assert.equal(await main.evaluate((el) => el.scrollTop), 0, ".editMain must not be scrolled");
      for (const selector of ["#player", "#audio1", "#audio2"]) {
        const box = await $(selector).boundingBox();
        assert(box, selector + " must have a layout box");
        assert(
          box.y >= mainBox.y - 1 && box.y + box.height <= mainBox.y + mainBox.height + 1,
          selector + " must be visible within .editMain without scrolling",
        );
      }
    };
    const file = path.resolve(process.env.EDITOR_SHOT);
    await result("addFixture", [file]);
    await page.waitForFunction(() => S.library.length > 0);
    await page.setViewportSize({ width: 1420, height: 960 });
    await $(".duration:visible").first().waitFor();
    await page.getByText(path.basename(file), { exact: true }).first().click();
    await page.waitForFunction(() => document.querySelector("#viewer")?.readyState >= 2);
    await checkEditorTracks();
    const initialPlayer = await $("#player").boundingBox();
    assert(initialPlayer.height >= 395, "Player must remain at least 395px tall at 1420x960");
    await checkEditorControls();
    await $("#trimIn").fill("1.25");
    await $("#trimIn").blur();
    await $("#trimOut").fill("7.25");
    await $("#trimOut").blur();
    await $("#audio2").uncheck();
    await page.evaluate(() => (document.querySelector("#viewer").currentTime = 3.1));
    await page.mouse.move(20, 25);
    await page.waitForTimeout(1750);
    await snap("clip");
    await page.evaluate(() => {
      document.querySelector("#modal").scrollTop = 0;
      document.querySelector(".editMain").scrollTop = 0;
    });
    const playerTop = (await $("#player").boundingBox()).y;
    await button("preview").click();
    await page.waitForFunction(
      () =>
        document.querySelector("#viewer")?.currentSrc.includes("/media/preview/") &&
        document.querySelector("#viewer")?.currentTime > 0.25,
      {},
      { timeout: 65000 },
    );
    await page.evaluate(() => {
      const v = document.querySelector("#viewer");
      v.pause();
      v.currentTime = 2.1;
    });
    await page.waitForFunction(
      () =>
        document.querySelector("#viewer").readyState >= 2 &&
        !document.querySelector("#viewer").seeking,
    );
    await page.mouse.move(20, 25);
    await page.waitForTimeout(550);
    await $("#compare").waitFor({ state: "visible" });
    assert.match(await $("#compare").innerText(), /Before/);
    assert.match(await $("#compare").innerText(), /After/);
    assert(Math.abs((await $("#player").boundingBox()).y - playerTop) <= 2,
      "Showing Before/After must not vertically displace the player");
    const beforeBox = await $("#player").boundingBox();
    await snap("clip-after");
    const afterBox = await $("#player").boundingBox();
    assert(Math.abs(afterBox.y - beforeBox.y) <= 2, "Screenshot must not move the player vertically");
    assert(
      Math.abs(afterBox.height - beforeBox.height) <= 2,
      "Screenshot must not resize the player",
    );
    await page.setViewportSize({ width: 920, height: 620 });
    await checkEditorTracks();
    const compactPlayer = await $("#player").boundingBox();
    assert(compactPlayer.height >= 225, "Player must remain at least 225px tall at 920x620");
    await checkEditorControls();
    await expectWithinViewport(".modalFoot", 620);
    await expectWithinViewport('.modalFoot [data-act="export"]', 620);
    await expectWithinViewport(".modalFoot .primary", 620);
    await small();
    const smallPlayer = await $("#player").boundingBox();
    assert(smallPlayer.height >= 225, "Player must remain at least 225px tall at 980x645");
    await expectWithinViewport(".modalFoot", 645);
    await expectWithinViewport('.modalFoot [data-act="export"]', 645);
    await expectWithinViewport(".modalFoot .primary", 645);
    await snap("clip-sm");
    await large();
    await checkEditorTracks();
    assert(
      (await $("#player").boundingBox()).height >= 350,
      "Player must remain at least 350px tall at 1360x850",
    );
    await expectWithinViewport(".modalFoot", 850);
    await expectWithinViewport('.modalFoot [data-act="export"]', 850);
    await expectWithinViewport(".modalFoot .primary", 850);
    await page.keyboard.press("Escape");
    await $("#modal").waitFor({ state: "hidden" });
    await page.waitForFunction(() => !document.querySelector("#modal").open);
    await nav("library");
    await $(".card[data-file]").first().waitFor();
    await checkGrid(920, 620, 2);
    await checkGrid(1360, 850, 3);
    await checkGrid(1920, 1080, 4);
    await large();
    await checkPopulatedLibrary();
    assert.deepEqual(errors, []);
    console.log("PASS | Original racing footage, trim and render");
    return;
  }
  await button("compressPick").click();
  await $("#target").waitFor();
  await page.waitForFunction(() => document.querySelector("#viewer")?.readyState >= 2);
  await checkEditorControls();
  await snap("editor");
  await checkTimeline();
  await page.evaluate(() => document.activeElement?.blur());
  assert.equal(
    await page.evaluate(() =>
      ["INPUT", "SELECT", "TEXTAREA"].includes(document.activeElement?.tagName),
    ),
    false,
    "Trim shortcuts must not start from a form control",
  );
  await page.evaluate(() => (document.querySelector("#viewer").currentTime = 2.5));
  await page.waitForFunction(() => {
    const viewer = document.querySelector("#viewer");
    return viewer && !viewer.seeking && viewer.readyState >= 2;
  });
  await page.keyboard.press("i");
  assert(Math.abs(Number(await $("#trimIn").inputValue()) - 2.5) < 0.05);
  await page.evaluate(() => (document.querySelector("#viewer").currentTime = 8.5));
  await page.waitForFunction(() => {
    const viewer = document.querySelector("#viewer");
    return viewer && !viewer.seeking && viewer.readyState >= 2;
  });
  await page.keyboard.press("o");
  assert(Math.abs(Number(await $("#trimOut").inputValue()) - 8.5) < 0.05);
  await button("resetTrim", "#modal").click();
  assert.equal(Number(await $("#trimIn").inputValue()), 0);
  await setGain(1, 75);
  await setGain(2, 60);
  await $("#target").fill("1");
  await $("#trimIn").fill("1");
  await $("#trimIn").blur();
  await $("#trimOut").fill("10");
  await $("#trimOut").blur();
  await $("#audio1").uncheck();
  await page.setViewportSize({ width: 920, height: 620 });
  await checkEditorControls();
  await expectWithinViewport(".modalFoot", 620);
  await expectWithinViewport('.modalFoot [data-act="export"]', 620);
  await expectWithinViewport(".modalFoot .primary", 620);
  await small();
  await snap("editor-small");
  await large();
  await page.evaluate(() => {
    document.querySelector("#modal").scrollTop = 0;
    document.querySelector(".editMain").scrollTop = 0;
  });
  const playerTop = (await $("#player").boundingBox()).y;
  await button("preview").click();
  await page.waitForFunction(
    () => document.querySelector("#previewStatus")?.textContent.includes("Preview ready"),
    {},
    { timeout: 65000 },
  );
  await page.waitForFunction(
    () =>
      document.querySelector("#viewer")?.currentSrc.includes("/media/preview/") &&
      document.querySelector("#viewer")?.currentTime > 0.18,
  );
  await page.evaluate(() => document.querySelector("#viewer").pause());
  await $("#compare").waitFor({ state: "visible" });
  assert.match(await $("#compare").innerText(), /Before/);
  assert.match(await $("#compare").innerText(), /After/);
  assert(Math.abs((await $("#player").boundingBox()).y - playerTop) <= 2,
    "Showing Before/After must not vertically displace the player");
  await snap("compare");
  const preview = await page.evaluate(() => edit.sample.key);
  const sampleBytes = fs.readFileSync(
    path.join(run, "data", "media-cache", "preview-" + preview + ".mp4"),
  );
  await $('[data-act="compare"][data-id="before"]').click();
  await page.waitForFunction(
    () =>
      document.querySelector("#viewer")?.readyState >= 2 &&
      document.querySelector("#viewer")?.currentSrc.includes("/media/local/"),
  );
  await $('[data-act="compare"][data-id="after"]').click();
  await page.waitForFunction(
    () =>
      document.querySelector("#viewer")?.readyState >= 2 &&
      document.querySelector("#viewer")?.currentSrc.includes("/media/preview/"),
  );
  await button("export").click();
  await button("showJob").waitFor({ timeout: 30000 });
  await snap("transfers");
  const workspace = $('#nav button[data-id="cloud"]');
  await workspace.hover();
  await workspace.focus();
  await page.waitForTimeout(250);
  const stable = await workspace.evaluate(async (button) => {
    const original = S.jobs, color = getComputedStyle(button).backgroundColor;
    const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
    const checks = [];
    try {
      for (const percent of [1, 25, 82]) {
        window.receiveZipline("jobs", [{ id: "progress", name: "Test", created: Date.now(),
          stage: "Uploading", size: 1234, percent }, ...original]);
        await frame();
        checks.push(button.isConnected && button.matches(":hover") && button === document.activeElement &&
          getComputedStyle(button).backgroundColor === color &&
          document.querySelector(".transfer .progress span")?.style.width === percent + "%");
      }
    } finally {
      window.receiveZipline("jobs", original);
    }
    return checks;
  });
  assert.deepEqual(stable, [true, true, true], "Progress must leave the sidebar mounted");
  const exp = fs.readdirSync(path.join(run, "videos", "Exports"))[0];
  assert(exp.endsWith(".mp4"));
  const out = path.join(run, "videos", "Exports", exp),
    meta = JSON.parse(
      execFileSync("ffprobe", ["-v", "error", "-show_format", "-show_streams", "-of", "json", out]),
    );
  assert(sampleBytes.equals(fs.readFileSync(out)), "Export must reuse the preview exactly");
  assert(meta.format.size <= 1048576);
  assert(Math.abs(+meta.format.duration - 9) < 0.1);
  assert.equal(meta.streams.length, 2);
  console.log("Trim and export passed", meta.format.duration, meta.format.size);
  await nav("library");
  await $(".card[data-file]").first().waitFor();
  await $(".duration:visible").first().waitFor();
  await checkGrid(920, 620, 2);
  await checkGrid(1360, 850, 3);
  await checkGrid(1920, 1080, 4);
  await large();
  await checkPopulatedLibrary();
  const poster = $(".mediaGrid.grid .card[data-file] button.poster[data-act='open']").first();
  await poster.waitFor({ state: "visible" });
  const posterId = await poster.getAttribute("data-id");
  assert(posterId, "Local poster must expose its file id");
  assert.equal(await $('.mediaGrid.grid .card [data-act="edit"]').count(), 0);
  assert.equal(await poster.locator(".overType").count(), 1);
  assert.equal(await poster.locator("xpath=..").locator(".name").count(), 1);
  assert.equal(await poster.locator("xpath=..").locator(".duration").count(), 1);
  await poster.focus();
  await page.keyboard.press("Enter");
  await $('#modal[open] #player').waitFor({ state: "visible" });
  await $('#modal[open] .track[role=slider]').waitFor({ state: "visible" });
  assert.equal(await $("#target").count(), 0, "Opening a clip must not impose a size target");
  assert.equal(
    await page.evaluate(() => document.querySelector("#modal").contains(document.activeElement)),
    true,
    "Opening a poster must move focus into the modal",
  );
  // The generated recording and its export are the only two items in this Library.
  const secondId = await $(".mediaGrid .card[data-file]").nth(1).getAttribute("data-file");
  assert(secondId && secondId !== posterId);
  const prev = button("viewer-prev", "#player");
  const next = button("viewer-next", "#player");
  const waitForClip = async (id) => page.waitForFunction(
    (key) => edit?.f.id === key && document.querySelector("#player .viewer-nav"), id,
  );
  assert(await prev.isDisabled(), "First clip cannot go back");
  assert(await next.isEnabled());
  await next.click();
  await waitForClip(secondId);
  assert(await next.isDisabled(), "Last clip cannot advance");
  assert(await prev.isEnabled());
  await $(".track[role=slider]").press("ArrowLeft");
  assert.equal(await page.evaluate(() => edit?.f.id), secondId, "Timeline arrows must stay in the clip");
  await prev.press("ArrowLeft");
  await waitForClip(posterId);
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("#modal").open);
  await page.waitForFunction(
    (id) =>
      document.activeElement?.classList.contains("poster") &&
      document.activeElement?.dataset.act === "open" &&
      document.activeElement?.dataset.id === id,
    posterId,
  );
  assert.deepEqual(
    await page.evaluate(() => ({
      id: document.activeElement?.dataset?.id,
      act: document.activeElement?.dataset?.act,
      poster: document.activeElement?.classList.contains("poster"),
    })),
    { id: posterId, act: "open", poster: true },
    "Escape must restore focus to the same poster",
  );
  await $(".poster").first().hover();
  await $(".poster video.visible").first().waitFor();
  await $("#query").hover();
  assert.equal(await $(".poster video").count(), 0);
  await button("fav").click();
  await nav("favorites");
  await $(".card").first().waitFor();
  await nav("library");
  await $("#query").fill("nonesuch");
  await $(".empty").waitFor();
  await button("reset", "#page").click();
  await $('#page [data-act="layout"][data-id="list"]').click();
  await $(".mediaGrid.list .card").first().waitFor();
  assert.equal(await $('.mediaGrid.list .card [data-act="edit"]').count(), 0);
  await $('.mediaGrid.list .card[data-file="' + posterId + '"] .poster').click();
  await $('#modal[open] #trimIn').waitFor({ state: "visible" });
  await page.keyboard.press("Escape");
  await $("#modal").waitFor({ state: "hidden" });
  await $('#page [data-act="layout"][data-id="grid"]').click();
  await nav("capture");
  await $("#autoReplayEnabled").waitFor({ state: "visible" });
  assert.equal(await $("#autoReplayEnabled").isChecked(), false, "Automatic replay is opt-in");
  for (const mode of ["game", "desktop"]) {
    const option = $('#autoReplayMode option[value="' + mode + '"]');
    assert.match(await option.innerText(), new RegExp(mode, "i"));
  }
  assert.match(await $("button#addAutoGame").textContent(), /add/i);
  await snap("capture");
  // A replay launched from Capture can fail before there's a game. Windows
  // reports whether its click-through banner was actually presented.
  const startReplay = $('#page [data-act="startReplay"]');
  const clearFeedback = () => page.evaluate(() => document.querySelector("#toasts").replaceChildren());
  await clearFeedback();
  replayErrorShown = true;
  await startReplay.click();
  await $("#toasts .noticeReader").filter({ hasText: "No game window found" }).waitFor({ state: "attached" });
  assert.equal(await $("#toasts .toast").count(), 0, "One visual confirmation per action");
  replayErrorShown = false;
  await startReplay.focus();
  await page.keyboard.press("Enter");
  const noGame = $("#toasts .toast.game");
  await noGame.waitFor();
  assert.match(await noGame.innerText(), /No game found[\s\S]*Capture/);
  assert(await startReplay.evaluate(el => document.activeElement === el));
  const firstNotice = await noGame.elementHandle();
  await startReplay.click();
  await page.waitForFunction(() => !capBusy);
  assert.equal(await noGame.count(), 1);
  assert(await firstNotice.evaluate(el => el.isConnected), "Repeated errors keep the same banner");
  await firstNotice.dispose();
  await page.emulateMedia({ reducedMotion: "reduce" });
  await clearFeedback();
  await page.evaluate(() => window.receiveZipline("replayFeedback", false));
  const savedNotice = $("#toasts .toast.saved");
  await savedNotice.waitFor();
  assert.match(await savedNotice.innerText(), /Replay saved/);
  assert.equal(await savedNotice.evaluate(el => el.getAnimations({subtree:true}).length), 0);
  const position = await savedNotice.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return { top: rect.top, offset: rect.left + rect.width / 2 - innerWidth / 2, events: getComputedStyle(el).pointerEvents };
  });
  assert.equal(position.top, 16);
  assert(Math.abs(position.offset) < 1, "Saved message is centered");
  assert.equal(position.events, "none", "Controls remain usable behind the banner");
  await clearFeedback();
  replayErrorShown = null;
  await page.emulateMedia({ reducedMotion: "no-preference" });

  await expandAdvanced("captureAdvanced", ["#cap_mbps", "#capEnc"]);
  const gameOnly = $("#cap_gameOnly");
  assert(await gameOnly.isHidden(), "Manual controls start collapsed");
  await $("#manualCapture > summary").click();
  await gameOnly.waitFor({ state: "visible" });
  assert(await gameOnly.isDisabled(), "Game audio requires a window");
  await $("#source").selectOption("hwnd:1");
  assert.equal(await gameOnly.isEnabled(), true);
  await gameOnly.check();
  assert.equal(await gameOnly.isChecked(), true);
  await gameOnly.uncheck();
  assert.equal(await gameOnly.isChecked(), false);
  await $("#source").selectOption("hmonitor:2");
  assert(await gameOnly.isDisabled());
  assert.equal(await $("#offerReplay,#profile,#game,#match").count(), 0);
  await $("#autoReplayMode").selectOption("desktop");
  assert.match(await $("#autoPrivacy").innerText(), /whole display/);
  await $("#autoReplayMode").selectOption("game");
  assert.match(await $("#autoPrivacy").innerText(), /only the game window/);
  await page.evaluate(() =>
    window.receiveZipline("capture", {
      started: Date.now() - 5000,
      replay: false,
      name: "Synthetic Game",
      encoder: "libx264",
      bookmarks: [1.5],
      bufferSeconds: 30,
      config: {
        source: "hwnd:1",
        sourceName: "Synthetic Game",
        game: "Test",
        fps: 60,
        height: 1080,
        mbps: 14,
        seconds: 30,
        system: true,
        gameOnly: true,
        mic: false,
        cursor: true,
        encoder: "libx264",
        replay: false,
      },
    }),
  );
  // Only stub capture commands while the synthetic session is active.
  captureRequests = [];
  const liveControls = ["#page .primary", "header .recControls button", "#foot .railReplay"];
  for (const selector of liveControls)
    await $(selector + '[data-act="bookmark"]').waitFor({ state: "visible" });
  const bookmark = $('#page .primary[data-act="bookmark"]');
  assert.match(await bookmark.innerText(), /Add bookmark/i);
  assert.equal(await $('[data-act^="replay"]').count(), 0);
  assert.doesNotMatch(await $(".captureLive").innerText(), /(?:Share|Save) last \d+s/i);
  // A stale shortcut must also be rejected, even though its button is gone.
  await page.evaluate(async () => {
    for (const key of ["replay", "replay15", "replay30", "replay60"]) await action(key, "");
  });
  assert.deepEqual(captureRequests, []);
  await bookmark.click();
  await page.waitForFunction(() => !bookmarkBusy);
  assert.deepEqual(captureRequests, ["bookmark"]);
  await page.evaluate(() =>
    window.receiveZipline("capture", {
      ...capture,
      replay: true,
      buffer: "memory",
      pipeline: "d3d11",
      bookmarks: [],
      config: { ...capture.config, replay: true },
    }),
  );
  for (const selector of liveControls)
    await $(selector + '[data-act="replay"]').waitFor({ state: "visible" });
  assert.equal(await $('[data-act="bookmark"]').count(), 0);
  assert.match(await $('header [data-act="replay"]').innerText(), /Share last 30s/);
  assert.match(await $("#liveAdvanced").textContent(), /Replay buffer\s*RAM · 30s/);
  assert.match(await $("#liveAdvanced").textContent(), /Frame conversion\s*GPU/);
  const restoredReplay = await page.evaluate(() => {
    const original = S.jobs;
    const running = recordTimer !== null;
    window.receiveZipline("hidden", null);
    const paused = recordTimer === null;
    for (let i = 0; i < 80; ++i) {
      window.receiveZipline("jobs", [{id: "test", name: "Synthetic clip", stage:"Uploading", progress: i}]);
    }
    const unchanged = S.jobs === original;
    window.receiveZipline("shown", null);
    const latest = S.jobs[0]?.progress;
    window.receiveZipline("jobs", original);
    return {running, paused, unchanged, latest, resumed:recordTimer !== null};
  });
  assert.deepEqual(restoredReplay, {running:true, paused:true, unchanged:true, latest:79, resumed:true});
  await page.evaluate(() => action("bookmark", ""));
  await $('#page .primary[data-act="replay"]').click();
  await page.waitForFunction(() => !replayBusy);
  assert.deepEqual(captureRequests, ["bookmark", "replay"]);
  await page.evaluate(() => window.receiveZipline("replayFeedback", true));
  assert.equal(await $("#toasts .toast.pending,#toasts .toast.saved").count(), 0);
  assert.match(await $("#toasts .noticeReader").last().innerText(), /Replay saved/);
  captureRequests = null;
  for (const root of ["header", "#page"]) {
    const stop = button("stopCapture", root);
    await stop.waitFor({ state: "visible" });
    assert.match((await stop.innerText()).trim(), /^Stop replay\b/);
    assert.doesNotMatch(await $(root).innerHTML(), /disarm/i);
  }
  await page.evaluate(() => window.receiveZipline("capture", null));
  await $("#captureAdvanced > summary").waitFor({ state: "visible" });
  assert.equal(await page.evaluate(() => capture === null && recordTimer === null), true);
  await page.evaluate(() =>
    window.receiveZipline("replayOffer", {
      source: "hwnd:1",
      sourceName: "Synthetic Game",
      profile: "Test racing",
    }),
  );
  const reviewReplay = $('[data-act="reviewReplay"]');
  const dismissReplay = $('[data-act="dismissReplay"]');
  await reviewReplay.waitFor({ state: "visible" });
  await dismissReplay.waitFor({ state: "visible" });
  assert.equal(await page.evaluate(() => capture === null), true);
  await dismissReplay.click();
  await reviewReplay.waitFor({ state: "hidden" });
  assert.equal(await page.evaluate(() => capture === null), true);
  assert.equal(await $('[data-act="saveProfile"]').count(), 0);
  await nav("settings");
  await snap("settings");
  await $('[data-act="section"][data-id="system"]').click();
  assert.equal(await $("#autoUpdate").count(), 0, "Portable builds cannot enable updates");
  assert.match(await $(".aboutRow").innerText(), /Portable/);
  await page.evaluate(() => {
    S.installedBuild = true;
    settings();
    window.receiveZipline("updateStatus", "Test update ready");
  });
  assert(await $("#autoUpdate").isChecked(), "Installed builds default to automatic updates");
  assert.equal(await $("#updateStatus").innerText(), "Test update ready");
  await $("#autoUpdate").uncheck();
  await button("saveSettings").click();
  await page.waitForFunction(() => S.settings.autoUpdate === false);
  assert.equal(await $("#autoUpdate").count(), 0, "The portable bridge still reports its actual edition");
  assert(await $("#replaySound").isChecked(), "Replay sound defaults to on");
  await $("#replaySound").uncheck();
  await button("saveSettings").click();
  await page.waitForFunction(() => S.settings.replaySound === false);
  assert(await $("#notify").isChecked(), "Muting replays must leave notifications enabled");
  await $('[data-act="section"][data-id="shortcuts"]').click();
  // The QA bridge has no shortcutCapture IPC. Check the controls without grabbing keys.
  const shortcutHelp = await $("#shortcutStatus").innerText();
  assert.match(shortcutHelp, /Esc(?:ape)? cancels/i);
  assert.match(shortcutHelp, /Backspace.*clear/i);
  for (const selector of [
    "#recordKey", "#replayKey", "#replay15Key", "#replay30Key",
    "#replay60Key", "#bookmarkKey", "#libraryKey", "#pasteKey",
  ]) {
    const input = $(selector);
    await input.waitFor({ state: "visible" });
    assert.equal(await input.isEnabled(), true, selector + " must be enabled");
    assert.equal(await input.getAttribute("aria-describedby"), "shortcutStatus");
    assert.equal(await input.evaluate((el) => el.readOnly), true, selector + " captures keys");
  }
  await $('[data-act="section"][data-id="upload"]').click();
  assert.equal(await $("#defLocal").count(), 0);
  assert(await $("#autoUpload").isChecked());
  assert(await $("#removeAfterUpload").isChecked());
  await $("#removeAfterUpload").uncheck();
  await expandAdvanced("uploadAdvanced", ["#defEnc", "#chunk"]);
  await $("#chunk").selectOption("1");
  await button("saveSettings").click();
  await page.waitForFunction(() =>
    S.settings.chunk === 1 && S.settings.autoUpload && S.settings.removeAfterUpload === false);
  assert(await $("#autoUpload").isChecked());
  assert.equal(await $("#removeAfterUpload").isChecked(), false);
  await $('[data-act="section"][data-id="account"]').click();
  await $("#server").fill(host);
  await $("#cdn").fill("https://cdn.example.test");
  await $("#token").fill("invalid");
  await button("connect").click();
  await page.waitForFunction(() =>
    document.querySelector("#connError")?.textContent.includes("401"),
  );
  await $("#token").fill("qa-only");
  await button("connect").click();
  await page.waitForFunction(() => S.user && tab === "cloud" && document.querySelector("#page .empty"));
  const state = fs.readFileSync(path.join(run, "data", "library.json"), "utf8");
  assert(!state.includes("qa-only"));
  assert(!state.includes("never-echo"));
  assert.equal(JSON.parse(state).settings.replaySound, false, "Later saves must preserve muted replays");
  await nav("library");
  const openSource = async () => {
    await page.getByText("Tracks.mkv", { exact: true }).first().click();
    await $("#editorAdvanced").waitFor();
    await checkEditorControls();
    assert.equal(await $("#target").count(), 0);
  };
  await openSource();
  assert.match(await $("#shareNote").innerText(), /full clip.*all audio tracks/i);
  assert.match(await $("#shareNote").getAttribute("title"), /microphone/i);
  assert.equal(requestCount, 0, "Imports and local copies must not upload automatically");
  await button("shareEdit").click();
  await page.waitForFunction(
    () => document.body.innerText.includes("Preview ready"),
    {},
    { timeout: 30000 },
  );
  await page.waitForFunction(() => S.jobs.some((j) => j.remote?.id === "file-id" && j.stage === "Done"));
  const sourceBytes = fs.readFileSync(input);
  assert(Buffer.concat(uploads).equals(sourceBytes));
  assert.equal(clipboard, "https://cdn.example.test/u/test.mkv");
  await button("rawJob").click();
  await page.waitForFunction(() => document.body.innerText.includes("Link copied"));
  assert.equal(clipboard, "https://cdn.example.test/raw/test.mkv");
  await snap("shared");
  await nav("cloud");
  await $(".card").first().waitFor();
  assert.equal(await $("#cloudField").count(), 0);
  const loadedCover = () => {
    const node = document.querySelector('.card[data-file="r-file-id"] .poster :is(img,canvas)');
    return node?.tagName === "CANVAS" || !!node?.naturalWidth;
  };
  await page.waitForFunction(loadedCover);
  await nav("transfers");
  await nav("cloud");
  assert(await page.evaluate(loadedCover), "Return to the loaded grid without placeholders");
  await page.waitForFunction(() => loadingPages.size === 0);
  assert.equal(coverRequests, 1, "A warm tab switch must not download the thumbnail again");
  await $("#query").fill("test.mkv");
  await page.waitForFunction(() => storedSearch && document.querySelector('.card[data-file="r-file-id"]'));
  assert(calls.some((s) => s.includes("searchField=name") && s.includes("searchQuery=test.mkv")));
  await $("#query").fill("");
  await page.waitForFunction(() => !storedSearch && document.querySelector('.card[data-file="r-file-id"]'));
  assert.equal(coverRequests, 1);
  const rawPart = await result("serve", { path: "/media/cloud/r-file-id", range: "bytes=11-18" });
  assert.equal(rawPart.status, 206);
  assert(Buffer.from(rawPart.base64, "base64").equals(fs.readFileSync(input).subarray(11, 19)));
  await button("fav").click();
  await $(".liked").first().waitFor();
  await button("more").click();
  await button("rename").click();
  await $("#title").fill("Late corner");
  await button("saveName").click();
  await page.getByText("Late corner", { exact: true }).waitFor();
  const target = { id: "r-file-id", cloud: true };
  const prepare = { ...target, video: true };
  const assertCopiesIntact = () => {
    assert(!calls.some((s) => s.startsWith("DELETE")));
    assert(sourceBytes.equals(fs.readFileSync(input)));
    assert(sampleBytes.equals(fs.readFileSync(out)));
  };
  const discovery = await result("prepareDelete", prepare);
  assert.equal(discovery.token, null);
  const { token } = await result("prepareDelete", { ...prepare, copies: "both" });
  assert(token);
  assert((await send("deleteVideo", { ...target, token, copies: "both", confirmed: false })).error);
  await result("cancelDelete", { token });
  assert((await send("deleteVideo", { ...target, token, copies: "both", confirmed: true })).error);
  assert((await send("deleteVideo", { ...target, copies: "both", confirmed: true })).error);
  assertCopiesIntact();
  const checkedLocations = () => $('#deleteLocations input:checked').evaluateAll((els) => els.map((el) => el.value));
  const openDelete = async () => {
    await button("more", '.card[data-file="r-file-id"]').click();
    await button("delete", "#popup").click();
    await $("#confirmDelete:enabled").waitFor();
    await $("#modal:modal .deletePanel #cancelDelete:focus").waitFor();
    assert.deepEqual(deleteRequests.splice(0), [
      ["prepareDelete", prepare],
      ["prepareDelete", { ...prepare, copies: "remote" }],
    ]);
    assert(deletePlan.token);
    assert.equal(await $('#deleteLocations input[type="checkbox"]').count(), 2);
    assert.equal(await $('#deleteLocations input[type="radio"]').count(), 0);
    assert.deepEqual(await checkedLocations(), ["remote"]);
    assert.equal(await $("#confirmDelete").textContent(), "Delete from Zipline");
    assert.equal(deletePlan.remote.id, "file-id");
    assert.equal(deletePlan.local.path, input);
    assert.equal(await $("#modal .deleteLocation").count(), 2);
    assert.match(await $("#modal .deletePanel").textContent(), /Late corner/);
    assertCopiesIntact();
  };
  for (const dismiss of ["Escape", "Cancel"]) {
    await openDelete();
    if (dismiss === "Escape") {
      await $("#confirmDelete").focus();
      for (const key of ["Tab", "Shift+Tab"]) {
        await page.keyboard.press(key);
        assert(await $("#modal :focus").count(), key + " must keep focus inside the delete dialog");
      }
      await page.keyboard.press("Escape");
    } else await $("#cancelDelete").click();
    await $("#modal").waitFor({ state: "hidden" });
    await $('.card[data-file="r-file-id"] :focus').waitFor();
    assert.deepEqual(deleteRequests.splice(0), [["cancelDelete", { token: deletePlan.token }]]);
    assertCopiesIntact();
  }
  await openDelete();
  const firstToken = deletePlan.token;
  await $('#deleteLocations input[value="remote"]').uncheck();
  assert.deepEqual(await checkedLocations(), []);
  assert(await $("#confirmDelete").isDisabled());
  assert.deepEqual(deleteRequests.splice(0), [["cancelDelete", { token: firstToken }]]);
  const localCopy = $('#deleteLocations input[value="local"]');
  await localCopy.focus();
  await page.keyboard.press("Space");
  await $("#confirmDelete:enabled").waitFor();
  assert.deepEqual(await checkedLocations(), ["local"]);
  assert.deepEqual(deleteRequests.splice(0), [["prepareDelete", { ...prepare, copies: "local" }]]);
  assert.equal(await $("#confirmDelete").textContent(), "Delete from PC");
  const localToken = deletePlan.token;
  assert(localToken && localToken !== firstToken);
  await page.keyboard.press("Tab");
  assert(await $('#deleteLocations input[value="remote"]:focus').count());
  await $('#deleteLocations label:has(input[value="remote"]) strong').click();
  await $("#confirmDelete:enabled").waitFor();
  assert.deepEqual(await checkedLocations(), ["local", "remote"]);
  assert.deepEqual(deleteRequests.splice(0), [
    ["cancelDelete", { token: localToken }],
    ["prepareDelete", { ...prepare, copies: "both" }],
  ]);
  assert.equal(deletePlan.copies, "both");
  assert(deletePlan.token && deletePlan.token !== localToken);
  assert.equal(await $("#confirmDelete").textContent(), "Delete both copies");
  const confirmedToken = deletePlan.token;
  await $("#confirmDelete").click();
  const windows = process.platform === "win32";
  // A Windows file handle is required to safely delete a linked local copy.
  // The Linux debug bridge must reject this before it touches the remote.
  if (!windows) await $(".toast.bad").filter({ hasText: /Cannot lock this video|requires Windows/ }).waitFor();
  else await $(".empty").waitFor();
  assert.deepEqual(deleteRequests.splice(0), [
    ["deleteVideo", { ...target, confirmed: true, token: confirmedToken, copies: "both" }],
  ]);
  if (!windows) {
    assertCopiesIntact();
    await openDelete();
    const remoteToken = deletePlan.token;
    await $("#confirmDelete").click();
    await $(".empty").waitFor();
    assert.deepEqual(deleteRequests.splice(0), [
      ["deleteVideo", { ...target, confirmed: true, token: remoteToken, copies: "remote" }],
    ]);
  }
  assert.deepEqual(calls.filter((s) => s.startsWith("DELETE")), ["DELETE /api/user/files/file-id"]);
  assert(sourcePresentAtDelete, "Linked local removal must follow the cloud DELETE");
  const remaining = await result("model");
  const original = remaining.library.find((f) => f.name === path.basename(input));
  if (windows) {
    assert.equal(fs.existsSync(input), false, "Deleting the linked video must remove the local file");
    assert(!original);
    // Recreate only the generated QA sample for the later edit and highlight tests.
    fs.writeFileSync(input, sourceBytes, { flag: "wx" });
    const [restored] = await result("import");
    await page.waitForFunction((id) => S.library.some((f) => f.id === id && !f.share), restored.id);
  } else {
    assert(original && !original.share, "Deleting only the cloud copy must unlink the local source");
    assert(sourceBytes.equals(fs.readFileSync(input)));
  }
  assert(fs.readFileSync(out).equals(sampleBytes), "A separate export must survive linked deletion");
  assert(requestCount >= 3);
  assert.equal(calls.filter((s) => s.includes("/preview-status")).length, 2);
  console.log(
    "Cloud, account errors, multipart, restart, assembly, preview and management passed",
    calls.length,
  );
  // Exercise single-part uploads and the older-server fallback.
  const local = await result("model");
  const exported = local.library.find((f) => f.name === exp);
  const before = requestCount;
  const short = await result("queue", { id: exported.id, options: { local: false } });
  await page.waitForFunction((key) => S.jobs.find((j) => j.id === key)?.stage === "Done", short, {
    timeout: 16000,
  });
  assert.equal(requestCount, before + 1);
  assert(Buffer.concat(uploads).equals(fs.readFileSync(out)));
  assert.equal((await result("model")).jobs[0].preview, "direct");
  assert.equal(clipboard, "https://cdn.example.test/u/short.mp4");
  const hidden = await result("model");
  assert(!hidden.jobs[1].remote);
  console.log("Single-part upload, preview reuse, range reads and direct-MP4 fallback passed");
  // A share from the normal editor must send only the selected cut and audio.
  await nav("library");
  await openSource();
  await setGain(1, 50);
  assert.match(await $("#shareNote").innerText(), /selected clip and audio/i);
  assert(await button("preview").isEnabled(), "Changing gain alone must invalidate original sharing");
  await $("#trimIn").fill("1.5");
  await $("#trimIn").blur();
  await $("#trimOut").fill("2.5");
  await $("#trimOut").blur();
  await $("#audio1").uncheck();
  await setGain(2, 65);
  await expandAdvanced("editorAdvanced", ["#enc", "#force"]);
  await $("#enc").selectOption("libx264");
  assert.equal(await $("#trimIn").inputValue(), "1.5");
  assert.equal(await $("#audio1").isChecked(), false);
  await button("preview").click();
  await page.waitForFunction(() => edit?.sample?.key, null, { timeout: 65000 });
  const editedKey = await page.evaluate(() => edit.sample.key);
  const editedPath = path.join(run, "data", "media-cache", "preview-" + editedKey + ".mp4");
  const editedBytes = fs.readFileSync(editedPath);
  const editedMeta = JSON.parse(execFileSync("ffprobe", [
    "-v", "error", "-show_format", "-show_streams", "-of", "json", editedPath,
  ], { windowsHide: true }));
  assert(Math.abs(Number(editedMeta.format.duration) - 1) < 0.1);
  assert.deepEqual(editedMeta.streams.map((s) => s.codec_name), ["h264", "aac"]);
  const priorJobs = hidden.jobs.map((j) => j.id);
  await button("shareEdit").click();
  await page.waitForFunction((ids) => S.jobs.some((j) => !ids.includes(j.id) && j.stage === "Done"),
    priorJobs, { timeout: 30000 });
  assert(Buffer.concat(uploads).equals(editedBytes), "Sharing must reuse the exact edited preview");
  assert(!Buffer.concat(uploads).equals(fs.readFileSync(input)), "Edit leaked the full recording");
  assert(fs.readFileSync(out).equals(sampleBytes), "Local export changed during sharing");

  // Reuse the generated MP4 for every row. The second game occurs only on page two,
  // between the last two clips of the first game. Short.mp4 has no game.
  const race = "Star & Race";
  gameFiles = Array.from({ length: 62 }, (_, i) => {
    const game = i === 60 ? "Orbit" : race;
    const stamp = new Date(Date.UTC(2026, 11, 26, 20, 10, -i)).toISOString();
    return {
      id: "game-" + i,
      name: "stored-" + i + ".mp4",
      originalName: game + " replay " + stamp.slice(0, 19).replace("T", " ").replaceAll(":", "-") + " abcde.mp4",
      createdAt: stamp, type: "video/mp4", size: editedBytes.length, views: 0, favorite: false,
    };
  });
  await nav("cloud");
  await $('.card[data-file="r-short-id"]').waitFor();
  assert(await $('.card[data-file="r-short-id"] [data-act="edit"]').isVisible());
  const unfiltered = await cardIds();
  assert.equal(unfiltered.length, 60);
  assert.equal(await $('.card[data-file="r-short-id"] .name').innerText(), "Short.mp4");
  assert.equal(await $('.card[data-file="r-game-0"] .name').innerText(),
    "Star & Race · Replay · 2026-12-26 20:10:00");
  await button("games").click();
  await gameOption("Orbit").waitFor();
  assert.equal(await $("#gameMenu [data-act=gameFilter]").count(), 3);
  assert.equal(await gameOption("").locator(".badge").innerText(), "63");
  assert.equal(await gameOption(race).locator(".badge").innerText(), "61");
  assert.equal(await gameOption("Orbit").locator(".badge").innerText(), "1");
  await gameOption(race).click();
  const firstPage = Array.from({ length: 60 }, (_, i) => "r-game-" + i);
  assert.deepEqual(await cardIds(), firstPage);
  await button("next", ".pagination").click();
  assert.deepEqual(await cardIds(), ["r-game-61"]);
  await button("prev", ".pagination").click();
  assert.deepEqual(await cardIds(), firstPage);
  await $('.card[data-file="r-game-59"] .poster').click();
  const cloudClip = (i) => $('#modal[open] [data-act="download"][data-id="r-game-' + i + '"]').waitFor();
  await cloudClip(59);
  await button("viewer-next", "#modal").click();
  await cloudClip(61);
  assert(await button("viewer-next", "#modal").isDisabled());
  await button("viewer-prev", "#modal").click();
  await cloudClip(59);
  await page.keyboard.press("Escape");
  await $("#modal").waitFor({ state: "hidden" });
  await clearGame();
  assert.deepEqual(await cardIds(), unfiltered);
  gameFiles = [];
  console.log("Cloud Games, original names, pagination and filtered viewer navigation passed");
  await nav("settings");
  await button("disconnect").click();
  await page.waitForFunction(() => S.user === null);
  await nav("library");
  await page.waitForTimeout(500);
  await snap("library");

  // Reuse the restored local recording after disconnecting.
  const callsBefore = calls.length;
  const marked = await result("recordingFixture");
  assert.equal(marked.user, null);
  const recording = marked.library.find((f) => f.name === path.basename(input));
  assert.deepEqual(recording.bookmarks, [1.5, 5.75, 10.25]);
  const oldIds = marked.jobs.map((j) => j.id);
  const oldFiles = fs.readdirSync(marked.exportsFolder);
  await page.waitForFunction(
    (id) => S.library.find((f) => f.id === id)?.bookmarks?.length === 3,
    recording.id,
  );
  const recordingPoster = $('.card[data-file="' + recording.id + '"] button.poster');
  await recordingPoster.click();
  await $("#highlightToggle").click();
  await $('[data-highlight-check="1"]').uncheck();
  assert.equal(await $("#exportHighlights").innerText(), "Share 2 highlights");
  assert.match(await $(".highlightSummary").innerText(), /when you connect/i);
  assert.match(await $(".highlightSummary").innerText(), /local copies stay/i);
  await page.keyboard.press("Escape");
  await $("#modal").waitFor({ state: "hidden" });
  await nav("settings");
  await $('[data-act="section"][data-id="upload"]').click();
  await $("#autoUpload").uncheck();
  assert(await $("#removeAfterUpload").isEnabled(), "Manual shares use the same cleanup setting");
  assert.equal(await $("#removeAfterUpload").isChecked(), false, "Keep the user's cleanup preference");
  await button("saveSettings").click();
  await page.waitForFunction(() => S.settings.autoUpload === false);
  assert.equal((await result("model")).settings.autoUpload, false);
  await nav("library");
  await recordingPoster.click();
  await $("#highlightToggle").waitFor();
  const trimValues = async () => [
    Number(await $("#trimIn").inputValue()),
    Number(await $("#trimOut").inputValue()),
  ];
  const single = await trimValues();
  await expandAdvanced("editorAdvanced", ["#enc", "#force"]);
  await $("#highlightToggle").click();
  await $("#highlightPanel").waitFor();
  assert.equal(await $("[data-highlight-check]").count(), 3);
  assert(await $("#highlightAll").isChecked());
  await $("#highlightAll").uncheck();
  assert(await $("#exportHighlights").isDisabled());
  await $("#highlightAll").check();
  await $('[data-highlight-check="1"]').uncheck();
  assert(await $("#highlightAll").evaluate((el) => el.indeterminate));
  assert.equal(await $("#force").isVisible(), false, "Highlights always re-encode");
  await $("#enc").selectOption("libx264");
  await $("#audio2").uncheck();
  await setGain(1, 50);
  const cuts = [
    { index: 0, number: "01", start: 0.5, end: 2.5 },
    { index: 2, number: "03", start: 8.25, end: 11.5 },
  ];
  const pick = (index) => $('[data-highlight-index="' + index + '"]').click();
  for (const cut of cuts) {
    await pick(cut.index);
    await $("#trimIn").fill(String(cut.start));
    await $("#trimIn").blur();
    await $("#trimOut").fill(String(cut.end));
    await $("#trimOut").blur();
  }
  await $("#highlightBack").click();
  assert.deepEqual(await trimValues(), single);
  assert(await $("#audio2").isChecked());
  assert.equal(await $("#volume1").inputValue(), "100");
  await $("#highlightToggle").click();
  assert.equal(await $("#volume1").inputValue(), "50");
  assert.equal(await $('[data-highlight-check="1"]').isChecked(), false);
  assert.equal(await $("#audio2").isChecked(), false);
  for (const cut of cuts) {
    await pick(cut.index);
    assert.deepEqual(await trimValues(), [cut.start, cut.end]);
  }
  assert.equal(await $("#exportHighlights").innerText(), "Export 2 highlights");
  await $("#exportHighlights").click();
  await page.waitForFunction(
    (ids) => {
      const batch = S.jobs.filter((j) => !ids.includes(j.id));
      return batch.length >= 2 &&
        batch.every((j) => ["Done", "Failed", "Canceled", "Interrupted"].includes(j.stage));
    },
    oldIds,
    { timeout: 90000 },
  );
  const saved = await result("model");
  const batch = saved.jobs.filter((j) => !oldIds.includes(j.id));
  assert.equal(batch.length, 2);
  for (const job of batch) {
    assert.equal(job.stage, "Done", job.error || job.name);
    assert(job.exportOnly && !job.remote && !job.accepted);
    assert.equal(path.dirname(job.output), marked.exportsFolder);
    assert(saved.library.some((f) => f.name === path.basename(job.output)));
  }
  const newFiles = fs.readdirSync(marked.exportsFolder).filter((f) => !oldFiles.includes(f));
  assert.deepEqual(newFiles.sort(), batch.map((j) => path.basename(j.output)).sort());
  for (const cut of cuts) {
    const file = newFiles.find((name) => name.includes("Highlight " + cut.number));
    assert(file?.endsWith(".mp4"), "Missing Highlight " + cut.number);
    const output = path.join(marked.exportsFolder, file);
    const probe = JSON.parse(execFileSync("ffprobe", [
      "-v", "error", "-show_format", "-show_streams", "-of", "json", output,
    ], { windowsHide: true }));
    assert(Math.abs(Number(probe.format.duration) - (cut.end - cut.start)) < 0.1, file);
    assert.deepEqual(probe.streams.map((s) => s.codec_name), ["h264", "aac"]);
    // Both the original mix and a single selected track encode as stereo AAC.
    // Check the actual tones to catch accidental inclusion of the Voice track.
    const pcm = execFileSync("ffmpeg", [
      "-v", "error", "-i", output, "-ss", "0.5", "-t", "1", "-vn",
      "-ac", "1", "-ar", "8000", "-f", "s16le", "pipe:1",
    ], { windowsHide: true });
    const tone = (hz) => {
      let sine = 0, cosine = 0;
      for (let i = 0; i < pcm.length / 2; i++) {
        const phase = 2 * Math.PI * hz * i / 8000;
        const sample = pcm.readInt16LE(i * 2);
        sine += sample * Math.sin(phase);
        cosine += sample * Math.cos(phase);
      }
      return Math.hypot(sine, cosine) / (pcm.length / 2);
    };
    assert(tone(360) > 150 && tone(760) < 30, file + " must contain only Game audio");
    console.log("Local highlight passed", file, probe.format.duration, "s, Game audio");
  }
  assert.equal(saved.user, null);
  assert.deepEqual(calls.slice(callsBefore).filter((s) => s.includes("/api/upload")), []);
  assert(sourceBytes.equals(fs.readFileSync(input)), "Source recording changed");
  assert.deepEqual(saved.library.find((f) => f.id === recording.id).bookmarks, recording.bookmarks);

  // Only the reimported recording and its two highlights inherit the QA game.
  const clips = saved.library.filter((f) => f.id === recording.id || newFiles.includes(f.name));
  assert.equal(clips.length, 3);
  assert(clips.every((f) => f.game === "Test run"));
  assert.equal(saved.library.find((f) => f.name === exp).game, "", "Ordinary export gained a game");
  await nav("library");
  await button("games").click();
  assert.equal(await $("#gameMenu [data-act=gameFilter]").count(), 2);
  assert.equal(await gameOption("Test run").locator(".badge").innerText(), "3");
  await gameOption("Test run").click();
  const filtered = await cardIds();
  assert.deepEqual([...filtered].sort(), clips.map((f) => f.id).sort());
  assert.deepEqual((await $(".card .name").allTextContents()).sort(),
    ["Tracks · Highlight 01", "Tracks · Highlight 03", "Tracks.mkv"].sort());
  await $(".card .poster").first().click();
  await waitForClip(filtered[0]);
  assert(await prev.isDisabled());
  await next.click();
  await waitForClip(filtered[1]);
  await next.click();
  await waitForClip(filtered[2]);
  assert(await next.isDisabled());
  await prev.click();
  await waitForClip(filtered[1]);
  await page.keyboard.press("Escape");
  await $("#modal").waitFor({ state: "hidden" });
  await clearGame();
  assert.deepEqual((await cardIds()).sort(), saved.library.map((f) => f.id).sort());
  console.log("Local Games, highlight labels, filtered navigation and All games passed");
  assert.deepEqual(errors, []);
  console.log("PASS", run);
}
start()
  .catch(async (e) => {
    console.error(e);
    if (client) {
      console.error((await client.locator("body").innerText()).slice(-1100));
      await client.screenshot({ path: path.join(root, "error.png") }).catch(() => {});
    }
    process.exitCode = 1;
  })
  .finally(async () => {
    if (browser) await browser.close();
    if (server) server.closeAllConnections();
    server?.close();
    rust.stdin.end();
  });
