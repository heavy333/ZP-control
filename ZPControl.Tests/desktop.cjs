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
  notices = [],
  errors = [],
  calls = [],
  omitPreviewSize = false,
  sourcePresentAtDelete = false,
  requestCount = 0,
  uploads = [],
  gameFiles = [], pausedRead,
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
    if (r.event === "notify") notices.push(r.value.title);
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
    if (r === "/api/user/files/short-id")
      return reply(omitPreviewSize ? { ...remote, size: undefined } : remote);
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
    if (/^\/api\/user\/files\/scroll-\d+$/.test(r)) {
      const key = r.slice(r.lastIndexOf("/") + 1);
      if (key === "scroll-6" && req.method === "GET" && pausedRead) await pausedRead.promise;
      const index = gameFiles.findIndex((file) => file.id === key);
      if (index < 0) return reply({ error: "missing synthetic file" }, 404);
      if (req.method === "DELETE") {
        const [old] = gameFiles.splice(index, 1);
        return reply(old);
      }
      return reply(gameFiles[index]);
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
function measureTones(output) {
  const pcm = execFileSync("ffmpeg", [
    "-v", "error", "-i", output, "-ss", "0.2", "-t", "0.5", "-vn",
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
  return tone;
}
function checkVoiceOnly(output) {
  const tone = measureTones(output);
  assert(tone(360) < 30 && tone(760) > 150, "The muted Game track must be silent in " + output);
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
    if (/^\/media\/cover\/r-scroll-\d+$/.test(p))
      return r.fulfill({ contentType: "image/png", path: path.resolve(ui, "../resources/mark.png") });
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
  let fixtureAudioDevices = {
    inputs: ["Test mic", "Aux Mix", "USB Mic"],
    outputs: ["Test speakers", "Chat Output"],
  };
  let captureRequests = null, replayErrorShown = null, replayStarts = null, deletePlan;
  const deleteRequests = [];
  let micTest, canceledMic;
  await client.exposeFunction("relay", async (msg) => {
    const a = JSON.parse(msg);
    if (a.op === "startReplayShortcut" && replayStarts) {
      replayStarts.push(a.value);
      return { id: a.id, data: {
        started: Date.now(), replay: true, automatic: false, name: "Display 2",
        config: { source: "hmonitor:2", sourceName: "Display 2", game: "", replay: true,
          seconds: 30, height: 1080, fps: 60, cursor: true, mic: false, system: true },
      } };
    }
    if (a.op === "startReplayShortcut" && replayErrorShown !== null)
      return {id:a.id, error:"The game window changed. Try again or choose a source in Capture.",
        replayError:"Replay didn't start", notified: replayErrorShown};
    // Never open a real microphone in this test. Simulate a slow device so
    // we can exercise a stale reply after the user has switched inputs.
    if (a.op === "testMicrophone") {
      return new Promise(resolve => {
        micTest = { ...a.value, finish: () => resolve({ id: a.id, error: "Canceled test" }) };
      });
    }
    if (a.op === "cancelMicrophoneTest") {
      canceledMic = a.value.key;
      micTest.finish();
      return { id: a.id, data: null };
    }
    if (a.op === "sources") return { id: a.id, data: [
      { id: "hwnd:1", name: "Synthetic Game", width: 1280, height: 720, kind: "Window" },
      { id: "hmonitor:2", name: "Display 2", width: 1920, height: 1080, kind: "Display" },
    ] };
    if (a.op === "audioDevices") return { id: a.id, data: {
      inputs: [...fixtureAudioDevices.inputs], outputs: [...fixtureAudioDevices.outputs],
    } };
    if (captureRequests && ["bookmark", "replay"].includes(a.op)) {
      captureRequests.push(a.op);
      return { id: a.id, data: { added: true } };
    }
    if (["prepareDelete", "cancelDelete", "deleteVideo"].includes(a.op) ||
        (a.op === "change" && a.value.op === "delete"))
      deleteRequests.push([a.op, a.value]);
    const r = await send(a.op, a.value);
    if (a.op === "cancelDelete") pausedRead?.resolve();
    if (a.op === "prepareDelete") deletePlan = r.data;
    return { ...r, id: a.id };
  });
  await client.addInitScript(() => {
    // Inspect the actual samples reaching Web Audio's destination. This runs
    // inside headless Chromium and never opens a microphone or records the PC.
    const connect = AudioNode.prototype.connect;
    AudioNode.prototype.connect = function (destination, ...args) {
      if (destination === this.context.destination) {
        if (window.mixAnalyser?.context !== this.context) {
          const tap = window.mixAnalyser = this.context.createAnalyser();
          tap.smoothingTimeConstant = 0;
          tap.fftSize = 2048;
          connect.call(tap, destination);
        }
        destination = window.mixAnalyser;
      }
      return connect.call(this, destination, ...args);
    };
    window.levelsAt = (tones) => {
      const tap = window.mixAnalyser;
      if (!tap) return [];
      const levels = new Float32Array(tap.frequencyBinCount);
      tap.getFloatFrequencyData(levels);
      return tones.map((hz) => {
        const bin = Math.round(hz * tap.fftSize / tap.context.sampleRate);
        return Math.max(-140, levels[bin - 1], levels[bin], levels[bin + 1]);
      });
    };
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
  const nav = async (k) => await $('aside [data-act="nav"][data-id="' + k + '"]').click();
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
  const checkLightDismissal = async () => {
    const dialog = $("#modal[open]");
    await dialog.waitFor({ state: "visible" });
    const click = async ({ x, y }) => {
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + 1, y + 1);
      await page.mouse.up();
    };
    const inside = await dialog.evaluate((el) => {
      const surface = el.querySelector(".player, .mediaView") || el;
      const bounds = surface.getBoundingClientRect();
      return {
        x: bounds.left + bounds.width / 2,
        y: bounds.top + Math.min(24, bounds.height / 2),
      };
    });
    await click(inside);
    assert.equal(await page.evaluate(() => document.querySelector("#modal").open), true,
      "Clicking inside viewer or editor must not close its dialog");
    const backdrop = await dialog.evaluate((el) => {
      const bounds = el.getBoundingClientRect();
      return {
        x: Math.max(1, bounds.left - 12),
        y: Math.max(1, bounds.top - 12),
      };
    });
    await click(backdrop);
    await page.waitForFunction(() => !document.querySelector("#modal").open);
  };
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
    assert.equal(await $('header [data-act="record"]').count(), 0);
    await expectWithinViewport('#foot [data-act="quickStartReplay"]');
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
  const checkEditorLayout = async () => {
    const split = $("#editorSplit");
    const gripValue = async () => Number(await split.getAttribute("aria-valuenow"));
    const video = await $("#viewer").elementHandle();
    const settings = () => page.evaluate(() => ["trimIn", "trimOut", "volume1", "volume2", "audio1", "audio2"]
      .map((id) => document.getElementById(id))
      .map((el) => el.type === "checkbox" ? el.checked : el.value));
    const previous = await settings();
    await page.setViewportSize({ width: 1920, height: 1009 });
    await page.waitForFunction(() => Number(document.querySelector("#editorSplit").getAttribute("aria-valuemax")) >= 75);
    const picture = await $("#viewer").boundingBox(), mixer = await $(".editTools").boundingBox();
    assert(picture.width >= 1050 && picture.height >= 600, "Use the available desktop space for the video");
    assert(mixer.x > picture.x + picture.width, "Keep the mixer beside the video");
    assert.equal(await split.getAttribute("role"), "separator");
    const original = await gripValue();
    const grip = await split.boundingBox();
    const left = grip.x + grip.width / 2, top = grip.y + grip.height / 2;
    await page.mouse.move(left, top);
    await page.mouse.down();
    await page.mouse.move(left - 128, top, { steps: 4 });
    await page.mouse.up();
    assert((await $("#viewer").boundingBox()).width < picture.width - 115, "Drag to free room for the waves");
    assert(await gripValue() < original);
    await split.dblclick();
    assert.equal(await gripValue(), original, "Double click resets the divider");
    await split.press("ArrowRight");
    assert.equal(await gripValue(), original + 1);
    await split.press("Home");
    assert.equal(await gripValue(), Number(await split.getAttribute("aria-valuemin")));
    await split.press("End");
    assert.equal(await gripValue(), Number(await split.getAttribute("aria-valuemax")));
    await split.press("Enter");
    assert.equal(await gripValue(), original);
    await page.setViewportSize({ width: 880, height: 700 });
    await split.waitFor({ state: "hidden" });
    assert((await $(".editTools").boundingBox()).y >= (await $("#viewer").boundingBox()).y + (await $("#viewer").boundingBox()).height,
      "Stack the mixer in narrow windows");
    await large();
    await split.waitFor({ state: "visible" });
    assert.equal(await video.evaluate((el) => el === document.getElementById("viewer")), true);
    assert.deepEqual(await settings(), previous, "Moving the divider must preserve every edit");
  };
  const setGain = async (index, percent) => {
    const control = $("#volume" + index);
    await control.fill(String(percent));
    assert.equal(await control.inputValue(), String(percent));
    assert.equal(await control.getAttribute("aria-valuetext"), percent + "%");
    assert.equal(await $("#level" + index).textContent(), percent + "%");
  };
  const checkLiveMix = async () => {
    assert.equal(await $('#modal [data-act="preview"], #compare').count(), 0);
    assert.doesNotMatch(await $("#modal").innerText(), /Drag the line|original may play/i);
    const video = await $("#viewer").elementHandle();
    const levels = async (test) => {
      await page.waitForTimeout(100);
      await page.waitForFunction(([audible, quiet]) => {
        const [game, voice] = window.levelsAt([360, 760]);
        return (audible ? game > -47 : game < -70) && (quiet ? voice < -70 : voice > -47);
      }, test, { timeout: 5000 });
      return page.evaluate(() => window.levelsAt([360, 760]));
    };
    await button("playTrim").click();
    await page.waitForFunction(() => {
      const v = document.querySelector("#viewer");
      return !v.paused && v.currentTime >= 1.15 && v.currentTime < 10;
    });
    const first = await levels([false, false]);
    const playhead = await video.evaluate((v) => v.currentTime);
    await $(".trackMute").first().click();
    const both = await levels([true, false]);
    console.log("Steady levels", first, both);
    assert(Math.abs(first[1] - both[1]) < 1, "Enabling Game must not attenuate Voice");
    await setGain(2, 30);
    await page.waitForFunction((initial) => {
      const [game, voice] = window.levelsAt([360, 760]);
      return Math.abs(game - initial[0]) < 1 && Math.abs(voice - initial[1] + 6.02) < 1;
    }, both, { timeout: 3000 });
    await $("#undoEdit").click();
    await page.waitForFunction((db) => Math.abs(window.levelsAt([760])[0] - db) < 1, both[1]);
    await $("#audio1").uncheck();
    await levels([false, false]);
    await $(".trackMute").nth(1).click();
    await levels([false, true]);
    await $(".trackMute").nth(1).click();
    await levels([false, false]);
    assert(await video.evaluate((v, start) =>
      v === document.querySelector("#viewer") && !v.paused && v.currentTime > start &&
      v.currentSrc.includes("/media/local/"), playhead), "The original player must keep running");
    await video.evaluate((v) => { v.currentTime = 7.8; });
    await page.waitForFunction(() => document.querySelector("#viewer").currentTime >= 8.15);
    await levels([false, false]);
    await video.evaluate((v) => { v.muted = true; });
    await levels([false, true]);
    await video.evaluate((v) => { v.muted = false; });
    await levels([false, false]);
    await page.waitForFunction(() => document.querySelector("#viewer").paused &&
      Math.abs(document.querySelector("#viewer").currentTime - 10) < 0.06);
    await levels([false, true]);
    assert.equal(await $("#volume2").inputValue(), "60");
    assert.equal(await $("#audio1").isChecked(), false);
    assert.equal(await $("#playbackStatus").innerText(), "");
    console.log("Live mix passed, game and voice (dB)", first, both);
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
    await button("playTrim").click();
    await page.waitForFunction(() => {
      const v = document.querySelector("#viewer");
      return v.currentSrc.includes("/media/local/") && !v.paused && v.currentTime > 1.5;
    });
    await page.evaluate(() => {
      const v = document.querySelector("#viewer");
      v.pause();
      v.currentTime = 2.1;
    });
    await page.waitForFunction(() => !document.querySelector("#viewer").seeking);
    await page.mouse.move(20, 25);
    await page.waitForTimeout(550);
    assert.equal(await $('#compare, [data-act="preview"]').count(), 0);
    assert(Math.abs((await $("#player").boundingBox()).y - playerTop) <= 2,
      "Listening to the mix must not displace the player");
    const beforeBox = await $("#player").boundingBox();
    await snap("clip-live");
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
  await checkEditorLayout();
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
  await checkLiveMix();
  assert(Math.abs((await $("#player").boundingBox()).y - playerTop) <= 2,
    "Live audio controls must not displace the player");
  await snap("live-mix");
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
        const created = Date.now();
        const job = { name: "Test", created, size: 217579520, outputBytes: 95105843 };
        window.receiveZipline("jobs", [
          { ...job, id: "progress", stage: "Uploading", percent, removeAfterUpload: true },
          { ...job, id: "history", stage: "Done", automatic: true, localRemoved: true },
          ...original,
        ]);
        await frame();
        checks.push(button.isConnected && button.matches(":hover") && button === document.activeElement &&
          getComputedStyle(button).backgroundColor === color &&
          document.querySelector(".transfer .progress span")?.style.width === percent + "%" &&
          document.querySelector(".transfer .transferMeta").textContent === when(created) &&
          document.querySelectorAll(".transfer .transferMeta")[1].textContent ===
            "Automatic · " + when(created) + " · Local copy removed");
      }
    } finally {
      window.receiveZipline("jobs", original);
    }
    return checks;
  });
  assert.deepEqual(stable, [true, true, true], "Progress must preserve sidebar hover and omit transfer sizes");
  const exp = fs.readdirSync(path.join(run, "videos", "Exports"))[0];
  assert(exp.endsWith(".mp4"));
  const out = path.join(run, "videos", "Exports", exp),
    meta = JSON.parse(
      execFileSync("ffprobe", ["-v", "error", "-show_format", "-show_streams", "-of", "json", out]),
    );
  const exportedBytes = fs.readFileSync(out);
  checkVoiceOnly(out);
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
  const checkProcessing = async (target, view) => {
    const original = await page.evaluate(() => S.jobs);
    const overlay = target.locator(".clipProcessing");
    const update = (stage, extra = {}) => page.evaluate(([jobs, id, stage, extra]) =>
      window.receiveZipline("jobs", [{ id: "local-share", name: "Test", created: Date.now(),
        libraryId: id, stage, percent: 5, size: 1024, ...extra }, ...jobs]),
    [original, posterId, stage, extra]);
    const node = await target.elementHandle();
    try {
      await update("Rendering", { exportOnly: true });
      assert(await overlay.isHidden());
      for (const stage of ["Queued", "Compressing", "Uploading", "Processing", "Verifying"]) {
        await update(stage);
        assert.equal(await overlay.innerText(), "Processing");
        assert(await overlay.isVisible());
        assert.equal(await target.getAttribute("aria-busy"), "true");
        assert.equal(await $(".clipProcessing:visible").count(), 1);
        assert(await overlay.evaluate((el) => {
          const label = el.getBoundingClientRect(), image = el.closest(".poster").getBoundingClientRect();
          return label.width >= image.width - 3 && label.height >= image.height - 3 &&
            el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight;
        }), "Processing must fit over the poster in " + view);
      }
      await snap("processing-" + view);
      await update("Processing", { accepted: true, video: true, percent: 100 });
      await target.click();
      assert.equal(await $("#modal[open]").count(), 0, "Busy clip stays locked");
      assert.match(await $("#toasts").innerText(), /Video is still being processed/);
      for (const stage of ["Done", "Canceled", "Failed", "Interrupted"]) {
        await update(stage);
        assert(await overlay.isHidden());
        assert.equal(await target.getAttribute("aria-busy"), null);
      }
      assert(await node.evaluate((el) => el.isConnected), "Reusing the poster keeps hover playback intact");
    } finally {
      await page.evaluate((jobs) => window.receiveZipline("jobs", jobs), original);
      await node.dispose();
    }
  };
  await checkProcessing(poster, "grid");
  await poster.focus();
  await page.keyboard.press("Enter");
  await $('#modal[open] #player').waitFor({ state: "visible" });
  await $('#modal[open] .track[role=slider]').waitFor({ state: "visible" });
  await checkLightDismissal();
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
  const listPoster = $('.mediaGrid.list .card[data-file="' + posterId + '"] .poster');
  await checkProcessing(listPoster, "list");
  await listPoster.click();
  await $('#modal[open] #trimIn').waitFor({ state: "visible" });
  await page.keyboard.press("Escape");
  await $("#modal").waitFor({ state: "hidden" });
  await $('#page [data-act="layout"][data-id="grid"]').click();
  // Explorer deletions must clear only the matching tile, even when the app
  // stays focused and the user opens a stale video before the next refresh.
  for (const action of ["focus", "open", "return", "delete"]) {
    const pathOnDisk = path.join(run, "deleted-" + action + ".mkv");
    fs.copyFileSync(input, pathOnDisk);
    const [item] = await result("addFixture", [pathOnDisk]);
    const tile = $('.card[data-file="' + item.id + '"]');
    await tile.waitFor();
    await page.waitForFunction(() => !checkingLocal);
    if (action === "return") await nav("transfers");
    fs.unlinkSync(pathOnDisk);
    if (action === "focus") await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    if (action === "open") await tile.locator('[data-act="open"]').first().click();
    if (action === "return") await nav("library");
    if (action === "delete") {
      await tile.locator('[data-act="more"]').click();
      await button("remove", "#popup").click();
    }
    await page.waitForFunction(id => !S.library.some(f => f.id === id), item.id);
    await tile.waitFor({ state: "detached" });
    await $("#modal").waitFor({ state: "hidden" });
    if (action === "delete") {
      assert.deepEqual(deleteRequests.splice(0), [["prepareDelete", {id: item.id, cloud: false, video: true}]]);
      assert.deepEqual(deletePlan, { missing: true }, "No delete token for a file already gone");
    }
    assert(!(await result("model")).library.some(f => f.id === item.id));
    assert(await $('.card[data-file="' + posterId + '"]').isVisible());
  }
  await nav("capture");
  await $("#autoReplayEnabled").waitFor({ state: "visible" });
  assert.equal(await $("#autoReplayEnabled").isChecked(), false, "Automatic replay is opt-in");
  for (const mode of ["game", "desktop"]) {
    const option = $('#autoReplayMode option[value="' + mode + '"]');
    assert.match(await option.innerText(), new RegExp(mode, "i"));
  }
  assert.match(await $("button#addAutoGame").textContent(), /add/i);
  await snap("capture");
  await $('#micDevice option[value="USB Mic"]').waitFor({ state: "attached" });
  assert.equal(await $("#micVolume").inputValue(), "100");
  assert.equal(micTest, undefined);
  await $("#micDevice").selectOption("USB Mic");
  await $("#micVolume").press("End");
  assert.equal(await page.evaluate(() => captureForm().micVolume), 200);
  await $("#micTest").click();
  assert.equal(micTest.device, "USB Mic");
  await page.evaluate(key => window.receiveZipline("micLevel", { key, peak: 0.75 }), micTest.key);
  assert(await $("#micClip").isVisible());
  await $("#micVolume").press("Home");
  assert.equal(await page.evaluate(() => captureForm().micVolume), 0);
  assert(await $("#micClip").isHidden());
  await $("#micReset").click();
  assert.equal(await $("#micVolume").inputValue(), "100");
  await $("#micDevice").selectOption("");
  assert.equal(canceledMic, micTest.key);
  assert(await $("#micPlay").isHidden());
  assert.equal(await $("#micStatus").innerText(), "");
  // All manual entry points leave the game/display decision to Windows.
  const startReplay = $('#page [data-act="startReplay"]');
  assert.match(await $(".captureAction").first().innerText(), /active display.*notifications/);
  replayStarts = [];
  for (const start of [
    () => startReplay.click(),
    () => $('#foot [data-act="quickStartReplay"]').click(),
    () => page.evaluate(() => window.receiveZipline("action", "startReplay")),
  ]) {
    await start();
    await $(".captureLive").waitFor();
    assert.match(await $(".liveSummary").innerText(), /Display 2/);
    assert.match(await $(".liveSummary").innerText(), /System audio/);
    assert.match(await $(".captureLive").innerText(), /Other apps and notifications/);
    assert.equal(await $("#toasts .toast.game").count(), 0);
    await page.evaluate(() => window.receiveZipline("capture", null));
    await startReplay.waitFor();
    await page.waitForFunction(() => !capBusy);
    assert.equal(await $("#autoReplayEnabled").isChecked(), false);
  }
  assert.deepEqual(replayStarts, [null, null, null]);
  replayStarts = null;

  // If a detected game disappears, avoid broadening the source. Report its
  // warning in the app only when Windows could not show the banner.
  const clearFeedback = () => page.evaluate(() => document.querySelector("#toasts").replaceChildren());
  await clearFeedback();
  replayErrorShown = true;
  await startReplay.click();
  await $("#toasts .noticeReader").filter({ hasText: "The game window changed" }).waitFor({ state: "attached" });
  assert.equal(await $("#toasts .toast").count(), 0, "One visual confirmation per action");
  replayErrorShown = false;
  await startReplay.focus();
  await page.keyboard.press("Enter");
  const changedGame = $("#toasts .toast.game");
  await changedGame.waitFor();
  assert.match(await changedGame.innerText(), /Game window changed[\s\S]*Capture/);
  assert(await startReplay.evaluate(el => document.activeElement === el));
  const firstNotice = await changedGame.elementHandle();
  await startReplay.click();
  await page.waitForFunction(() => !capBusy);
  assert.equal(await changedGame.count(), 1);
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
  assert(await gameOnly.isVisible(), "Recording controls are visible on entry");
  assert.equal(await $("#source").inputValue(), "");
  assert.match(await $("#replaySourceHint").innerText(), /active display/);
  assert(await gameOnly.isDisabled(), "Game audio requires a window");
  await $("#source").selectOption("hwnd:1");
  assert.match(await $("#replaySourceHint").innerText(), /selected below/);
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

  await $("#source").selectOption("");
  assert.match(await $("#replaySourceHint").innerText(), /active display/);
  const audioSection = $("#page .audioDevices");
  await audioSection.waitFor({ state: "visible" });
  assert.equal(await audioSection.count(), 1);
  const addAudioDevice = audioSection.locator("#addAudioDevice");
  const extraAudio = audioSection.locator("#extraAudio");
  await addAudioDevice.waitFor({ state: "visible" });
  await extraAudio.waitFor({ state: "attached" });
  const extraRows = extraAudio.locator(".extraAudioRow");
  const devicesSettled = () => page.waitForFunction(() =>
    !/loading/i.test(document.querySelector("#deviceStatus")?.textContent || ""));
  const extraState = (rows) => rows.evaluateAll((items) => items.map((row) => ({
    kind: row.querySelector("select.extraAudioKind")?.value,
    name: row.querySelector("select.extraAudioName")?.value,
  })));
  const waitForExtra = (expected) => page.waitForFunction((want) => {
    const rows = [...document.querySelectorAll("#extraAudio .extraAudioRow")];
    return rows.length === want.length && rows.every((row, i) =>
      row.querySelector("select.extraAudioKind")?.value === want[i].kind &&
      row.querySelector("select.extraAudioName")?.value === want[i].name);
  }, expected);
  await devicesSettled();
  await addAudioDevice.click();
  const firstExtra = extraRows.nth(0);
  await firstExtra.waitFor({ state: "visible" });
  assert.equal(await extraRows.count(), 1);
  for (const selector of [
    "select.extraAudioKind", "select.extraAudioName", "button.removeAudioDevice",
  ]) {
    const control = firstExtra.locator(selector);
    assert.equal(await control.count(), 1, selector + " belongs in an extra audio row");
    await control.waitFor({ state: "visible" });
  }
  assert.equal(await firstExtra.locator("select.extraAudioName").inputValue(), "",
    "Adding a row must not select an actual device");
  await firstExtra.locator("select.extraAudioKind").selectOption("input");
  await firstExtra.locator("select.extraAudioName").selectOption("Aux Mix");
  await addAudioDevice.click();
  const secondExtra = extraRows.nth(1);
  await secondExtra.waitFor({ state: "visible" });
  assert.equal(await extraRows.count(), 2);
  assert.equal(await secondExtra.locator("select.extraAudioName").inputValue(), "");
  await secondExtra.locator("select.extraAudioKind").selectOption("output");
  assert.equal(await secondExtra.locator("select.extraAudioName").inputValue(), "",
    "Changing kind must not auto-select an actual device");
  await secondExtra.locator("select.extraAudioName").selectOption("Chat Output");
  const expectedExtraAudio = [
    { kind: "input", name: "Aux Mix" },
    { kind: "output", name: "Chat Output" },
  ];
  await $("#saveAutoReplay").click();
  await waitForExtra(expectedExtraAudio);
  await page.waitForFunction((expected) =>
    JSON.stringify(S.settings.capture?.extraAudio) === JSON.stringify(expected) &&
    !document.querySelector("#saveAutoReplay")?.disabled, expectedExtraAudio);
  assert.deepEqual(await page.evaluate(() => S.settings.capture.extraAudio), expectedExtraAudio);
  assert.deepEqual((await result("model")).settings.capture.extraAudio, expectedExtraAudio);
  for (const [mode, pattern] of [
    ["desktop", /whole display/], ["game", /only the game window/],
  ]) {
    await $("#autoReplayMode").selectOption(mode);
    const note = await $("#autoPrivacy").innerText();
    assert.match(note, pattern);
    assert.match(note, /additional audio devices also record.*other apps/i);
  }
  await nav("library");
  await nav("capture");
  await devicesSettled();
  await waitForExtra(expectedExtraAudio);
  assert(await $("#extraAudioWarning").isHidden(), "Valid additional devices need no error banner");
  for (const [width, height] of [[1920, 1055], [1360, 850], [980, 645]]) {
    await page.setViewportSize({ width, height });
    const layout = await page.evaluate(() => {
      const area = document.querySelector("#page");
      area.scrollTop = 0;
      const bottom = selector => document.querySelector(selector).getBoundingClientRect().bottom;
      const actions = [bottom("#page [data-act=startReplay]"), bottom("[data-act=startRec]"), bottom("#source")];
      area.scrollTop = area.scrollHeight;
      const save = document.querySelector("#saveAutoReplay").getBoundingClientRect();
      area.scrollTop = 0;
      return {
        fullWidth: area.scrollWidth <= area.clientWidth,
        fullHeight: area.scrollHeight <= area.clientHeight,
        ready: Math.max(...actions) <= innerHeight,
        saveVisible: save.top >= 0 && save.bottom <= innerHeight,
        readable: [...area.querySelectorAll(".extraAudioName")].every(el => el.clientWidth > 200),
      };
    });
    assert(layout.fullWidth && layout.ready && layout.saveVisible && layout.readable, JSON.stringify(layout));
    if (width >= 1360) assert(layout.fullHeight, "Standard Capture settings should fit at " + width);
  }
  await large();
  const restoredRows = $('#page #extraAudio .extraAudioRow');
  assert.deepEqual(await extraState(restoredRows), expectedExtraAudio);

  const connectedInputs = [...fixtureAudioDevices.inputs];
  fixtureAudioDevices.inputs = connectedInputs.filter((name) => name !== "Aux Mix");
  try {
    await $('#page [data-act="refreshDevices"]').click();
    await page.waitForFunction(() => {
      const name = document.querySelector("#extraAudio .extraAudioRow select.extraAudioName");
      return name?.value === "Aux Mix" &&
        name.selectedOptions[0]?.textContent.includes("(disconnected)") &&
        !/loading/i.test(document.querySelector("#deviceStatus")?.textContent || "");
    });
    const disconnectedName = restoredRows.nth(0).locator("select.extraAudioName");
    assert.equal(await disconnectedName.inputValue(), "Aux Mix");
    assert.match(await disconnectedName.evaluate((el) => el.selectedOptions[0]?.textContent || ""),
      /\(disconnected\)/);
  } finally {
    fixtureAudioDevices.inputs = connectedInputs;
  }
  assert(fixtureAudioDevices.inputs.length > 0);
  await $('#page [data-act="refreshDevices"]').click();
  await page.waitForFunction(() => {
    const name = document.querySelector("#extraAudio .extraAudioRow select.extraAudioName");
    return name?.value === "Aux Mix" &&
      !name.selectedOptions[0]?.textContent.includes("(disconnected)") &&
      !/loading/i.test(document.querySelector("#deviceStatus")?.textContent || "");
  });
  const restoredName = restoredRows.nth(0).locator("select.extraAudioName");
  assert(await restoredName.isVisible());
  assert.equal(await restoredName.locator('option[value="Aux Mix"]').count(), 1);
  await restoredRows.nth(0).locator("button.removeAudioDevice").click();
  await waitForExtra([expectedExtraAudio[1]]);
  assert.deepEqual(await extraState(restoredRows), [expectedExtraAudio[1]]);
  await restoredRows.nth(0).locator("button.removeAudioDevice").click();
  await waitForExtra([]);
  await $("#saveAutoReplay").click();
  await page.waitForFunction(() =>
    (S.settings.capture?.extraAudio || []).length === 0 &&
    !document.querySelector("#saveAutoReplay")?.disabled);
  assert.deepEqual(await page.evaluate(() => S.settings.capture.extraAudio || []), []);
  assert.deepEqual((await result("model")).settings.capture.extraAudio || [], []);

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
  await $('#page .primary[data-act="replay"]').waitFor({ state: "visible" });
  assert.equal(await $('header [data-act^="replay"], #foot [data-act^="replay"], #foot .railReplay').count(), 0);
  assert.equal(await $("header #timer").isVisible(), true);
  assert.equal(await $('[data-act="bookmark"]').count(), 0);
  assert.match(await $('#page .primary[data-act="replay"]').innerText(), /Save replay/);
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
  await page.evaluate(() => window.receiveZipline("action", "replay"));
  await page.waitForFunction(() => !replayBusy);
  assert.deepEqual(captureRequests, ["bookmark", "replay", "replay"]);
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
  await $('#foot [data-act="quickStartReplay"]').waitFor({ state: "visible" });
  assert.equal(await $("main > header").isVisible(), false);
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
  assert.equal(await $("#autoUpload").count(), 0);
  assert(await $("#removeAfterUpload").isChecked());
  await $("#removeAfterUpload").uncheck();
  await expandAdvanced("uploadAdvanced", ["#defEnc", "#chunk"]);
  await $("#chunk").selectOption("1");
  await button("saveSettings").click();
  await page.waitForFunction(() =>
    S.settings.chunk === 1 && !S.settings.autoUpload && S.settings.removeAfterUpload === false);
  assert.equal(await $("#autoUpload").count(), 0);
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
  // Reset, Undo and Redo must cross the single-clip / sequence boundary.
  {
    const checkPieces = async (count) => {
      await page.waitForFunction((expected) =>
        document.querySelectorAll(".sequencePiece[data-piece]").length === expected, count);
      assert.equal(await $(".sequencePiece[data-piece]").count(), count);
    };
    await openSource();
    await page.evaluate(() => { document.querySelector("#viewer").currentTime = 4; });
    await page.waitForFunction(() => {
      const viewer = document.querySelector("#viewer");
      return viewer && !viewer.seeking && viewer.readyState >= 2 &&
        Math.abs(viewer.currentTime - 4) < 0.25;
    });
    await $("#splitSegment").click();
    await $("#sequencePanel").waitFor({ state: "visible" });
    await checkPieces(2);
    await $("#removeSegment").click();
    await checkPieces(1);
    await $("#undoEdit").click();
    await checkPieces(2);
    await $("#mergeClips").click();
    await $("#mergeTray").waitFor({ state: "visible" });
    const insertBefore = $('.mergeCard[data-clip-id] [data-insert="before"]').first();
    await insertBefore.waitFor({ state: "visible" });
    await insertBefore.click();
    await checkPieces(3);
    await page.waitForFunction(() => !document.querySelector("#mergeClips").disabled);
    await button("resetTrim", "#modal").click();
    await checkPieces(0);
    await $("#undoEdit").click();
    await checkPieces(3);
    await $("#redoEdit").click();
    await checkPieces(0);
    await button("close", "#modal").click();
    await $("#modal").waitFor({ state: "hidden" });
  }
  await openSource();
  assert.match(await $("#shareNote").innerText(), /full clip.*all audio tracks/i);
  assert.match(await $("#shareNote").getAttribute("title"), /microphone/i);
  assert.equal(requestCount, 0, "Imports and local copies must not upload automatically");
  await button("shareEdit").click();
  await $("#modal").waitFor({ state: "hidden" });
  assert.equal(await page.evaluate(() => tab), "library");
  await nav("transfers");
  await page.waitForFunction(
    () => document.querySelector(".transfer .jobStage")?.innerText === "Ready to share",
    {},
    { timeout: 30000 },
  );
  await page.waitForFunction(() => S.jobs.some((j) => j.remote?.id === "file-id" && j.stage === "Done"));
  assert.equal(notices.at(-1), "Your video is ready");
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
  assert.equal(await $(".card .clipProcessing").count(), 0, "Cloud previews stay independent of local jobs");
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
    assert(exportedBytes.equals(fs.readFileSync(out)));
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
  assert(fs.readFileSync(out).equals(exportedBytes), "A separate export must survive linked deletion");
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
  assert.equal(notices.at(-1), "Your video is ready");
  assert.equal(clipboard, "https://cdn.example.test/u/short.mp4");
  const hidden = await result("model");
  assert(!hidden.jobs[1].remote);
  console.log("Single-part upload, range reads and direct-MP4 fallback passed");
  // A share from the normal editor must send only the selected cut and audio.
  await nav("library");
  await openSource();
  await setGain(1, 50);
  assert.match(await $("#shareNote").innerText(), /selected clip and audio/i);
  assert(await button("shareEdit").isEnabled(), "Changing gain alone must allow edited sharing");
  const trackRows = $('#modal .trackChoice');
  assert.equal(await trackRows.count(), 2);
  for (const index of [1, 2]) {
    const row = $(`.trackChoice[data-index="${index}"]`);
    const mute = row.locator("button.trackMute");
    await row.waitFor({ state: "visible" });
    await mute.waitFor({ state: "visible" });
    assert.equal(await mute.isEnabled(), true, "Track mute must be enabled");
    assert.equal(await mute.getAttribute("aria-pressed"), "false");
    assert.equal(await $("#audio" + index).isChecked(), true);
    assert.equal(await $("#audio" + index).isVisible(), true);
    assert.equal(await $("#audio" + index).isEnabled(), true);
    assert.equal(await $("#volume" + index).isVisible(), true);
    assert.equal(await $("#volume" + index).isEnabled(), true);
  }
  assert.equal(await $("#volume1").inputValue(), "50");
  assert.equal(await $("#volume2").inputValue(), "100");
  const firstTrack = $('.trackChoice[data-index="1"]');
  const firstMute = firstTrack.locator("button.trackMute");
  const expectTrack1Mute = async (muted) => {
    assert.equal(await firstMute.getAttribute("aria-pressed"), String(muted));
    assert.equal(await firstTrack.evaluate((el) => el.classList.contains("is-muted")), muted);
    assert.equal(await $("#audio1").isChecked(), !muted, "Mute and checkbox must share one state");
    assert.equal(await $("#volume1").inputValue(), "50", "Mute must preserve track gain");
    assert.equal(await $("#audio2").isChecked(), true, "Muting one track must not mute another");
    assert.equal(await $("#volume2").inputValue(), "100");
    assert.equal(await $('#modal [data-act="playTrim"]').isEnabled(), true,
      "Trim, volume and mute changes must leave playback enabled");
  };
  await firstMute.click();
  await expectTrack1Mute(true);
  await page.keyboard.press("Control+z");
  await expectTrack1Mute(false);
  await page.keyboard.press("Control+y");
  await expectTrack1Mute(true);
  await $("#undoEdit").click();
  await expectTrack1Mute(false);
  await $("#redoEdit").click();
  await expectTrack1Mute(true);
  await firstMute.click();
  await expectTrack1Mute(false);
  await page.setViewportSize({ width: 920, height: 620 });
  for (const index of [1, 2]) {
    const row = $(`.trackChoice[data-index="${index}"]`);
    const mute = row.locator("button.trackMute");
    assert.equal(await row.isVisible(), true);
    assert.equal(await mute.isVisible(), true, "Compact viewport must keep track mute visible");
    assert.equal(await mute.isEnabled(), true, "Compact viewport must keep track mute enabled");
    assert.equal(await mute.evaluate((el) => {
      const row = el.closest(".trackChoice");
      if (!row) return false;
      const button = el.getBoundingClientRect(), bounds = row.getBoundingClientRect();
      return button.left >= bounds.left - 1 && button.right <= bounds.right + 1 &&
        button.top >= bounds.top - 1 && button.bottom <= bounds.bottom + 1;
    }), true, "Track mute must stay inside its track row");
  }
  await large();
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
  const priorJobs = hidden.jobs.map((j) => j.id);
  // A plain server may provide no preview endpoint and insufficient file
  // metadata to confirm a preview. Its published link must still be usable.
  const callsBeforeEdit = calls.length;
  omitPreviewSize = true;
  await button("shareEdit").click();
  await page.waitForFunction((ids) => S.jobs.some((j) => !ids.includes(j.id) && j.stage === "Done"),
    priorJobs, { timeout: 30000 });
  omitPreviewSize = false;
  const sharedEdit = (await result("model")).jobs.find((j) => !priorJobs.includes(j.id));
  assert.equal(sharedEdit.preview, "unconfirmed");
  assert(sharedEdit.remote?.url);
  assert.equal(calls.slice(callsBeforeEdit).filter((s) => s === "GET /api/user/files/short-id").length, 1);
  const editedBytes = Buffer.concat(uploads);
  const editedPath = path.join(run, "edited-upload.mp4");
  fs.writeFileSync(editedPath, editedBytes);
  checkVoiceOnly(editedPath);
  const editedMeta = JSON.parse(execFileSync("ffprobe", [
    "-v", "error", "-show_format", "-show_streams", "-of", "json", editedPath,
  ], { windowsHide: true }));
  assert(Math.abs(Number(editedMeta.format.duration) - 1) < 0.1);
  assert.deepEqual(editedMeta.streams.map((s) => s.codec_name), ["h264", "aac"]);
  assert(!Buffer.concat(uploads).equals(fs.readFileSync(input)), "Edit leaked the full recording");
  assert(fs.readFileSync(out).equals(exportedBytes), "Local export changed during sharing");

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
  await checkLightDismissal();
  await $('.card[data-file="r-game-59"] .poster').click();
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

  // Deleting a lower card must preserve the grid's scroll position.
  const scrollFiles = Array.from({ length: 48 }, (_, i) => ({
    id: "scroll-" + i,
    name: "scroll-" + i + ".mp4",
    originalName: "Scroll replay " + i + ".mp4",
    createdAt: new Date(Date.UTC(2026, 11, 27, 0, 0, -i)).toISOString(),
    type: "video/mp4", size: editedBytes.length, views: 0, favorite: false,
  }));
  await page.waitForFunction(() => loadingPages.size === 0 && selectedGame === "" && tab === "cloud");
  await page.evaluate(() => clearPageCache());
  gameFiles = scrollFiles;
  try {
    await button("refresh").click();
    await $('.card[data-file="r-scroll-47"]').waitFor({ state: "attached" });
    const initialScroll = await page.evaluate(() => {
      const page = document.querySelector("#page");
      const max = page.scrollHeight - page.clientHeight;
      page.scrollTop = Math.min(900, Math.max(0, max - 1));
      return { top: page.scrollTop, max };
    });
    assert(initialScroll.top > 500 && initialScroll.max > initialScroll.top,
      "Synthetic grid must provide a substantial nonzero scroll position");
    const deletedId = "r-scroll-35";
    const deletedCard = $('.card[data-file="' + deletedId + '"]');
    await deletedCard.evaluate((c) => c.scrollIntoView({ block: "center" }));
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
    await button("more", '.card[data-file="' + deletedId + '"]').click();
    await button("delete", "#popup").click();
    await $("#confirmDelete:enabled").waitFor();
    const beforeScroll = await page.evaluate(() => {
      const page = document.querySelector("#page");
      return { top: page.scrollTop, max: page.scrollHeight - page.clientHeight };
    });
    assert(beforeScroll.top > 500, "Delete review must retain a nonzero grid scroll position");
    const callsBeforeDelete = calls.length;
    await $("#confirmDelete").click();
    await page.waitForFunction((id) =>
      !deleteBusy && loadingPages.size === 0 && !document.querySelector("#page .loading") &&
      !document.querySelector('.card[data-file="' + id + '"]'), deletedId);
    assert.equal(await deletedCard.count(), 0);
    assert(calls.slice(callsBeforeDelete).includes("DELETE /api/user/files/scroll-35"));
    const afterScroll = await page.evaluate(() => {
      const page = document.querySelector("#page");
      return { top: page.scrollTop, max: page.scrollHeight - page.clientHeight };
    });
    const expectedScroll = Math.min(beforeScroll.top, afterScroll.max);
    assert(afterScroll.top > 0 && Math.abs(afterScroll.top - expectedScroll) <= 2,
      "Deletion must preserve scrollTop, clamped only to the new bottom");
  } finally {
    gameFiles = [];
  }
  console.log("Cloud Games, original names, pagination and filtered viewer navigation passed");

  // Track only fixture IDs. A reviewed batch must not grow when the page
  // changes, nor delete a file whose identity changed after the review.
  const testSelection = async () => {
    const row = (n) => $('.card[data-file="r-scroll-' + n + '"]');
    const chosen = () => $(".card.selected").count();
    const removed = () => calls.slice(before).filter((line) => line.startsWith("DELETE "));
    const before = calls.length;
    const types = ["video/mp4", "image/png", "audio/wav"];
    gameFiles = Array.from({ length: 62 }, (_, n) => ({
      id: "scroll-" + n, type: types[n % 3], originalName: "Batch sample " + n,
      name: n + "." + types[n % 3].split("/")[1],
      createdAt: new Date(Date.UTC(2026, 11, 1, 0, 0, -n)).toISOString(),
      size: n + 200, views: 0, favorite: false,
    }));
    try {
      // A lookup by the filename in a share link uses Zipline's second
      // search field. Returning to a cached, unfiltered grid must clear it.
      await button("refresh").click();
      await page.waitForFunction(() => cloud.total >= 62 && !loadingPages.size);
      await $("#query").fill("19.png");
      await page.waitForFunction(() => storedSearch && cloud.total === 1);
      await nav("library");
      await nav("cloud");
      await page.waitForFunction(() => !storedSearch && cloud.total >= 62 && !loadingPages.size);
      await button("selectMedia").click();
      assert(await button("selectAll").isVisible(), "Select works when returning from a link search");
      await button("exitSelection").click();

      const unfilteredGrid = await $(".mediaGrid").elementHandle();
      await $("#query").fill("Batch sample");
      await page.waitForFunction((grid) => !grid.isConnected, unfilteredGrid);
      await page.waitForFunction(() => cloud.total === 62 && !loadingPages.size);
      await row(0).waitFor();
      const mounted = await row(0).locator(".poster").elementHandle();
      await row(0).locator(".poster").click({ modifiers: ["Control"] });
      await row(3).click({ modifiers: ["Shift"] });
      assert.equal(await chosen(), 4);
      assert(await mounted.evaluate((el) => el.isConnected));
      assert.equal(await button("selectAll").innerText(), "Select page");
      await page.keyboard.press("Control+a");
      assert.equal(await chosen(), 60);
      await page.keyboard.press("Delete");
      await $("#confirmDelete:enabled").waitFor();
      assert.equal(await $(".batchFiles [role=listitem]").count(), 60);
      assert.match(await $("#deleteTitle").innerText(), /60 files from Zipline/);
      assert.equal(await page.evaluate(() => document.activeElement?.id), "cancelDelete");
      await page.keyboard.press("Escape");
      assert.equal(await chosen(), 60);
      assert.deepEqual(removed(), []);
      await button("next").click();
      await row(61).waitFor();
      assert.equal(await chosen(), 0);
      assert(await button("selectMedia").isVisible());
      await button("selectMedia").click();
      assert(await button("deleteSelected").isDisabled());
      await button("selectAll").click();
      assert.equal(await chosen(), 2);
      await button("deleteSelected").click();
      await $("#confirmDelete:enabled").click();
      await page.waitForFunction(() => cloudPage === 1 && !deleteBusy && cloud.total === 60);
      assert.deepEqual(removed(), [
        "DELETE /api/user/files/scroll-60", "DELETE /api/user/files/scroll-61",
      ]);

      await row(0).locator(".poster").click({ modifiers: ["Control"] });
      await row(3).click({ modifiers: ["Shift"] });
      await page.keyboard.press("Delete");
      await $("#confirmDelete:enabled").waitFor();
      gameFiles[2].userId = "someone-else";
      await $("#confirmDelete").click();
      await page.waitForFunction(() => !deleteBusy && cloud.total === 57);
      assert.deepEqual(removed().slice(2), [0, 1, 3].map((n) => "DELETE /api/user/files/scroll-" + n));
      assert.equal(await chosen(), 1);
      assert.equal(await row(2).locator(".fileCheck").getAttribute("aria-checked"), "true");
      await page.keyboard.press("Escape");
      await $('#page [data-act="filter"][data-id="image"]').click();
      await button("selectMedia").click();
      await button("selectAll").click();
      assert.equal(await chosen(), gameFiles.filter((f) => f.type === "image/png").length);
      await button("exitSelection").click();
      assert.equal(await chosen(), 0);
      await $('#page [data-act="filter"][data-id="all"]').click();
      assert.equal(removed().length, 5);
      // Hold the second file's metadata request until Stop has reached
      // the native worker. Only the first DELETE may reach the fixture.
      pausedRead = Promise.withResolvers();
      await row(5).locator(".poster").click({ modifiers: ["Control"] });
      await row(8).click({ modifiers: ["Shift"] });
      await button("deleteSelected").click();
      await $("#confirmDelete:enabled").click();
      await page.waitForFunction(() => document.querySelector("#deleteSummary")?.textContent === "1 of 4");
      await button("stopDeletion").click();
      await page.waitForFunction(() => !deleteBusy && cloud.total === 56);
      assert.deepEqual(removed().slice(5), ["DELETE /api/user/files/scroll-5"]);
      assert.equal(await chosen(), 3);
      await button("exitSelection").click();
    } finally {
      pausedRead?.resolve();
      pausedRead = null;
      gameFiles = [];
    }
    await $("#query").fill("");
    await page.waitForFunction(() => cloud.total <= 1 && !loadingPages.size);
    console.log("Batch selection, page scope, cancellation and partial deletion passed");
  };
  await testSelection();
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
  await $("#highlightToggle").waitFor();
  await $("#viewer").evaluate(video => { video.currentTime = 4; });
  await page.waitForFunction(() => Math.abs(document.querySelector("#viewer").currentTime - 4) < 0.25);
  await $("#splitSegment").click();
  await page.waitForFunction(() => document.querySelectorAll(".sequencePiece").length === 2);
  const draft = await page.evaluate(() => JSON.stringify(edit.sequenceState.parts));
  await button("account", "#modal").click();
  await $("#editor-token").fill("never-echo");
  await page.keyboard.press("Escape");
  await $("#editorAccount").waitFor({ state: "detached" });
  assert.equal(await page.evaluate(() => JSON.stringify(edit.sequenceState.parts)), draft);
  assert.equal(await page.evaluate(() => S.user), null);
  await button("close", "#modal").click();
  await $("#modal").waitFor({ state: "hidden" });
  await recordingPoster.click();
  await $("#highlightToggle").click();
  await $('[data-highlight-check="1"]').uncheck();
  assert.equal(await $("#exportHighlights").innerText(), "Export 2 highlights");
  assert.match(await $(".highlightSummary").innerText(), /separate files on this PC/i);
  assert.doesNotMatch(await $(".highlightSummary").innerText(), /upload|when you connect/i);
  await page.keyboard.press("Escape");
  await $("#modal").waitFor({ state: "hidden" });
  await nav("settings");
  await $('[data-act="section"][data-id="upload"]').click();
  assert.equal(await $("#autoUpload").count(), 0);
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
    const tone = measureTones(output);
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
  // A local batch reviews paths on this PC and never calls the server.
  await button("selectMedia").click();
  await button("selectAll").click();
  assert.equal(await $(".card.selected").count(), clips.length);
  await page.keyboard.press("Delete");
  await $("#confirmDelete:enabled").waitFor();
  assert.match(await $("#deleteTitle").innerText(), /3 files from this PC/);
  assert.match(await $("#deleteName").innerText(), /Recycle Bin/);
  assert.equal(await $(".batchFiles [role=listitem]").count(), clips.length);
  await $("#cancelDelete").click();
  await page.keyboard.press("Escape");
  assert.equal(await $(".card.selected").count(), 0);
  assert(fs.existsSync(input));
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
