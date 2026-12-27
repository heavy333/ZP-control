import { Resvg } from "@resvg/resvg-js";

// Zipline uses 28px status circles with a white 16px glyph. Share one
// strip between the Windows overlay and the in-app notifications.
export function bannerAtlas(icons) {
  // Keep the order in sync with Symbol::icon and .toastSymbol.
  const entries = [
    ["#2f9e44", icons.check],
    ["#e03131", icons["gamepad-2"]],
    ["#323ea8", icons.history],
    ["#e03131", '<circle cx="12" cy="12" r="6" fill="white" stroke="none"/>'],
    ["#e03131", icons["circle-alert"]],
    ["#2f9e44", icons["link-2"]],
    ["#323ea8", icons.info],
  ];
  const symbols = entries.map(([color, glyph], i) => {
    if (!glyph) throw new Error("Missing notification icon");
    return `<g transform="translate(${i * 28} 0)">
      <circle cx="14" cy="14" r="14" fill="${color}"/>
      <svg x="6" y="6" width="16" height="16" viewBox="0 0 24 24"
        fill="none" stroke="white" stroke-width="2.25"
        stroke-linecap="round" stroke-linejoin="round">${glyph}</svg>
    </g>`;
  });
  const width = 28 * entries.length;
  return new Resvg(`<svg xmlns="http://www.w3.org/2000/svg" width="${width * 3}" height="84"
      viewBox="0 0 ${width} 28">${symbols.join("")}</svg>`).render().asPng();
}
