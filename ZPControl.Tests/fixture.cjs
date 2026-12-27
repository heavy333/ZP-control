// Optional visual fixture. This original scene and the generated video are never installed in the app.
const { chromium } = require("playwright-core");
const path = require("node:path");
const fs = require("node:fs");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
function drawScene(frame) {
  let canvas = document.querySelector("canvas");
  if (!canvas) {
    canvas = document.createElement("canvas");
    canvas.width = 1280;
    canvas.height = 720;
    document.body.appendChild(canvas);
  }
  const g = canvas.getContext("2d", { alpha: false });
  const t = frame / 30;
  const horizon = 335,
    cx = 654 + Math.sin(t * 0.8) * 83;
  const C = (v) => (g.fillStyle = v);
  function rect(x, y, w, h, c) {
    C(c);
    g.fillRect(x, y, w, h);
  }
  function poly(c, ...p) {
    C(c);
    g.beginPath();
    g.moveTo(...p[0]);
    for (const q of p.slice(1)) g.lineTo(...q);
    g.closePath();
    g.fill();
  }
  function line(c, x, y, u, v, w) {
    g.lineWidth = w;
    g.strokeStyle = c;
    g.beginPath();
    g.moveTo(x, y);
    g.lineTo(u, v);
    g.stroke();
  }
  function grad(y0, y1, colors) {
    const m = g.createLinearGradient(0, y0, 0, y1);
    colors.forEach((s, i) => m.addColorStop(i / (colors.length - 1), s));
    return m;
  }
  function glow(x, y, r, center, edge) {
    const k = g.createRadialGradient(x, y, 0, x, y, r);
    k.addColorStop(0, center);
    k.addColorStop(1, edge);
    rect(x - r, y - r, r * 2, r * 2, k);
  }
  function disk(x, y, r, c) {
    C(c);
    g.beginPath();
    g.arc(x, y, r, 0, Math.PI * 2);
    g.fill();
  }
  function label(x, y, size, str, c, align = "left") {
    g.font = "italic 850 " + size + "px Arial, sans-serif";
    g.textAlign = align;
    C(c);
    g.fillText(str, x, y);
  }
  let seed = 8123;
  const random = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  };
  rect(0, 0, 1280, 720, grad(0, 365, ["#30215b", "#765498", "#e17190", "#ffa573", "#ffda7c"]));
  for (let i = 0; i < 94; i++) disk(random() * 1280, random() * 175, random() * 1.25, "#ffc9ce80");
  const sunX = 806 + 6 * Math.cos(t);
  glow(sunX, 213, 330, "#ffb464ce", "#ffb46400");
  disk(sunX, 213, 98, grad(110, 290, ["#fffde0", "#fff3ac", "#ffb161"]));
  for (let i = 0; i < 8; i++) {
    const y = 213 + i * 10;
    const a = Math.sqrt(98 * 98 - (y - 213) ** 2);
    rect(sunX - a, y, 2 * a, 1 + i * 0.7, "#ff9461");
  }
  for (let i = 0; i < 25; i++) {
    const x = random() * 1390 - 100,
      y = random() * 190 + 65,
      w = 24 + random() * 235;
    poly(
      "#ffd5a240",
      [x, y],
      [x + w * 0.7, y - 1],
      [x + w, y - 8],
      [x + w * 0.6, y + 3],
      [x + w * 0.13, y + 4],
    );
  }
  for (let row = 0; row < 3; row++) {
    const pts = [];
    for (let i = -1; i <= 29; i++) {
      const x = i * 48 - Math.cos(t / 2) * 15;
      const y =
        285 + row * 36 - (18 + Math.pow(Math.abs(x - 670) / 500, 1.3) * 99) * (0.1 + random());
      pts.push([x, y]);
    }
    const tone = ["#b35b80", "#733c71", "#412962"][row];
    poly(tone, ...pts, [1400, 400], [-20, 400]);
    const peaks = pts.slice(1);
    peaks.forEach(([x, y], j) => {
      if (y < pts[j][1])
        poly(
          ["#fc9581", "#b25a87", "#683e7a"][row],
          [x, y],
          pts[j],
          [x - 24, y + 31],
          [x - 10, y + 12],
        );
    });
  }
  for (let i = 0; i < 115; i++) {
    const x = random() * 1350 - 40,
      w = random() * 27 + 9,
      h = (Math.abs(x - 725) / 9 + 105) * random(),
      y = horizon - h;
    const c = ["#4f3369", "#3a2a57", "#654074", "#312648"][i % 4];
    rect(x, y, w, h, c);
    if (i % 5 === 0) {
      rect(x + w * 0.6, y - 23, 2, 23, c);
      disk(x + w * 0.6, y - 24, 2, "#ff717c");
    }
    for (let j = 2; j < h; j += 8)
      if (random() > 0.4) rect(x + 3, y + j, w * 0.25, 2, i % 3 ? "#fb997a" : "#dda3cf");
  }
  glow(784, horizon, 180, "#ffa167ad", "#ff996400");
  rect(0, horizon, 1280, 385, grad(335, 720, ["#713962", "#261d45", "#0d0e25"]));
  const xx = (p, x) => cx * (1 - p) + 640 * p + x * p;
  const at = (p, x) => [xx(p, x), horizon + p * 385];
  const strip = (a, b, x, y, c) => poly(c, at(a, x), at(a, y), at(b, y), at(b, x));
  for (let i = 0; i < 24; i++) {
    const p = 1 / ((i + 1 - ((t * 4.5) % 1)) * 1.05),
      q = 1 / ((i + 2 - ((t * 4.5) % 1)) * 1.05);
    if (p < 7) strip(q, p, -850, 850, "#af739321");
  }
  for (const sign of [-1, 1]) {
    strip(0.012, 1.2, sign * 714, sign * 755, "#df4272");
    strip(0.012, 1.2, sign * 698, sign * 709, "#fdacb3");
    strip(0.012, 1.2, sign * 560, sign * 565, "#4e315d");
    for (let i = 0; i < 80; i++) {
      const a = i + 1 - ((t * 5) % 1),
        p = 1 / (a * 1.05),
        q = 1 / ((a + 0.5) * 1.05);
      strip(q, p, sign * 225, sign * 242, "#dbcbfc");
      strip(q, p, sign * 715, sign * 755, "#5a3859");
    }
    for (let i = 22; i >= 0; i--) {
      const p = 1 / ((i + 1 - ((t * 1.9) % 1)) * 1.07);
      const x = xx(p, sign * 805),
        y = horizon + p * 385,
        H = 544 * p;
      if (p > 1.3) continue;
      rect(x - 7 * p, y - H, 14 * p, H, "#151337");
      line("#191738", x, y - H, x - sign * 85 * p, y - H - 45 * p, 13 * p);
      line("#ffd6c4", x - sign * 85 * p, y - H - 45 * p, x - sign * 145 * p, y - H - 41 * p, 8 * p);
      glow(x - sign * 115 * p, y - H - 42 * p, 87 * p, "#ff917fb5", "#ff917f00");
      if (i % 3 === 0) {
        rect(x - 14 * p, y - H * 0.5, 28 * p, H * 0.4, "#ff5679");
        rect(x - 8 * p, y - H * 0.5, 16 * p, H * 0.4, "#fff5cd");
      }
    }
  }
  // Bodywork, glazing, tail lamps and reflections.
  g.save();
  g.translate(630 + Math.sin(t * 0.88) * 30, 504 + Math.sin(t * 16) * 1.1);
  g.scale(0.97, 0.97);
  glow(-139, 29, 100, "#fc316864", "#fc316800");
  glow(139, 29, 100, "#fc316864", "#fc316800");
  poly("#06091bde", [-204, 22], [193, 24], [233, 115], [-249, 115]);
  for (const s of [-1, 1]) {
    rect(s * 148 - 24, 9, 48, 85, "#08071a");
    poly("#fa406143", [s * 58, 57], [s * 148, 51], [s * 270, 225], [s * 120, 225]);
    poly("#ff497e4e", [s * 143, 59], [s * 152, 56], [s * 222, 225], [s * 179, 225]);
  }
  poly(
    "#0c0c25",
    [-174, -13],
    [-134, -24],
    [-96, -76],
    [-65, -84],
    [74, -84],
    [103, -75],
    [143, -23],
    [175, -18],
    [181, 11],
    [167, 67],
    [112, 81],
    [-112, 81],
    [-168, 68],
    [-182, 13],
  );
  poly(
    "#a3ebfd",
    [-175, -15],
    [-127, -31],
    [-92, -77],
    [-72, -80],
    [86, -80],
    [104, -67],
    [136, -28],
    [173, -17],
    [164, -9],
    [-159, -10],
  );
  poly(
    grad(-82, -23, ["#70446f", "#322043", "#15162e"]),
    [-119, -29],
    [-87, -71],
    [-71, -75],
    [80, -75],
    [94, -69],
    [124, -29],
  );
  for (let i = 0; i < 4; i++) rect(-96 - i * 5, -61 + i * 8, 192 + i * 10, 3, "#201934");
  poly("#6cb9ea", [-174, -15], [-122, -30], [128, -30], [174, -16], [145, 3], [-143, 3]);
  poly(
    "#466fad",
    [-180, -11],
    [-84, -2],
    [95, -2],
    [179, -12],
    [163, 53],
    [107, 69],
    [-109, 69],
    [-169, 53],
  );
  poly("#12132a", [-169, 4], [166, 4], [152, 29], [81, 37], [-79, 37], [-158, 29]);
  for (const s of [-1, 1]) {
    const end = s * 166;
    line("#ee2152", s * 61, 20, end, 11, 14);
    line("#fff7bd", s * 65, 19, s * 159, 11, 4);
    glow(s * 113, 16, 56, "#ff477c98", "#ff356b00");
    line("#5c3c6b", s * 99, -39, s * 116, -9, 6);
    disk(s * 111, 62, 11, "#1f1830");
    disk(s * 111, 62, 7, "#090819");
    disk(s * 111, 62, 4, "#46defe");
  }
  rect(-182, -47, 364, 8, "#171630");
  rect(-182, -48, 364, 2, "#ffaeb8");
  rect(-40, 44, 80, 25, "#100d21");
  rect(-35, 47, 70, 19, "#ffdbb0");
  label(0, 62, 16, "APEX", "#14152d", "center");
  g.restore();
  // Minimal race overlay.
  label(61, 74, 21, "LAP", "#efdaff");
  label(113, 81, 39, "2 / 3", "#ffffff");
  rect(58, 98, 161, 4, "#ffffff3b");
  rect(58, 98, 102, 4, "#6fedee");
  label(
    1218,
    77,
    32,
    "01 : " +
      String(22 + Math.floor(t)) +
      " . " +
      String(Math.round((t % 1) * 1000)).padStart(3, "0"),
    "#fff",
    "right",
  );
  label(1197, 581, 56, String(Math.round(212 + Math.sin(t * 1.55) * 7)), "#fff", "right");
  label(1200, 606, 16, "KM/H", "#87f7ec", "right");
  for (let i = 0; i < 17; i++)
    poly(
      i < 13 ? "#61e6d3" : "#d7e3ff70",
      [1055 + i * 9, 630],
      [1063 + i * 9, 620],
      [1068 + i * 9, 620],
      [1060 + i * 9, 630],
    );
  return canvas.toDataURL("image/jpeg", 0.91).split(",")[1];
}
async function run() {
  const dir = process.env.QA_ROOT || "qa";
  fs.mkdirSync(dir, { recursive: true });
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM || "/usr/bin/chromium",
    headless: true,
    args: ["--disable-dev-shm-usage", "--no-sandbox"],
  });
  try {
    const page = await browser.newPage();
    const out = path.resolve(dir, "Sunset Circuit.mp4");
    const proc = spawn(
      "ffmpeg",
      [
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "image2pipe",
        "-framerate",
        "30",
        "-i",
        "pipe:0",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=48000:cl=stereo:d=8",
        "-map",
        "0:v",
        "-map",
        "1:a",
        "-map",
        "1:a",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-crf",
        "15",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-metadata:s:a:0",
        "handler_name=Game audio",
        "-metadata:s:a:1",
        "handler_name=Microphone",
        "-movflags",
        "+faststart",
        out,
      ],
      { stdio: ["pipe", "ignore", "inherit"] },
    );
    const exited = once(proc, "exit");
    for (let i = 0; i < 240; i++) {
      const frame = await page.evaluate(drawScene, i);
      if (!proc.stdin.write(Buffer.from(frame, "base64"))) await once(proc.stdin, "drain");
    }
    proc.stdin.end();
    const [rc] = await exited;
    if (rc) throw Error("FFmpeg failed");
    console.log(out, fs.statSync(out).size, "bytes");
  } finally {
    await browser.close();
  }
}
run().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
