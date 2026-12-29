// Run from the repository root after publishing a release. See wiki/Releasing.md.
import { readFileSync, writeFileSync } from "node:fs";

const packages = ["ZP-control-Setup.exe", "ZP-control-Windows-x64.zip"];
const releases = [];
if (process.argv.includes("--stdin")) {
  releases.push(...JSON.parse(readFileSync(0, "utf8")).flat());
} else {
  for (let page = 1; ; page++) {
    const response = await fetch(`https://api.github.com/repos/heavy333/ZP-control/releases?per_page=100&page=${page}`);
    if (!response.ok) throw Error(`GitHub returned ${response.status}`);
    const batch = await response.json();
    releases.push(...batch);
    if (batch.length < 100) break;
  }
}

// GitHub reports lifetime asset counts. Each point belongs to one release,
// including downloads made after a newer version came out.
const points = releases
  .filter(r => !r.draft && !r.prerelease && /^v\d{1,5}\.\d{1,5}\.\d{1,5}$/.test(r.tag_name))
  .map(r => {
    const assets = r.assets.filter(a => packages.includes(a.name));
    if (!assets.length || assets.some(a => !Number.isSafeInteger(a.download_count) || a.download_count < 0))
      throw Error(`Check Windows assets for ${r.tag_name}`);
    return {
      tag: r.tag_name, date: Date.parse(r.published_at),
      count: assets.reduce((n, a) => n + a.download_count, 0),
    };
  })
  .sort((a, b) => a.date - b.date)
  .slice(-10);
if (points.length < 2 || points.some(p => !Number.isFinite(p.date)))
  throw Error("Need at least two published releases with dates.");

const date = new Date().toISOString().slice(0, 10);
const { max, ceil, round } = Math;
const step = max(1, ceil(max(...points.map(p => p.count)) / 4));
const y = value => round(276 - value * 44 / step);
const x = i => round(72 + i * 780 / (points.length - 1));
const data = points.map(p => p.tag + " " + p.count).join(", ");
const grid = Array.from({ length: 5 }, (_, i) => {
  const cy = y(i * step);
  return `<path d="M56 ${cy} q390 ${(i % 3) - 1} 813 0" class="grid"/>
    <text x="44" y="${cy + 5}" text-anchor="end" class="muted small">${i * step}</text>`;
});

// Slightly curved pencil strokes. Both ends land on the exact data points.
let line = `M${x(0)} ${y(points[0].count)}`;
const markers = points.map((point, i) => {
  const cx = x(i), cy = y(point.count);
  if (i) {
    const midX = round((x(i - 1) + cx) / 2);
    const midY = round((y(points[i - 1].count) + cy) / 2);
    line += ` Q${midX - 2} ${midY + (i % 2 ? 3 : -3)} ${cx} ${cy}`;
  }
  return `<g text-anchor="middle" transform="translate(${cx},0)">
      <text y="306" class="small">${point.tag}</text>
      <g transform="translate(0,${cy}) rotate(${i % 2 ? 3 : -3})">
        <path class="point" d="M-1 -6 C8 -7 8 6 1 6 C-8 7 -9 -5 0 -6 Z"/>
        <text y="-15" class="amount">${point.count}</text>
      </g>
    </g>`;
});
const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="920" height="336" viewBox="0 0 920 336" role="img" aria-labelledby="title description">
  <title id="title">Windows downloads by release</title>
  <desc id="description">Installer and portable ZIP downloads as of ${date} UTC. ${data}.</desc>
  <style>
    text { font-family: system-ui, 'Segoe UI', sans-serif; fill: #242744 }
    .paper { fill: #f9faff; stroke: #dadcec }
    .small { font-size: 15px }
    .muted { fill: #545d78 }
    .amount { font-size: 17px; font-weight: 650; paint-order: stroke; stroke: #f9faff; stroke-width: 6px; stroke-linejoin: round }
    .grid { stroke: #cdd1e7; stroke-dasharray: 4 6 }
    .ink { stroke: #5655b8 }
    .point { stroke: #45469d; stroke-width: 3; fill: #fff }
    @media (prefers-color-scheme: dark) {
      text { fill: #f1f3fc }
      .paper { fill: #101523; stroke: #2b3450 }
      .muted { fill: #b6bfd0 }
      .amount { stroke: #101523 }
      .grid { stroke: #35405c }
      .ink { stroke: #aaaafa }
      .point { stroke: #bbbaff; fill: #181c28 }
    }
  </style>
  <defs>
    <linearGradient id="wash" x1="0" y1="0" x2="0" y2="1">
      <stop stop-color="#8786e1" stop-opacity=".28"/>
      <stop offset="1" stop-color="#8786e1" stop-opacity=".015"/>
    </linearGradient>
  </defs>
  <rect x="1" y="1" width="918" height="334" rx="14" class="paper"/>
  <text x="34" y="41" font-size="23" font-weight="650">Downloads by release</text>
  <path d="M34 51 Q131 47 275 51 Q150 50 61 54" fill="none" stroke-width="2" class="ink" opacity=".8" stroke-linecap="round"/>
  <text x="881" y="40" class="muted small" text-anchor="end">Setup + Portable · ${date}</text>
  <g fill="none">
    ${grid.join("\n    ")}
    <path d="${line} V276 H${x(0)} Z" fill="url(#wash)"/>
    <path d="${line}" class="ink" stroke-width="3.5" stroke-linejoin="round"/>
    <path d="${line}" class="ink" stroke-width="1" transform="translate(-1 1.8)" opacity=".55"/>
    ${markers.join("\n    ")}
  </g>
</svg>
`;
writeFileSync(new URL("../resources/Downloads.svg", import.meta.url), svg);
console.log(`${date} UTC, ${data}`);
