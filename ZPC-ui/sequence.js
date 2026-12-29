"use strict";

(() => {
  const MAX_PARTS = 32;
  const MIN_PART = 0.05;
  const TIME_SLACK = 1e-9;
  const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;

  function plain(value) {
    if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
    const proto = Object.getPrototypeOf(value);
    return proto === null || Object.getPrototypeOf(proto) === null;
  }

  function validatePart(part) {
    if (!plain(part)) throw Error("Part must be a plain object.");
    if (typeof part.id !== "string" || !part.id.length || CONTROL.test(part.id))
      throw Error("Part id must be a non-empty string without control characters.");
    if (
      !Number.isFinite(part.start) ||
      !Number.isFinite(part.end) ||
      part.start < 0 ||
      part.end - part.start < MIN_PART - TIME_SLACK
    )
      throw Error("Part times must be finite with start >= 0 and length >= 0.05 seconds.");
    if (!Array.isArray(part.audio)) throw Error("Part audio must be an array.");
    const audio = new Set();
    for (const id of part.audio) {
      if (!Number.isSafeInteger(id) || id < 0 || audio.has(id))
        throw Error("Part audio must contain unique non-negative safe integers.");
      audio.add(id);
    }
    if (!plain(part.volumes)) throw Error("Part volumes must be a plain object.");
    const tracks = new Set(part.audio.map((id) => String(id)));
    for (const [id, level] of Object.entries(part.volumes)) {
      if (!tracks.has(id) || !Number.isInteger(level) || level < 0 || level > 100)
        throw Error("Part volumes must map canonical selected stream IDs to integers from 0 to 100.");
    }
  }

  function copyPart(part) {
    return {
      id: part.id,
      start: part.start,
      end: part.end,
      audio: [...part.audio],
      volumes: { ...part.volumes },
    };
  }

  function validatedCopy(part) {
    validatePart(part);
    return copyPart(part);
  }

  function validateState(state) {
    if (
      !plain(state) ||
      !Array.isArray(state.parts) ||
      state.parts.length < 1 ||
      state.parts.length > MAX_PARTS
    )
      throw Error(`State must contain 1 to ${MAX_PARTS} parts.`);
    if (!Number.isInteger(state.index) || state.index < 0 || state.index >= state.parts.length)
      throw Error("State index must be an integer within the parts bounds.");
    for (const part of state.parts) validatePart(part);
  }

  function copyState(state) {
    validateState(state);
    return { parts: state.parts.map(copyPart), index: state.index };
  }

  function create(part) {
    return { parts: [validatedCopy(part)], index: 0 };
  }

  function select(state, i) {
    validateState(state);
    if (!Number.isInteger(i) || i < 0 || i >= state.parts.length)
      throw Error("Selected index must be an integer within the parts bounds.");
    return { parts: state.parts.map(copyPart), index: i };
  }

  function replace(state, part) {
    const next = copyState(state);
    next.parts[next.index] = validatedCopy(part);
    return next;
  }

  function split(state, at) {
    const next = copyState(state);
    if (next.parts.length >= MAX_PARTS) throw Error(`Cannot exceed ${MAX_PARTS} parts.`);
    if (!Number.isFinite(at)) throw Error("Split position must be finite.");
    const part = next.parts[next.index];
    if (at - part.start < MIN_PART - TIME_SLACK || part.end - at < MIN_PART - TIME_SLACK)
      throw Error("Split must leave at least 0.05 seconds on each side.");
    const right = copyPart(part);
    part.end = at;
    right.start = at;
    next.parts.splice(next.index, 1, part, right);
    next.index += 1;
    return next;
  }

  function insert(state, part, side) {
    const next = copyState(state);
    if (side !== "before" && side !== "after")
      throw Error("Insert side must be 'before' or 'after'.");
    if (next.parts.length >= MAX_PARTS) throw Error(`Cannot exceed ${MAX_PARTS} parts.`);
    const at = side === "before" ? next.index : next.index + 1;
    next.parts.splice(at, 0, validatedCopy(part));
    next.index = at;
    return next;
  }

  function remove(state) {
    const next = copyState(state);
    if (next.parts.length <= 1) throw Error("Cannot remove the final part.");
    next.parts.splice(next.index, 1);
    next.index = Math.min(next.index, next.parts.length - 1);
    return next;
  }

  function move(state, delta) {
    const next = copyState(state);
    if (!Number.isInteger(delta)) throw Error("Move delta must be an integer.");
    const target = next.index + delta;
    if (target < 0 || target >= next.parts.length) throw Error("Move target is out of bounds.");
    const [part] = next.parts.splice(next.index, 1);
    next.parts.splice(target, 0, part);
    next.index = target;
    return next;
  }

  function duration(state) {
    validateState(state);
    let total = 0;
    for (const part of state.parts) total += part.end - part.start;
    if (!Number.isFinite(total)) throw Error("Total duration must be finite.");
    return total;
  }

  const api = { create, select, replace, split, insert, remove, move, duration };
  if (typeof module !== "undefined") module.exports = api;
  if (typeof window !== "undefined") window.ZipSequence = api;
})();
