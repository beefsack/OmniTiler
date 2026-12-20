#!/usr/bin/env node
// scripts/generate-icon.mjs: generates the canonical OmniTiler SVG icon.
// With --windows-icons it also emits the raster icon assets (ICO/BGRA/RGBA)
// derived from the same geometry; the default SVG-only behavior is unchanged.

import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_OUTPUT = path.resolve(SCRIPT_DIR, "../assets/icons/omnitiler.svg");

const DEFAULTS = {
  size: 1024,
  padding: 112,
  gap: 48,
  thickness: 236,
  outerRadius: 192,
  innerRadius: 12,
  colorLeft: "#00D2FF",
  colorTop: "#64748B",
  colorBottom: "#64748B",
  colorRt: "#64748B",
  colorRb: "#64748B",
};

function parseNumber(name, raw, fallback) {
  if (raw === undefined) return fallback;
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 0) {
    throw new Error(`--${name} must be a non-negative integer (got '${raw}')`);
  }
  return n;
}

function formatNumber(n) {
  return Number.isInteger(n) ? String(n) : String(Number(n.toFixed(4)));
}

function iconGeometry(opts) {
  const innerSize = opts.size - 2 * opts.padding;
  const holeSize = innerSize - 2 * opts.thickness - 2 * opts.gap;

  if (innerSize <= 0 || holeSize <= 0) {
    throw new Error("The padding, thickness, and gaps are too large for the canvas size.");
  }

  // 1. Left Master Pane
  const leftX = opts.padding;
  const leftY = opts.padding;
  const leftW = opts.thickness;
  const leftH = innerSize;

  // 2. Middle Panes
  const midX = opts.padding + opts.thickness + opts.gap;
  const midW = holeSize;
  const topY = opts.padding;
  const topH = opts.thickness;
  const bottomY = opts.padding + innerSize - opts.thickness;
  const bottomH = opts.thickness;

  // 3. Right Stack Panes
  const rightX = opts.padding + innerSize - opts.thickness;
  const rightW = opts.thickness;
  const rightPaneH = (innerSize - opts.gap) / 2;
  const rtY = opts.padding;
  const rbY = opts.padding + rightPaneH + opts.gap;

  return {
    clip: {
      x: opts.padding,
      y: opts.padding,
      width: innerSize,
      height: innerSize,
      radius: opts.outerRadius,
    },
    panes: [
      { x: leftX, y: leftY, width: leftW, height: leftH, color: opts.colorLeft },
      { x: midX, y: topY, width: midW, height: topH, color: opts.colorTop },
      { x: midX, y: bottomY, width: midW, height: bottomH, color: opts.colorBottom },
      { x: rightX, y: rtY, width: rightW, height: rightPaneH, color: opts.colorRt },
      { x: rightX, y: rbY, width: rightW, height: rightPaneH, color: opts.colorRb },
    ],
  };
}

function renderIconSvg(opts, symbolic) {
  const { clip, panes } = iconGeometry(opts);

  const sizeAttrs = opts.outputSize
    ? ` width="${opts.outputSize}" height="${opts.outputSize}"`
    : "";

  const paneRows = panes
    .map(
      (pane) =>
        `    <rect x="${formatNumber(pane.x)}" y="${formatNumber(pane.y)}" width="${formatNumber(pane.width)}" height="${formatNumber(pane.height)}" fill="${symbolic ? "currentColor" : pane.color}" rx="${opts.innerRadius}" />`,
    )
    .join("\n");

  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${opts.size} ${opts.size}"${sizeAttrs}>
  <defs>
    <clipPath id="squircleOuter">
      <rect x="${clip.x}" y="${clip.y}" width="${clip.width}" height="${clip.height}" rx="${clip.radius}" ry="${clip.radius}" />
    </clipPath>
  </defs>

  <g clip-path="url(#squircleOuter)">
${paneRows}
  </g>
</svg>
`;
}

export function renderSvg(opts) {
  return renderIconSvg(opts, false);
}

// Symbolic variant of the same geometry: every pane takes
// currentColor so the host theme tints the whole mark.
export function renderSymbolicSvg(opts) {
  return renderIconSvg(opts, true);
}

const ICO_SIZES = [16, 20, 24, 32, 48, 64, 128, 256];
const RGBA_SIZE = 32;
// Tray BGRA sizes are the ICO sizes up to and including the RGBA size.
const BGRA_SIZES = ICO_SIZES.filter((size) => size <= RGBA_SIZE);
// 8x8 subsamples per pixel: coverage is quantized deterministically in
// steps of 1/64 of a pixel, with no image library involved.
const SUPERSAMPLE = 8;

function parseHexColor(color) {
  const match = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/.exec(color);
  if (!match) {
    throw new Error(`Raster icons require #RGB or #RRGGBB colors (got '${color}')`);
  }
  let hex = match[1];
  if (hex.length === 3) {
    hex = [...hex].map((c) => c + c).join("");
  }
  const value = Number.parseInt(hex, 16);
  return [(value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff];
}

