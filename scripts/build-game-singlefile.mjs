import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(SCRIPT_DIR, "..");
const GAME_DIR = path.join(ROOT, "docs", "site", "game");
const OUTPUT_FILE = path.join(GAME_DIR, "铁蛋儿今天不上班.html");

const MIME_TYPES = {
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};

async function toDataUri(relativePath) {
  const filePath = path.resolve(GAME_DIR, relativePath);
  const extension = path.extname(filePath).toLowerCase();
  const mimeType = MIME_TYPES[extension];
  if (!mimeType) {
    throw new Error(`Unsupported embedded asset type: ${relativePath}`);
  }
  const contents = await readFile(filePath);
  return `data:${mimeType};base64,${contents.toString("base64")}`;
}

function inlineScript(source) {
  return source.replace(/<\/script/gi, "<\\/script");
}

const [htmlSource, cssSource, gameSource, phaserSource, phaserLicense] = await Promise.all([
  readFile(path.join(GAME_DIR, "index.html"), "utf8"),
  readFile(path.join(GAME_DIR, "styles.css"), "utf8"),
  readFile(path.join(GAME_DIR, "game.js"), "utf8"),
  readFile(path.join(GAME_DIR, "vendor", "phaser.min.js"), "utf8"),
  readFile(path.join(GAME_DIR, "vendor", "PHASER-LICENSE.txt"), "utf8"),
]);

let css = cssSource;
for (const fontPath of [
  "../../assets/fonts/cubic-11.woff2",
  "../../assets/fonts/silkscreen-700-latin.woff2",
]) {
  const uri = await toDataUri(fontPath);
  css = css.split(`url("${fontPath}")`).join(`url("${uri}")`);
}

let game = gameSource;
for (const assetPath of [
  "assets/hero.png",
  "assets/printer.png",
  "assets/coffee.png",
  "assets/paper-plane.png",
]) {
  const uri = await toDataUri(assetPath);
  game = game.split(assetPath).join(uri);
}

let html = htmlSource
  .replace(/^\s*<link rel="preload"[^>]+>\n/gm, "")
  .replace('<link rel="stylesheet" href="./styles.css">', `<style>\n${css}\n</style>`);

for (const assetPath of [
  "assets/hero.svg",
  "assets/coffee.svg",
]) {
  const uri = await toDataUri(assetPath);
  html = html.split(assetPath).join(uri);
}

html = html
  .replace(
    '<script src="./vendor/phaser.min.js"></script>',
    `<script>\n/*\n${phaserLicense.trim()}\n*/\n${inlineScript(phaserSource)}\n</script>`,
  )
  .replace(
    '<script src="./game.js"></script>',
    `<script>\n${inlineScript(game)}\n</script>`,
  )
  .replace(
    "<!doctype html>",
    "<!doctype html>\n<!-- Self-contained offline build. Open this file directly; no web server is required. -->",
  )
  .replace(
    '<meta name="theme-color" content="#10233b">',
    '<meta name="theme-color" content="#10233b">\n  <meta name="ccflash-offline-build" content="single-file">',
  );

const unresolved = [
  ...html.matchAll(/(?:src|href)="([^"]+)"/g),
]
  .map((match) => match[1])
  .filter((value) => !value.startsWith("data:") && !value.startsWith("#") && !value.startsWith("mailto:"));

await writeFile(OUTPUT_FILE, html, "utf8");

console.log(`Built offline game: ${path.relative(ROOT, OUTPUT_FILE)}`);
if (unresolved.length > 0) {
  console.log(`External page links preserved: ${unresolved.join(", ")}`);
}
