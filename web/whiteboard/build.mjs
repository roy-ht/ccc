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

// Excalidraw へのパッチ（版を上げたら、当たることを確かめる。当たらなければビルドを止める）
// - 線の色（changeStrokeColor）: 囲みを選んで線の色を変えると、中の文字（バインドされたテキスト）の色まで
//   変わる。changeProperty の includeBoundText を false にして、囲みの線だけを変える。
//   文字の編集中（editingTextElement）と、文字の要素だけを選んだときは、今まで通り文字の色が変わる。
const PATCHES = [
  {
    name: "changeStrokeColor で中の文字の色を変えない",
    re: /(strokeColor:\w+\.currentItemStrokeColor\}\):\w+),!0\)/g,
    to: "$1,!1)",
  },
];
const patchExcalidraw = {
  name: "patch-excalidraw",
  setup(b) {
    b.onLoad({ filter: /@excalidraw[\\/]excalidraw[\\/]dist[\\/]prod[\\/]index\.js$/ }, (args) => {
      let src = readFileSync(args.path, "utf8");
      for (const p of PATCHES) {
        const n = (src.match(p.re) || []).length;
        if (n !== 1) throw new Error(`Excalidraw へのパッチが当たりません（${p.name}: ${n} か所）`);
        src = src.replace(p.re, p.to);
        patched.push(p.name);
      }
      return { contents: src, loader: "js" };
    });
  },
};
const patched = [];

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
  plugins: [patchExcalidraw],
});
if (patched.length !== PATCHES.length) throw new Error("Excalidraw へのパッチを当てる所が読まれませんでした");

// フォント（Excalidraw は window.EXCALIDRAW_ASSET_PATH + "fonts/..." から読む）
cpSync(join(pkg, "dist/prod/fonts"), join(out, "fonts"), { recursive: true });
cpSync("src/index.html", join(out, "index.html"));
// 同梱した版（ccc2 の窓の「版」の表示と、docs/ccc2-whiteboard.md の更新の手順で使う）
writeFileSync(join(out, "version.json"), JSON.stringify({ excalidraw: version }) + "\n");
console.log(`dist/ に Excalidraw ${version} の画面を書き出しました`);