function roundedRectContains(rect, x, y) {
  const x1 = rect.x + rect.width;
  const y1 = rect.y + rect.height;
  if (x < rect.x || x >= x1 || y < rect.y || y >= y1) return false;

  const rx = Math.min(rect.radius, rect.width / 2);
  const ry = Math.min(rect.radius, rect.height / 2);
  let cx = null;
  if (x < rect.x + rx) cx = rect.x + rx;
  else if (x >= x1 - rx) cx = x1 - rx;
  let cy = null;
  if (y < rect.y + ry) cy = rect.y + ry;
  else if (y >= y1 - ry) cy = y1 - ry;
  if (cx === null || cy === null) return true;

  const dx = (x - cx) / rx;
  const dy = (y - cy) / ry;
  return dx * dx + dy * dy <= 1;
}

// Rasterizes the SVG geometry to straight-alpha RGBA, top-down, with no
// row padding. RGB is the mean of the covered subsamples, so a partially
// covered pixel keeps its pane color and only its alpha shrinks; pixels
// with no coverage (including outside the squircle clip) are 0,0,0,0.
function rasterizeIcon(opts, size) {
  if (!Number.isInteger(size) || size <= 0) {
    throw new Error(`Raster size must be a positive integer (got '${size}')`);
  }
  const { clip, panes } = iconGeometry(opts);
  const coloredPanes = panes.map((pane) => ({
    ...pane,
    radius: opts.innerRadius,
    rgb: parseHexColor(pane.color),
  }));

  const pixels = new Uint8Array(size * size * 4);
  const scale = opts.size / size;
  const samplesPerPixel = SUPERSAMPLE * SUPERSAMPLE;

  for (let py = 0; py < size; py++) {
    for (let px = 0; px < size; px++) {
      let covered = 0;
      let r = 0;
      let g = 0;
      let b = 0;
      for (let sy = 0; sy < SUPERSAMPLE; sy++) {
        const y = (py + (sy + 0.5) / SUPERSAMPLE) * scale;
        for (let sx = 0; sx < SUPERSAMPLE; sx++) {
          const x = (px + (sx + 0.5) / SUPERSAMPLE) * scale;
          if (!roundedRectContains(clip, x, y)) continue;
          // Later panes paint over earlier ones, matching the SVG order.
          for (let i = coloredPanes.length - 1; i >= 0; i--) {
            const pane = coloredPanes[i];
            if (roundedRectContains(pane, x, y)) {
              covered++;
              r += pane.rgb[0];
              g += pane.rgb[1];
              b += pane.rgb[2];
              break;
            }
          }
        }
      }
      if (covered === 0) continue;
      const o = (py * size + px) * 4;
      pixels[o] = Math.round(r / covered);
      pixels[o + 1] = Math.round(g / covered);
      pixels[o + 2] = Math.round(b / covered);
      pixels[o + 3] = Math.round((covered * 255) / samplesPerPixel);
    }
  }
  return pixels;
}

// Swapping red and blue is its own inverse (RGBA <-> BGRA).
function swapRedBlue(pixels) {
  const swapped = new Uint8Array(pixels.length);
  for (let i = 0; i < pixels.length; i += 4) {
    swapped[i] = pixels[i + 2];
    swapped[i + 1] = pixels[i + 1];
    swapped[i + 2] = pixels[i];
    swapped[i + 3] = pixels[i + 3];
  }
  return swapped;
}

