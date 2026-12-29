const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const read = (file) => fs.readFileSync(path.join(__dirname, "..", file), "utf8");
const app = read("ZPC-ui/app.js");
const windows = read("ZPControl/src/windows.rs");
const core = read("ZPControl/src/core.rs");

const settingValue = (source, key) => {
  const match = source.match(new RegExp(`"${key}"\\s*:\\s*"([^"]*)"`));
  return match?.[1];
};

const registeredAction = (source, key) => {
  const match = source.match(new RegExp(`\\(\\s*"${key}"\\s*,\\s*"([^"]+)"\\s*\\)`));
  return match?.[1];
};

test("start replay has an independent default shortcut", () => {
  assert.equal(settingValue(core, "startReplayKey"), "Ctrl+Shift+F8");
  assert.equal(settingValue(core, "replayKey"), "Ctrl+Shift+F10");
  assert.notEqual(settingValue(core, "startReplayKey"), settingValue(core, "replayKey"));
});

test("Windows registers start replay separately from replay", () => {
  assert.equal(registeredAction(windows, "startReplayKey"), "startReplay");
  assert.equal(registeredAction(windows, "replayKey"), "replay");
});

test("UI exposes separate shortcut fields", () => {
  const fields = app.match(/const\s+shortcutFields\s*=\s*\(\)\s*=>\s*\[([\s\S]*?)\];/);
  assert.ok(fields, "shortcutFields declaration");
  assert.match(fields[1], /\[\s*["']replayKey["']\s*,/);
  assert.match(fields[1], /\[\s*["']startReplayKey["']\s*,/);
  assert.match(fields[1], /\[\s*["']replayKey["']\s*,\s*["']Save instant replay["']\s*\]/);
  assert.match(fields[1], /\[\s*["']startReplayKey["']\s*,\s*["']Start or stop instant replay["']\s*\]/);
});

test("UI routes start replay to startReplayShortcut and replay to saveReplay", () => {
  assert.match(app, /case\s+["']startReplay["']\s*:\s*return\s+[^;]*\bstartReplayShortcut\s*\(/);
  assert.match(app, /case\s+["']replay["']\s*:\s*return\s+saveReplay\s*\(/);

  const receive = app.slice(app.indexOf("function receive("), app.indexOf("window.receiveZipline"));
  assert.match(receive, /case\s+["']action["']\s*:/);
  assert.match(receive, /\baction\(\s*v\s*,\s*""\s*\)/);
});

test("startReplay action routes manual clicks and hotkeys by state", async (t) => {
  const startCase = app.match(/case\s+["']startReplay["']\s*:\s*return\s+([^;]+);/);
  assert.ok(startCase, "startReplay action case");
  const toggle = app.slice(
    app.indexOf("async function toggleReplayAction("),
    app.indexOf("async function startReplayShortcut(")
  );
  assert.match(toggle, /!capture\.replay/);
  assert.match(toggle, /stopCapture\(\{\s*replayOnly:\s*true,\s*started:\s*capture\.started\s*\}\)/);

  const stop = app.slice(
    app.indexOf("async function stopCapture("),
    app.indexOf("function rename(")
  );
  assert.match(stop, /payload\.replayOnly\s*!==\s*true/);
  assert.match(stop, /!capture\.replay/);
  assert.match(stop, /payload\.started\s*!==\s*capture\.started/);

  const run = async ({ target = "", source = "", capture = null }) => {
    const calls = [];
    const context = {
      target,
      capture,
      listening: false,
      capBusy: false,
      replayBusy: false,
      $: (selector) => selector === "#source" ? { value: source } : null,
      startCapture: (replay) => calls.push(["startCapture", replay]),
      startReplayShortcut: () => calls.push(["startReplayShortcut"]),
      stopCapture: (payload) => calls.push(["stopCapture", { ...payload }]),
    };
    await vm.runInNewContext(`${toggle}\n(${startCase[1]})`, context);
    return calls;
  };

  const scenarios = [
    {
      name: "manual start uses selected source",
      input: { target: "click", source: "display:1" },
      expected: [["startCapture", true]],
    },
    {
      name: "manual start without source falls back to shortcut",
      input: { target: "click" },
      expected: [["startReplayShortcut"]],
    },
    {
      name: "idle hotkey uses shortcut despite selected source",
      input: { source: "display:1" },
      expected: [["startReplayShortcut"]],
    },
    {
      name: "active replay hotkey stops replay only",
      input: { capture: { replay: true, started: 123 } },
      expected: [["stopCapture", { replayOnly: true, started: 123 }]],
    },
    {
      name: "active full recording hotkey is ignored",
      input: { capture: { replay: false, started: 456 } },
      expected: [],
    },
  ];

  for (const scenario of scenarios) {
    await t.test(scenario.name, async () => {
      assert.deepEqual(await run(scenario.input), scenario.expected);
    });
  }
});

test("receive dispatches plain-string actions and ignores repeated objects", () => {
  const source = app.slice(
    app.indexOf("function receive("),
    app.indexOf("window.receiveZipline")
  );
  const calls = [];
  const context = {
    S: {},
    inTray: false,
    document: { hidden: false },
    listening: null,
    go: (fn) => fn(),
    action: (key, id) => calls.push([key, id]),
  };
  const receive = vm.runInNewContext(`${source}\nreceive;`, context);

  receive("action", "startReplay");
  receive("action", "replay");
  receive("action", { repeat: true });

  assert.deepEqual(calls, [["startReplay", ""], ["replay", ""]]);
});
