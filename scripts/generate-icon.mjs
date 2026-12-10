#!/usr/bin/env node
// scripts/generate-icon.mjs: generates the canonical OmniTiler SVG icon.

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

export function renderSvg(opts) {
  const innerSize = opts.size - 2 * opts.padding;
  const holeSize = innerSize - 2 * opts.thickness - 2 * opts.gap;

  if (innerSize <= 0 || holeSize <= 0) {
    throw new Error("The padding, thickness, and gaps are too large for the canvas size.");
  }

  const sizeAttrs = opts.outputSize
    ? ` width="${opts.outputSize}" height="${opts.outputSize}"`
    : "";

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

  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${opts.size} ${opts.size}"${sizeAttrs}>
  <defs>
    <clipPath id="squircleOuter">
      <rect x="${opts.padding}" y="${opts.padding}" width="${innerSize}" height="${innerSize}" rx="${opts.outerRadius}" ry="${opts.outerRadius}" />
    </clipPath>
  </defs>

  <g clip-path="url(#squircleOuter)">
    <rect x="${leftX}" y="${leftY}" width="${leftW}" height="${leftH}" fill="${opts.colorLeft}" rx="${opts.innerRadius}" />
    <rect x="${midX}" y="${topY}" width="${midW}" height="${topH}" fill="${opts.colorTop}" rx="${opts.innerRadius}" />
    <rect x="${midX}" y="${bottomY}" width="${midW}" height="${bottomH}" fill="${opts.colorBottom}" rx="${opts.innerRadius}" />
    <rect x="${rightX}" y="${rtY}" width="${rightW}" height="${formatNumber(rightPaneH)}" fill="${opts.colorRt}" rx="${opts.innerRadius}" />
    <rect x="${rightX}" y="${formatNumber(rbY)}" width="${rightW}" height="${formatNumber(rightPaneH)}" fill="${opts.colorRb}" rx="${opts.innerRadius}" />
  </g>
</svg>
`;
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

  const outputPath = values.output ? path.resolve(values.output) : DEFAULT_OUTPUT;
  const svg = renderSvg(opts);
  mkdirSync(path.dirname(outputPath), { recursive: true });
  writeFileSync(outputPath, svg, "utf8");
  process.stdout.write(`Generated ${path.relative(process.cwd(), outputPath)}\n`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (err) {
    process.stderr.write(`error: ${err instanceof Error ? err.message : String(err)}\n`);
    process.exit(1);
  }
}
