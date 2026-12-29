const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const api = require("../ZPC-ui/sequence.js");
const { create, select, replace, split, insert, remove, move, duration } = api;

function part(overrides = {}) {
  return {
    id: "edit-source",
    start: 0,
    end: 1,
    audio: [1],
    volumes: { 1: 80 },
    ...overrides,
  };
}

function sequence(...parts) {
  let state = create(parts[0]);
  for (const p of parts.slice(1)) state = insert(state, p, "after");
  return state;
}

test("CommonJS and browser exports expose the same API object", () => {
  const source = fs.readFileSync(require.resolve("../ZPC-ui/sequence.js"), "utf8");
  const context = { module: { exports: null }, window: {} };
  vm.runInNewContext(source, context);
  assert.strictEqual(context.window.ZipSequence, context.module.exports);
  const browserState = context.module.exports.create(part());
  assert.equal(browserState.parts[0].id, "edit-source");
  assert.equal(browserState.parts[0].volumes[1], 80);
  assert.deepEqual(Object.keys(api).sort(), [
    "create",
    "duration",
    "insert",
    "move",
    "remove",
    "replace",
    "select",
    "split",
  ]);
  for (const name of Object.keys(api)) {
    assert.equal(typeof context.module.exports[name], "function");
  }
  const browser = { window: {} };
  vm.runInNewContext(source, browser);
  assert.equal(typeof browser.window.ZipSequence.create, "function");
});

test("create copies the part and its nested mix data", () => {
  const source = part({ audio: [2, 0], volumes: { 2: 35, 0: 100 } });
  const state = create(source);
  assert.equal(state.index, 0);
  assert.equal(state.parts.length, 1);
  assert.deepEqual(state.parts[0], source);
  assert.notStrictEqual(state.parts[0], source);
  assert.notStrictEqual(state.parts[0].audio, source.audio);
  assert.notStrictEqual(state.parts[0].volumes, source.volumes);
  source.audio.push(3);
  source.volumes[2] = 0;
  source.start = 9;
  assert.deepEqual(state.parts[0].audio, [2, 0]);
  assert.equal(state.parts[0].volumes[2], 35);
  assert.equal(state.parts[0].start, 0);
});

test("select changes only the index and deeply copies every row", () => {
  const state = sequence(
    part({ id: "edit-a" }),
    part({ id: "edit-b", start: 1, end: 2 }),
    part({ id: "edit-c", start: 2, end: 3 }),
  );
  const before = structuredClone(state);
  const selected = select(state, 1);
  assert.equal(selected.index, 1);
  assert.deepEqual(selected.parts, state.parts);
  assert.deepEqual(state, before);
  for (let i = 0; i < state.parts.length; i++) {
    assert.notStrictEqual(selected.parts[i], state.parts[i]);
    assert.notStrictEqual(selected.parts[i].audio, state.parts[i].audio);
    assert.notStrictEqual(selected.parts[i].volumes, state.parts[i].volumes);
  }
  selected.parts[0].volumes[1] = 0;
  assert.equal(state.parts[0].volumes[1], 80);
  for (const i of [-1, 3, 0.5, NaN, Infinity, "1", null, undefined]) {
    assert.throws(() => select(state, i), /index/i);
  }
});

test("replace swaps only the selected row and copies the replacement", () => {
  const state = select(
    sequence(part({ id: "edit-a" }), part({ id: "edit-b", start: 1, end: 2 })),
    1,
  );
  const before = structuredClone(state);
  const replacement = part({
    id: "edit-new",
    start: 4,
    end: 5,
    audio: [3],
    volumes: { 3: 0 },
  });
  const next = replace(state, replacement);
  assert.equal(next.index, 1);
  assert.deepEqual(next.parts[0], state.parts[0]);
  assert.deepEqual(next.parts[1], replacement);
  assert.deepEqual(state, before);
  assert.notStrictEqual(next.parts[1].audio, replacement.audio);
  assert.notStrictEqual(next.parts[1].volumes, replacement.volumes);
  replacement.audio.push(4);
  replacement.volumes[3] = 100;
  assert.deepEqual(next.parts[1].audio, [3]);
  assert.equal(next.parts[1].volumes[3], 0);
});