// Classic BMP-based ICO (no PNG-compressed entries): ICONDIR + one
// ICONDIRENTRY per size, each holding a BITMAPINFOHEADER whose height is
// doubled (XOR pixels bottom-up BGRA, then the AND mask), which is the
// form rc.exe accepts. The XOR pixels reuse the same straight-alpha BGRA
// raster as the .bgra files. The AND mask carries the legacy 1-bit
// transparency (bit set when alpha < 128) for readers that ignore the
// 32-bit alpha channel; modern readers use the alpha channel.
function buildIco(bgraRasters) {
  const images = ICO_SIZES.map((size) => {
    const bgra = bgraRasters.get(size);
    const maskRowBytes = Math.floor((size + 31) / 32) * 4;
    const mask = new Uint8Array(maskRowBytes * size);

    const xor = new Uint8Array(size * size * 4);
    for (let y = 0; y < size; y++) {
      // XOR and AND rows are both stored bottom-up; AND bits are MSB-first.
      xor.set(bgra.subarray(y * size * 4, (y + 1) * size * 4), (size - 1 - y) * size * 4);
      for (let x = 0; x < size; x++) {
        if (bgra[(y * size + x) * 4 + 3] < 128) {
          mask[(size - 1 - y) * maskRowBytes + Math.floor(x / 8)] |= 0x80 >> (x % 8);
        }
      }
    }

    const header = Buffer.alloc(40);
    header.writeUInt32LE(40, 0);
    header.writeInt32LE(size, 4);
    header.writeInt32LE(size * 2, 8);
    header.writeUInt16LE(1, 12);
    header.writeUInt16LE(32, 14);
    header.writeUInt32LE(xor.length + mask.length, 20);

    return { size, data: Buffer.concat([header, Buffer.from(xor), Buffer.from(mask)]) };
  });

  const headerSize = 6 + images.length * 16;
  const ico = Buffer.alloc(headerSize + images.reduce((sum, image) => sum + image.data.length, 0));
  ico.writeUInt16LE(0, 0);
  ico.writeUInt16LE(1, 2);
  ico.writeUInt16LE(images.length, 4);

  let offset = headerSize;
  images.forEach((image, i) => {
    const o = 6 + i * 16;
    // Width/height byte 0 encodes 256.
    ico[o] = image.size === 256 ? 0 : image.size;
    ico[o + 1] = image.size === 256 ? 0 : image.size;
    ico[o + 2] = 0;
    ico[o + 3] = 0;
    ico.writeUInt16LE(1, o + 4);
    ico.writeUInt16LE(32, o + 6);
    ico.writeUInt32LE(image.data.length, o + 8);
    ico.writeUInt32LE(offset, o + 12);
    image.data.copy(ico, offset);
    offset += image.data.length;
  });
  return ico;
}

function buildWindowsIconAssets(opts) {
  // Rasterize and channel-swap each size exactly once; the ICO, BGRA and
  // RGBA assets all reuse these buffers.
  const bgraRasters = new Map(
    ICO_SIZES.map((size) => [size, swapRedBlue(rasterizeIcon(opts, size))]),
  );
  const assets = [{ name: "omnitiler.ico", data: buildIco(bgraRasters) }];
  for (const size of BGRA_SIZES) {
    assets.push({ name: `omnitiler-${size}.bgra`, data: bgraRasters.get(size) });
  }
  assets.push({
    name: `omnitiler-${RGBA_SIZE}.rgba`,
    data: swapRedBlue(bgraRasters.get(RGBA_SIZE)),
  });
  return assets;
}

function usage() {
  return [
    "Usage: node scripts/generate-icon.mjs [options]",
    "",
    "Options:",
    `  --size <int>           Canvas viewBox size (default: ${DEFAULTS.size})`,
    "  --output-size <int>    Explicit width/height attributes (default: omitted for scalable SVG)",
    `  --padding <int>        Outer padding (default: ${DEFAULTS.padding})`,
    `  --gap <int>            Gap between panes (default: ${DEFAULTS.gap})`,
    `  --thickness <int>      Pane thickness (default: ${DEFAULTS.thickness})`,
    `  --outer-radius <int>   Outer squircle corner radius (default: ${DEFAULTS.outerRadius})`,
    `  --inner-radius <int>   Inner pane corner radius (default: ${DEFAULTS.innerRadius})`,
    `  --color-left <color>   Left master pane color (default: ${DEFAULTS.colorLeft})`,
    `  --color-top <color>    Middle-top pane color (default: ${DEFAULTS.colorTop})`,
    `  --color-bottom <color> Middle-bottom pane color (default: ${DEFAULTS.colorBottom})`,
    `  --color-rt <color>     Right-top pane color (default: ${DEFAULTS.colorRt})`,
    `  --color-rb <color>     Right-bottom pane color (default: ${DEFAULTS.colorRb})`,
    "  --output <path>        Output SVG path (default: assets/icons/omnitiler.svg)",
    "  --windows-icons        Also emit omnitiler.ico (16/20/24/32/48/64/128/256; 32bpp BGRA with alpha mask),",
    "                         omnitiler-{16,20,24,32}.bgra and omnitiler-32.rgba (straight alpha, top-down)",
    "  --output-dir <path>    Directory for --windows-icons assets (default: assets/icons)",
    "  --symbolic             Also emit omnitiler-symbolic.svg next to the output SVG (currentColor panes)",
    "  -h, --help             Show this help",
  ].join("\n");
}

