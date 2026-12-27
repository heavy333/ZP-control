const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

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
});

test("UI routes start replay to startReplayShortcut and replay to saveReplay", () => {
  assert.match(app, /case\s+["']startReplay["']\s*:\s*return\s+[^;]*\bstartReplayShortcut\s*\(/);
  assert.match(app, /case\s+["']replay["']\s*:\s*return\s+saveReplay\s*\(/);

  const receive = app.slice(app.indexOf("function receive("), app.indexOf("window.receiveZipline"));
  assert.match(receive, /case\s+["']action["']\s*:/);
  assert.match(receive, /\baction\(\s*v\s*,\s*""\s*\)/);
});