test("split inserts and selects the right half with independent mix copies", () => {
  const state = select(
    sequence(
      part({ start: 0.25, end: 1.25, audio: [2, 5], volumes: { 2: 30, 5: 90 } }),
      part({ id: "edit-other", start: 2, end: 3 }),
    ),
    0,
  );
  const before = structuredClone(state);
  const next = split(state, 0.75);
  assert.equal(next.parts.length, 3);
  assert.equal(next.index, 1);
  assert.deepEqual(next.parts[0], {
    id: "edit-source",
    start: 0.25,
    end: 0.75,
    audio: [2, 5],
    volumes: { 2: 30, 5: 90 },
  });
  assert.deepEqual(next.parts[1], {
    id: "edit-source",
    start: 0.75,
    end: 1.25,
    audio: [2, 5],
    volumes: { 2: 30, 5: 90 },
  });
  assert.deepEqual(next.parts[2], state.parts[1]);
  assert.deepEqual(state, before);
  const [left, right] = next.parts;
  assert.notStrictEqual(left.audio, right.audio);
  assert.notStrictEqual(left.volumes, right.volumes);
  right.audio.push(7);
  right.volumes[2] = 99;
  assert.deepEqual(left.audio, [2, 5]);
  assert.equal(left.volumes[2], 30);
  assert.deepEqual(state.parts[0].audio, [2, 5]);
  assert.equal(state.parts[0].volumes[2], 30);
});

test("remove deletes a selected split half and cannot remove the final part", () => {
  const original = create(part());
  const splitState = split(original, 0.5);
  const next = remove(splitState);
  assert.equal(next.parts.length, 1);
  assert.equal(next.index, 0);
  assert.equal(next.parts[0].start, 0);
  assert.equal(next.parts[0].end, 0.5);
  assert.equal(splitState.parts.length, 2);
  assert.throws(() => remove(original), /final part/i);
});

test("remove selects the nearest remaining row after middle and last removals", () => {
  const state = sequence(
    part({ id: "edit-a" }),
    part({ id: "edit-b", start: 1, end: 2 }),
    part({ id: "edit-c", start: 2, end: 3 }),
  );
  const middle = remove(select(state, 1));
  assert.deepEqual(middle.parts.map((p) => p.id), ["edit-a", "edit-c"]);
  assert.equal(middle.index, 1);
  const last = remove(select(state, 2));
  assert.deepEqual(last.parts.map((p) => p.id), ["edit-a", "edit-b"]);
  assert.equal(last.index, 1);
  assert.equal(state.parts.length, 3);
});

test("insert before and after selects the new row without mutating the source", () => {
  const state = select(
    sequence(part({ id: "edit-a" }), part({ id: "edit-c", start: 2, end: 3 })),
    0,
  );
  const beforeSource = part({ id: "edit-b", start: 1, end: 2 });
  const before = insert(state, beforeSource, "before");
  assert.deepEqual(before.parts.map((p) => p.id), ["edit-b", "edit-a", "edit-c"]);
  assert.equal(before.index, 0);
  assert.notStrictEqual(before.parts[0].audio, beforeSource.audio);
  assert.notStrictEqual(before.parts[0].volumes, beforeSource.volumes);
  const after = insert(state, part({ id: "edit-b", start: 1, end: 2 }), "after");
  assert.deepEqual(after.parts.map((p) => p.id), ["edit-a", "edit-b", "edit-c"]);
  assert.equal(after.index, 1);
  assert.deepEqual(state.parts.map((p) => p.id), ["edit-a", "edit-c"]);
  assert.equal(state.index, 0);
  for (const side of ["middle", "", null, undefined, 0]) {
    assert.throws(() => insert(state, part(), side), /side/i);
  }
});

test("repeated source ids still edit distinct row positions", () => {
  let state = create(part({ id: "edit-shared", start: 0, end: 1 }));
  state = insert(state, part({ id: "edit-shared", start: 1, end: 2 }), "after");
  state = insert(state, part({ id: "edit-shared", start: 2, end: 3 }), "before");
  assert.deepEqual(state.parts.map((p) => p.start), [0, 2, 1]);
  assert.equal(state.index, 1);
  const replaced = replace(
    select(state, 2),
    part({ id: "edit-shared", start: 8, end: 9 }),
  );
  assert.deepEqual(replaced.parts.map((p) => p.start), [0, 2, 8]);
  const removed = remove(state);
  assert.deepEqual(removed.parts.map((p) => p.start), [0, 1]);
  assert.equal(removed.index, 1);
});

