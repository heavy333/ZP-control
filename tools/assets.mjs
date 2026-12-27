import { bannerAtlas } from "./banners.mjs";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Resvg } from "@resvg/resvg-js";
import pngToIco from "png-to-ico";
const require = createRequire(import.meta.url);
const dir = fileURLToPath(new URL("../ZPC-ui/", import.meta.url));
const resources = fileURLToPath(new URL("../resources/", import.meta.url));
const mod = path.dirname(require.resolve("lucide-static/package.json"));
const names =
  "search circle-dot video circle-play play pause film crop files archive file image music file-text folder folder-open folder-plus folder-search hard-drive cloud cloud-upload cloud-download cloud-off gallery-horizontal-end layout-grid panels-top-left list heart star arrow-up-down settings-2 settings keyboard monitor monitor-play monitor-dot gamepad-2 gamepad clapperboard library-big layers rotate-ccw history timer clock-3 circle-stop square scissors sparkles wand-sparkles plus check check-check chevron-left chevron-right chevron-down arrow-right arrow-up-right arrow-down arrow-up arrow-left x minimize-2 maximize-2 minus copy link link-2 external-link upload download circle-alert circle-check info trash-2 pencil ellipsis refresh-cw loader-circle user-round shield-check pin zap clipboard clipboard-paste grip-vertical maximize mic mic-off volume-2 volume-x headphones audio-lines eye folder-input file-video sliders-horizontal compass radio chart-no-axes-column signal wifi cpu memory-stick bell bell-off mouse-pointer-click save panel-left command box hard-drive-upload scan-line list-video send layout-dashboard switch-camera aperture file-plus-2 panel-top share-2 panel-right align-end-horizontal repeat-2 square-plus circle-arrow-up rectangle-horizontal camera screen-share".split(
    " ",
  );
const icons = {};
for (const name of names) {
  const file = path.join(mod, "icons", name + ".svg");
  if (fs.existsSync(file))
    icons[name] = fs
      .readFileSync(file, "utf8")
      .replace(/^[\s\S]*?<svg[^>]*>/, "")
      .replace(/<\/svg>[\s\S]*$/, "")
      .trim();
  else console.log("Missing", name);
}
fs.writeFileSync(dir + "icons.js", "window.glyphs=" + JSON.stringify(icons));
fs.copyFileSync(mod + "/LICENSE", resources + "licenses/Lucide-LICENSE.txt");
const font = path.dirname(require.resolve("@fontsource-variable/inter/package.json"));
fs.copyFileSync(font + "/files/inter-latin-wght-normal.woff2", dir + "inter.woff2");
fs.copyFileSync(font + "/LICENSE", resources + "licenses/Inter-LICENSE.txt");
const svg = fs.readFileSync(resources + "mark.svg", "utf8");
const frames = [16, 24, 32, 48, 64, 128, 256].map((value) =>
  new Resvg(svg, { fitTo: { mode: "width", value } }).render().asPng(),
);
fs.writeFileSync(resources + "mark.png", frames.at(-1));
fs.writeFileSync(resources + "mark.ico", await pngToIco(frames));
fs.writeFileSync(dir + "banners.png", bannerAtlas(icons, svg));
