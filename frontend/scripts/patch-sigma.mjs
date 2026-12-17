// Sigma 4.1.1's SDF glyph generator uses fractional canvas bounds when
// devicePixelRatio is fractional (browser zoom, scaled displays). That can
// produce fractional glyph dimensions and make getImageData/ImageData throw
// IndexSizeError or InvalidStateError ("An attempt was made to use an object
// that is not, or is no longer, usable") while rendering labels.
//
// Keep the generator canvas integral and clamp glyph dimensions to integral,
// finite, in-bounds values. Runs from postinstall so node_modules stays patched.
import { existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const frontendDir = join(dirname(fileURLToPath(import.meta.url)), "..");
const distDir = join(frontendDir, "node_modules", "sigma", "dist");
const marker = "WATCHTOWER PATCH (sigma 4.1.1)";

const canvasBefore = `function createSDFGenerator(fontSize, fontFamily, fontWeight, fontStyle, buffer) {
  var canvasSize = fontSize + buffer * 4;`;

const canvasAfter = `function createSDFGenerator(fontSize, fontFamily, fontWeight, fontStyle, buffer) {
  // ${marker}: keep glyph bounds and typed arrays integral at fractional DPR.
  var canvasSize = Math.ceil(fontSize + buffer * 4);`;

const glyphBefore = `  var glyphWidth = Math.max(0, Math.min(canvasSize - buffer, Math.ceil(actualBoundingBoxLeft) + Math.ceil(actualBoundingBoxRight)));
  var glyphHeight = Math.min(canvasSize - buffer, glyphTop + Math.ceil(actualBoundingBoxDescent));`;

const glyphAfter = `  // ${marker}: clamp after adding SDF padding, and reject non-finite metrics.
  var maxGlyphSide = Math.max(0, canvasSize - 2 * buffer);
  var measuredWidth = Math.ceil(actualBoundingBoxLeft) + Math.ceil(actualBoundingBoxRight);
  var measuredHeight = glyphTop + Math.ceil(actualBoundingBoxDescent);
  var glyphWidth = Number.isFinite(measuredWidth)
    ? Math.max(0, Math.min(maxGlyphSide, measuredWidth))
    : 0;
  var glyphHeight = Number.isFinite(measuredHeight)
    ? Math.max(0, Math.min(maxGlyphSide, measuredHeight))
    : 0;`;

let matchedFiles = 0;
for (const name of readdirSync(distDir)) {
  if (!name.startsWith("factory-") || !name.endsWith(".js")) continue;
  const path = join(distDir, name);
  let source = readFileSync(path, "utf8");
  if (source.includes(marker)) {
    matchedFiles += 1;
    continue;
  }
  if (!source.includes(canvasBefore) || !source.includes(glyphBefore)) continue;
  source = source.replace(canvasBefore, canvasAfter).replace(glyphBefore, glyphAfter);
  writeFileSync(path, source);
  matchedFiles += 1;
}

if (matchedFiles === 0) {
  throw new Error("patch-sigma: no compatible sigma 4.1.1 factory files found");
}

// Drop Vite's pre-bundled dependency cache so dev picks up the patched files.
const viteCache = join(frontendDir, "node_modules", ".vite");
if (existsSync(viteCache)) rmSync(viteCache, { recursive: true, force: true });