test("move reorders by index and rejects invalid deltas and targets", () => {
  const state = select(
    sequence(
      part({ id: "edit-a" }),
      part({ id: "edit-b", start: 1, end: 2 }),
      part({ id: "edit-c", start: 2, end: 3 }),
      part({ id: "edit-d", start: 3, end: 4 }),
    ),
    1,
  );
  const before = structuredClone(state);
  const next = move(state, 2);
  assert.deepEqual(next.parts.map((p) => p.id), ["edit-a", "edit-c", "edit-d", "edit-b"]);
  assert.equal(next.index, 3);
  assert.deepEqual(state, before);
  const back = move(next, -3);
  assert.deepEqual(back.parts.map((p) => p.id), ["edit-b", "edit-a", "edit-c", "edit-d"]);
  assert.equal(back.index, 0);
  const same = move(state, 0);
  assert.deepEqual(same, state);
  assert.notStrictEqual(same.parts, state.parts);
  for (const delta of [0.5, NaN, Infinity, "1", null, undefined]) {
    assert.throws(() => move(state, delta), /integer/i);
  }
  for (const delta of [-2, 3]) assert.throws(() => move(state, delta), /bounds/i);
});

test("duration sums every part and rejects a non-finite total", () => {
  const state = sequence(
    part({ start: 0, end: 0.5, audio: [], volumes: {} }),
    part({ id: "edit-b", start: 2, end: 3.25 }),
    part({ id: "edit-c", start: 4, end: 6 }),
  );
  assert.equal(duration(state), 3.75);
  const huge = {
    parts: [
      part({ end: Number.MAX_VALUE }),
      part({ id: "edit-huge", end: Number.MAX_VALUE }),
    ],
    index: 0,
  };
  assert.throws(() => duration(huge), /finite/i);
});

test("undo snapshots stay isolated from later edits and output mutation", () => {
  const snapshot = create(part({ audio: [1, 2], volumes: { 1: 80, 2: 60 } }));
  const expected = structuredClone(snapshot);
  const edited = split(snapshot, 0.5);
  edited.parts[0].audio.push(3);
  edited.parts[0].volumes[1] = 0;
  edited.parts[1].audio.length = 0;
  edited.parts[1].volumes[2] = 100;
  assert.deepEqual(snapshot, expected);
  const restored = select(snapshot, 0);
  snapshot.parts[0].audio.push(4);
  snapshot.parts[0].volumes[1] = 10;
  assert.deepEqual(restored, expected);
});

test("32-part cap applies to insert and split and state validation", () => {
  let state = create(part({ id: "edit-0" }));
  for (let i = 1; i < 32; i++) {
    state = insert(state, part({ id: `edit-${i}`, start: i, end: i + 1 }), "after");
  }
  assert.equal(state.parts.length, 32);
  assert.equal(state.index, 31);
  const before = structuredClone(state);
  assert.throws(() => insert(state, part({ id: "edit-extra" }), "after"), /32/);
  assert.throws(() => insert(state, part({ id: "edit-extra" }), "before"), /32/);
  assert.throws(() => split(state, 31.5), /32/);
  assert.deepEqual(state, before);
  const tooMany = {
    parts: Array.from({ length: 33 }, (_, i) => part({ id: `edit-${i}`, start: i, end: i + 1 })),
    index: 0,
  };
  assert.throws(() => duration(tooMany), /32/);
});

test("0.05 second minimum allows decimal slack but rejects shorter pieces", () => {
  assert.equal(create(part({ start: 0, end: 0.05 })).parts[0].end, 0.05);
  assert.equal(create(part({ start: 0.25, end: 0.3 })).parts[0].start, 0.25);
  const decimalSplit = split(create(part({ start: 0.25, end: 1 })), 0.3);
  assert.equal(decimalSplit.parts[0].end, 0.3);
  assert.throws(() => create(part({ start: 0, end: 0.049 })), /0\.05/);
  assert.throws(() => create(part({ start: 0, end: 0.049999998 })), /0\.05/);
  const state = create(part({ start: 0, end: 0.2 }));
  assert.throws(() => split(state, 0.049), /0\.05/);
  assert.throws(() => split(state, 0.151), /0\.05/);
  assert.throws(() => split(state, 0), /0\.05/);
  assert.throws(() => split(state, 0.2), /0\.05/);
  const exact = split(create(part({ start: 0, end: 0.1 })), 0.05);
  assert.equal(exact.parts[0].end - exact.parts[0].start, 0.05);
  assert.equal(exact.parts[1].end - exact.parts[1].start, 0.05);
});

