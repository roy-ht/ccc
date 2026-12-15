// ホワイトボードの窓の画面（Excalidraw）をバンドルし、ccc2 に同梱する形で dist/ に置く。
// 使い方: リポジトリの根で `just whiteboard`（中で pnpm install --frozen-lockfile --offline と node build.mjs を呼ぶ）
import { build } from "esbuild";
import { cpSync, mkdirSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";

const out = "dist";
rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });

// Excalidraw の prod のビルドの場所（フォントをここから写す）
const pkg = "node_modules/@excalidraw/excalidraw";
const version = JSON.parse(readFileSync(join(pkg, "package.json"), "utf8")).version;

await build({
  entryPoints: ["src/main.jsx"],
  bundle: true,
  splitting: true,
  format: "esm",
  outdir: out,
  minify: true,
  jsx: "automatic",
  conditions: ["production"],
  define: { "process.env.NODE_ENV": '"production"', "process.env.IS_PREACT": '"false"' },
  loader: { ".woff2": "file", ".png": "file", ".svg": "file" },
  legalComments: "external",
  logLevel: "info",
});

// フォント（Excalidraw は window.EXCALIDRAW_ASSET_PATH + "fonts/..." から読む）
cpSync(join(pkg, "dist/prod/fonts"), join(out, "fonts"), { recursive: true });
cpSync("src/index.html", join(out, "index.html"));
// 同梱した版（ccc2 の窓の「版」の表示と、docs/ccc2-whiteboard.md の更新の手順で使う）
writeFileSync(join(out, "version.json"), JSON.stringify({ excalidraw: version }) + "\n");
console.log(`dist/ に Excalidraw ${version} の画面を書き出しました`);