function main() {
  const { values } = parseArgs({
    options: {
      size: { type: "string" },
      "output-size": { type: "string" },
      padding: { type: "string" },
      gap: { type: "string" },
      thickness: { type: "string" },
      "outer-radius": { type: "string" },
      "inner-radius": { type: "string" },
      "color-left": { type: "string" },
      "color-top": { type: "string" },
      "color-bottom": { type: "string" },
      "color-rt": { type: "string" },
      "color-rb": { type: "string" },
      output: { type: "string" },
      "windows-icons": { type: "boolean", default: false },
      symbolic: { type: "boolean", default: false },
      "output-dir": { type: "string" },
      help: { type: "boolean", short: "h", default: false },
    },
    strict: true,
  });

  if (values.help) {
    process.stdout.write(`${usage()}\n`);
    return;
  }

  const outputSize =
    values["output-size"] !== undefined
      ? parseNumber("output-size", values["output-size"], 0)
      : undefined;
  if (outputSize !== undefined && outputSize <= 0) {
    throw new Error("--output-size must be greater than 0");
  }

  const opts = {
    size: parseNumber("size", values.size, DEFAULTS.size),
    outputSize,
    padding: parseNumber("padding", values.padding, DEFAULTS.padding),
    gap: parseNumber("gap", values.gap, DEFAULTS.gap),
    thickness: parseNumber("thickness", values.thickness, DEFAULTS.thickness),
    outerRadius: parseNumber("outer-radius", values["outer-radius"], DEFAULTS.outerRadius),
    innerRadius: parseNumber("inner-radius", values["inner-radius"], DEFAULTS.innerRadius),
    colorLeft: values["color-left"] ?? DEFAULTS.colorLeft,
    colorTop: values["color-top"] ?? DEFAULTS.colorTop,
    colorBottom: values["color-bottom"] ?? DEFAULTS.colorBottom,
    colorRt: values["color-rt"] ?? DEFAULTS.colorRt,
    colorRb: values["color-rb"] ?? DEFAULTS.colorRb,
  };

  const windowsIcons = values["windows-icons"] ?? false;
  if (values["output-dir"] !== undefined && !windowsIcons) {
    throw new Error("--output-dir requires --windows-icons");
  }
  const rasterDir = values["output-dir"]
    ? path.resolve(values["output-dir"])
    : path.resolve(SCRIPT_DIR, "../assets/icons");
  const outputPath = values.output
    ? path.resolve(values.output)
    : windowsIcons
      ? path.join(rasterDir, "omnitiler.svg")
      : DEFAULT_OUTPUT;
  const svg = renderSvg(opts);
  const symbolicSvg = values.symbolic ? renderSymbolicSvg(opts) : null;
  // Build every asset before writing anything, so a raster-only failure
  // (e.g. an invalid color) cannot partially update the canonical SVG.
  const assets = windowsIcons ? buildWindowsIconAssets(opts) : [];
  mkdirSync(path.dirname(outputPath), { recursive: true });
  writeFileSync(outputPath, svg, "utf8");
  process.stdout.write(`Generated ${path.relative(process.cwd(), outputPath)}\n`);

  if (symbolicSvg !== null) {
    const symbolicPath = path.join(path.dirname(outputPath), "omnitiler-symbolic.svg");
    writeFileSync(symbolicPath, symbolicSvg, "utf8");
    process.stdout.write(`Generated ${path.relative(process.cwd(), symbolicPath)}\n`);
  }

  if (windowsIcons) {
    mkdirSync(rasterDir, { recursive: true });
    for (const asset of assets) {
      const assetPath = path.join(rasterDir, asset.name);
      writeFileSync(assetPath, asset.data);
      process.stdout.write(`Generated ${path.relative(process.cwd(), assetPath)}\n`);
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (err) {
    process.stderr.write(`error: ${err instanceof Error ? err.message : String(err)}\n`);
    process.exit(1);
  }
}