test("silent parts accept empty audio and still reject unknown volume keys", () => {
  const state = create(part({ audio: [], volumes: {} }));
  assert.deepEqual(state.parts[0].audio, []);
  assert.deepEqual(state.parts[0].volumes, {});
  const halves = split(state, 0.5);
  assert.deepEqual(halves.parts[0].audio, []);
  assert.deepEqual(halves.parts[1].audio, []);
  assert.notStrictEqual(halves.parts[0].audio, halves.parts[1].audio);
  assert.notStrictEqual(halves.parts[0].volumes, halves.parts[1].volumes);
  assert.equal(duration(state), 1);
  assert.throws(() => create(part({ audio: [], volumes: { 0: 100 } })), /volumes/i);
});

test("audio and volume bounds accept canonical safe integer stream IDs", () => {
  const max = Number.MAX_SAFE_INTEGER;
  const volumes = Object.assign(Object.create(null), { 0: 0, [max]: 100 });
  const state = create(part({ audio: [0, max], volumes }));
  assert.deepEqual(state.parts[0].audio, [0, max]);
  assert.deepEqual(state.parts[0].volumes, { 0: 0, [max]: 100 });
});

test("invalid part objects, ids, and times throw useful errors", () => {
  for (const value of [null, [], "part", 4, new Date()]) {
    assert.throws(() => create(value), /plain object/i);
  }
  for (const id of ["", null, 7, "edit-bad\n", "edit-bad\u007f"]) {
    assert.throws(() => create(part({ id })), /id/i);
  }
  for (const start of [NaN, Infinity, -Infinity, -0.01, "0"]) {
    assert.throws(() => create(part({ start })), /times/i);
  }
  for (const end of [NaN, Infinity, -Infinity, -1, "1"]) {
    assert.throws(() => create(part({ end })), /times/i);
  }
  assert.throws(() => create(part({ start: 2, end: 1 })), /times/i);
});

test("invalid audio arrays and volume maps throw useful errors", () => {
  for (const audio of [
    null,
    {},
    [0, 0],
    [-1],
    [0.5],
    [NaN],
    [Infinity],
    [Number.MAX_SAFE_INTEGER + 1],
    ["0"],
  ]) {
    assert.throws(() => create(part({ audio, volumes: {} })), /audio/i);
  }
  class Volumes {}
  for (const volumes of [
    null,
    undefined,
    [],
    "volumes",
    4,
    new Date(),
    new Volumes(),
    { 2: 50 },
    { 1: 50, 2: 50 },
    { "01": 50 },
    { "1.0": 50 },
    { "1e0": 50 },
    { 1: 0.5 },
    { 1: NaN },
    { 1: Infinity },
    { 1: -1 },
    { 1: 101 },
    { 1: "50" },
  ]) {
    assert.throws(() => create(part({ volumes })), /volumes/i);
  }
  assert.throws(() => create(part({ audio: [0], volumes: { "-0": 50 } })), /volumes/i);
});

test("split rejects non-finite positions and every operation validates state", () => {
  const state = create(part());
  for (const at of [NaN, Infinity, -Infinity, "0.5", null, undefined]) {
    assert.throws(() => split(state, at), /finite/i);
  }
  const operations = [
    () => select(null, 0),
    () => replace(null, part()),
    () => split(null, 0.5),
    () => insert(null, part(), "after"),
    () => remove(null),
    () => move(null, 1),
    () => duration(null),
  ];
  for (const operation of operations) assert.throws(operation, /state/i);
  for (const index of [-1, 1, 0.5, NaN, Infinity, "0", null]) {
    assert.throws(() => duration({ parts: [part()], index }), /index/i);
  }
  assert.throws(() => duration({ parts: [], index: 0 }), /1 to 32/);
  assert.throws(() => duration({ parts: [part({ id: "" })], index: 0 }), /id/i);
});
