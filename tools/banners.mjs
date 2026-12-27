import { Resvg } from "@resvg/resvg-js";

// Rasterize the small changing part of the HUD at build time. The desktop
// and WebView use the same 2x artwork, including the original wordmark.
export function bannerAtlas(icons, mark) {
  const size = 44, steps = 16;
  const tile = (col, row, color, shape) => `
    <g transform="translate(${col * size} ${row * size})">
      <g fill="${color}">
        <rect x=".5" y=".5" width="43" height="43" rx="14" opacity=".10"/>
        <rect x=".5" y=".5" width="43" height="43" rx="14" fill="url(#shine)" stroke="${color}" stroke-opacity=".22"/>
      </g>
      <g fill="none" stroke="${color}" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">${shape}</g>
    </g>`;
  const glyph = name => `<g transform="translate(10 10)">${icons[name]}</g>`;
  const ease = t => 1 - (1 - Math.min(1, Math.max(0, t))) ** 3;
  const corner = (p) => [0, 90, 180, 270].map(a =>
    `<path transform="rotate(${a} 22 22) translate(${p} ${p})" d="M8 12V10Q8 8 10 8H12" stroke-width="1.7" opacity=".78"/>`).join("");
  const frames = [];
  for (let i = 0; i < steps; i++) {
    const t = i / (steps - 1), arc = ease(t * 1.42), tick = ease((t - .34) / .66);
    // Run back around the playhead, then finish the check only after saving.
    const replay = `<path d="M11.8 28.5A12 12 0 1 0 11.6 16" stroke-dasharray="${12 + 51 * arc} 80"/>
      <path d="M11.4 10.4V16.5H17.5" opacity="${ease((t - .2) * 3)}"/>`;
    frames.push(tile(i, 0, "#64e8c2", replay +
      `<path d="m17.5 22 3.2 3.2 6.1-6.2" stroke-width="2.4" opacity="${Math.min(1, tick * 8)}" stroke-dasharray="${tick * 14} 20"/>`));
    frames.push(tile(i, 1, "#ffbf78", corner((ease(t) - 1) * 4 + Math.sin(t * Math.PI) * .85) + glyph("gamepad-2")));
    frames.push(tile(i, 2, "#a9afff", replay +
      `<path d="M20 17.9 26.4 22 20 26.1Z" fill="#a9afff" opacity="${arc}" stroke-width="1.3"/>`));
  }
  frames.push(
    tile(0, 3, "#ff8490", corner(1) + '<circle cx="22" cy="22" r="6" fill="#ff8490"/>'),
    tile(1, 3, "#ffad84", glyph("circle-alert")),
    tile(2, 3, "#87caff", glyph("link-2")),
    tile(3, 3, "#adb6ff", glyph("info")),
    `<g transform="translate(${4 * size + 22} ${3 * size + 21.3}) scale(.08) translate(-256 -256)">${mark.match(/<g fill="url\(#mark-gradient\)"[\s\S]*?<\/g>/)[0]}</g>`,
  );
  return new Resvg(`<svg xmlns="http://www.w3.org/2000/svg" width="${size * steps * 2}" height="${size * 8}" viewBox="0 0 ${size * steps} ${size * 4}">
    ${mark.match(/<defs>[\s\S]*?<\/defs>/)[0]}
    <defs><linearGradient id="shine" x2=".35" y2="1">
      <stop stop-color="#fff" stop-opacity=".065"/><stop offset="1" stop-color="#fff" stop-opacity="0"/>
    </linearGradient></defs>
    ${frames.join("")}
  </svg>`).render().asPng();
}
