// ccc2 のホワイトボードの窓の画面。WKWebView の中で Excalidraw を動かし、ccc2（Rust）と次の形で行き来する。
// - JS → ccc2: window.webkit.messageHandlers.ccc2.postMessage({type, ...})
//   scene（画面の中身。変わるたびに間引いて送る）・save（⌘S）・ask（選んで頼む）・applied・exported・ready
// - ccc2 → JS: window.ccc2.applyRemote / exportScene / toast（evaluateJavaScript）
// 設計は docs/ccc2-whiteboard.md。
import "./asset-path.js";
import "@excalidraw/excalidraw/index.css";
import React, { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import {
  Excalidraw,
  CaptureUpdateAction,
  exportToBlob,
  exportToSvg,
  getSceneVersion,
  restoreElements,
  sceneCoordsToViewportCoords,
  serializeAsJSON,
} from "@excalidraw/excalidraw";

const post = (msg) => {
  try {
    window.webkit?.messageHandlers?.ccc2?.postMessage(msg);
  } catch (e) {
    console.error(e);
  }
};

// Excalidraw の要素の versionNonce（31 bit の整数）
const newNonce = () => Math.floor(Math.random() * 2 ** 31);

// 画面の中身を送る間隔（ミリ秒）。ccc2 はこれを自動の保存と Agent の差分の基にする
const SCENE_INTERVAL = 300;

// 要素の文（文字の要素はそのもの。囲みの中の文字は囲みの文として見せる）
function elementText(el, byId) {
  if (el.type === "text") return el.text;
  if (el.type === "frame" || el.type === "magicframe") return el.name ?? "";
  const bound = (el.boundElements ?? []).find((b) => b.type === "text");
  return bound ? (byId.get(bound.id)?.text ?? "") : "";
}

// 選んだ要素を、Main session に渡す短い形にする
function summarize(api) {
  const all = api.getSceneElements();
  const byId = new Map(all.map((e) => [e.id, e]));
  const sel = api.getAppState().selectedElementIds;
  const picked = all.filter((e) => sel[e.id]);
  // 囲みの中の文字だけを選んだときも、囲みを指す
  return picked
    .filter((e) => !(e.type === "text" && e.containerId && sel[e.containerId]))
    .map((e) => ({
      id: e.id,
      type: e.type,
      text: elementText(e, byId).slice(0, 400),
      x: Math.round(e.x),
      y: Math.round(e.y),
      w: Math.round(e.width),
      h: Math.round(e.height),
    }));
}

function Highlights({ boxes }) {
  return (
    <div style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex: 10 }}>
      {boxes.map((b) => (
        <div
          key={b.key}
          style={{
            position: "absolute",
            left: b.x - 6,
            top: b.y - 6,
            width: b.w + 12,
            height: b.h + 12,
            border: "3px solid #f08c00",
            borderRadius: 8,
            boxShadow: "0 0 12px #ffd43b",
            animation: "ccc2-flash 3s ease-out forwards",
          }}
        />
      ))}
      <style>{"@keyframes ccc2-flash { 0% {opacity:1} 70% {opacity:1} 100% {opacity:0} }"}</style>
    </div>
  );
}

function AskPanel({ api, config, onClose, onSent }) {
  const [text, setText] = useState("");
  const [dest, setDest] = useState(config.epic ? "epic" : "main");
  const [count, setCount] = useState(0);
  const ref = useRef(null);
  useEffect(() => {
    setCount(summarize(api).length);
    ref.current?.focus();
  }, [api]);
  const send = () => {
    const selection = summarize(api);
    if (!text.trim()) return;
    post({ type: "ask", dest, text, selection });
    onSent();
  };
  return (
    <div
      style={{
        position: "fixed",
        right: 16,
        top: 64,
        width: 360,
        zIndex: 20,
        background: "var(--island-bg-color, #fff)",
        color: "var(--text-primary-color, #1b1b1f)",
        boxShadow: "0 4px 24px rgba(0,0,0,.2)",
        borderRadius: 8,
        padding: 12,
        fontSize: 13,
      }}
    >
      <div style={{ fontWeight: 600, marginBottom: 6 }}>選んで頼む（選んだ要素 {count} 件）</div>
      <textarea
        ref={ref}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          // 変換中（IME）の Enter は送らない。⌘Enter で送る
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing) {
            e.preventDefault();
            send();
          }
          if (e.key === "Escape" && !e.nativeEvent.isComposing) onClose();
        }}
        placeholder="例: ここをもう少し派手に / abc.md の内容をこの部分に入れて"
        rows={5}
        style={{ width: "100%", boxSizing: "border-box", fontSize: 13 }}
      />
      <div style={{ display: "flex", gap: 8, alignItems: "center", marginTop: 8 }}>
        <span>送り先</span>
        <select value={dest} onChange={(e) => setDest(e.target.value)}>
          {config.epic ? <option value="epic">Epic #{config.epic} の Epic Agent</option> : null}
          <option value="main">Main session</option>
        </select>
        <span style={{ flex: 1 }} />
        <button onClick={onClose}>やめる</button>
        <button onClick={send} disabled={!text.trim()} title="⌘Enter">
          送る
        </button>
      </div>
    </div>
  );
}

function App({ initial, config }) {
  const [api, setApi] = useState(null);
  const [asking, setAsking] = useState(false);
  const [toast, setToast] = useState(null);
  const [boxes, setBoxes] = useState([]);
  const last = useRef({ key: "", timer: null, pending: null });

  // 画面の中身を ccc2 に送る（間引く。版と選択が変わらなければ送らない）
  const flush = useCallback(() => {
    const p = last.current.pending;
    last.current.timer = null;
    if (!p) return;
    last.current.pending = null;
    const { elements, appState, files } = p;
    post({
      type: "scene",
      json: serializeAsJSON(elements, appState, files, "local"),
      selected: Object.keys(appState.selectedElementIds ?? {}),
      editing: appState.editingTextElement?.id ?? appState.newElement?.id ?? null,
    });
  }, []);

  const onChange = useCallback(
    (elements, appState, files) => {
      const key = [
        getSceneVersion(elements),
        Object.keys(appState.selectedElementIds ?? {}).join(","),
        appState.editingTextElement?.id ?? "",
        appState.viewBackgroundColor,
        Object.keys(files ?? {}).length,
      ].join("|");
      if (key === last.current.key) return;
      last.current.key = key;
      last.current.pending = { elements, appState, files };
      if (!last.current.timer) last.current.timer = setTimeout(flush, SCENE_INTERVAL);
    },
    [flush],
  );

  // 変わった所を光らせる（画面の座標に直して 3 秒だけ枠を出す）
  const flash = useCallback(
    (ids) => {
      if (!api || !ids.length) return;
      const st = api.getAppState();
      const els = api.getSceneElements().filter((e) => ids.includes(e.id));
      const now = Date.now();
      setBoxes(
        els.map((e, i) => {
          const a = sceneCoordsToViewportCoords({ sceneX: e.x, sceneY: e.y }, st);
          return {
            key: `${now}-${i}`,
            x: a.x - st.offsetLeft,
            y: a.y - st.offsetTop,
            w: Math.abs(e.width) * st.zoom.value,
            h: Math.abs(e.height) * st.zoom.value,
          };
        }),
      );
      setTimeout(() => setBoxes([]), 3200);
    },
    [api],
  );

  useEffect(() => {
    if (!api) return;
    window.ccc2 = {
      // Agent の差分を当てる。人間が選んでいる・編集している要素と、ccc2 が基にした版から変わった要素は触らない
      applyRemote(reqId, payload) {
        const st = api.getAppState();
        // 「選んで頼む」で送った要素（allow）は、選んだままでも触ってよい。文字の編集中・描いている途中は守る
        const allow = new Set(payload.allow ?? []);
        const busy = new Set(Object.keys(st.selectedElementIds ?? {}).filter((id) => !allow.has(id)));
        if (st.editingTextElement) busy.add(st.editingTextElement.id);
        if (st.newElement) busy.add(st.newElement.id);
        const cur = api.getSceneElementsIncludingDeleted();
        const byId = new Map(cur.map((e) => [e.id, e]));
        const base = payload.base ?? {};
        const skipped = [];
        const touched = [];
        const incoming = restoreElements(payload.upsert ?? [], null, { refreshDimensions: false });
        const next = new Map(byId);
        for (const el of incoming) {
          const now = byId.get(el.id);
          if (now && (busy.has(el.id) || (base[el.id] != null && now.version !== base[el.id]))) {
            skipped.push(el.id);
            continue;
          }
          // ccc2 は版と versionNonce を変えて渡す。念のため、今のものと同じ versionNonce なら変える（履歴に入れるため）
          next.set(el.id, {
            ...el,
            version: Math.max(el.version ?? 1, (now?.version ?? 0) + 1),
            versionNonce: now && now.versionNonce === el.versionNonce ? newNonce() : el.versionNonce,
          });
          touched.push(el.id);
        }
        const removed = new Map((payload.removed ?? []).map((e) => [e.id, e]));
        for (const id of payload.delete ?? []) {
          const now = byId.get(id);
          if (!now) continue;
          if (busy.has(id) || (base[id] != null && now.version !== base[id])) {
            skipped.push(id);
            continue;
          }
          // versionNonce も変える（Excalidraw の取り消しの履歴は versionNonce の違いで変化を見つけるので、
          // 変えないと消したことが履歴に入らず、⌘Z で戻らない）
          const r = removed.get(id);
          next.set(id, {
            ...now,
            isDeleted: true,
            version: Math.max(now.version + 1, r?.version ?? 0),
            versionNonce: r && r.versionNonce !== now.versionNonce ? r.versionNonce : newNonce(),
            updated: Date.now(),
          });
        }
        // 元の並び（重なりの順）を保ち、新しいものは後ろに足す
        const order = cur.map((e) => e.id);
        for (const el of incoming) if (!byId.has(el.id)) order.push(el.id);
        api.updateScene({
          elements: order.map((id) => next.get(id)).filter(Boolean),
          captureUpdate: CaptureUpdateAction.IMMEDIATELY,
        });
        // ccc2 の写しをすぐ新しくする（続けて来る頼みを、当てた後の中身に当てるため）
        const after = api.getAppState();
        post({
          type: "scene",
          json: serializeAsJSON(api.getSceneElements(), after, api.getFiles(), "local"),
          selected: Object.keys(after.selectedElementIds ?? {}),
          editing: after.editingTextElement?.id ?? after.newElement?.id ?? null,
        });
        setTimeout(() => flash(touched), 50);
        post({ type: "applied", reqId, skipped: [...new Set(skipped)] });
      },
      // 書き出す（Excalidraw そのものの見た目）。png は base64 で返す
      async exportScene(reqId, format) {
        try {
          const elements = api.getSceneElements();
          const appState = { ...api.getAppState(), exportBackground: true };
          const files = api.getFiles();
          if (format === "png") {
            const blob = await exportToBlob({ elements, appState, files, mimeType: "image/png" });
            const buf = new Uint8Array(await blob.arrayBuffer());
            let s = "";
            for (let i = 0; i < buf.length; i += 0x8000) s += String.fromCharCode(...buf.subarray(i, i + 0x8000));
            post({ type: "exported", reqId, format, data: btoa(s) });
          } else {
            const svg = await exportToSvg({ elements, appState, files });
            post({ type: "exported", reqId, format: "svg", data: svg.outerHTML });
          }
        } catch (e) {
          post({ type: "exported", reqId, format, error: String(e) });
        }
      },
      toast(text) {
        setToast(text);
        setTimeout(() => setToast((t) => (t === text ? null : t)), 4000);
      },
      // 閉じる前などに、待っている中身をすぐ送る
      flush,
    };
    post({ type: "ready" });
  }, [api, flash, flush]);

  // ⌘S: すぐ保存する（待っている中身を送ってから）
  useEffect(() => {
    const onKey = (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        e.stopPropagation();
        flush();
        post({ type: "save" });
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [flush]);

  return (
    <>
      <Excalidraw
        excalidrawAPI={setApi}
        initialData={initial}
        onChange={onChange}
        langCode="ja-JP"
        name={config.name}
        UIOptions={{ canvasActions: { loadScene: false, saveToActiveFile: false, export: { saveFileToDisk: false } } }}
        renderTopRightUI={() => (
          <button
            className="ccc2-ask"
            title="選んだ要素と指示の文を Main session（Epic から開いたときは Epic Agent）へ送る"
            onClick={() => setAsking((v) => !v)}
            style={{ padding: "6px 10px", borderRadius: 8, border: "1px solid #a5d8ff", background: "#e7f5ff", cursor: "pointer" }}
          >
            選んで頼む
          </button>
        )}
      />
      {asking && api ? (
        <AskPanel
          api={api}
          config={config}
          onClose={() => setAsking(false)}
          onSent={() => setAsking(false)}
        />
      ) : null}
      <Highlights boxes={boxes} />
      {toast ? (
        <div
          style={{
            position: "fixed",
            left: "50%",
            bottom: 72,
            transform: "translateX(-50%)",
            background: "#1b1b1f",
            color: "#fff",
            padding: "8px 14px",
            borderRadius: 8,
            zIndex: 30,
            fontSize: 13,
          }}
        >
          {toast}
        </div>
      ) : null}
    </>
  );
}

async function main() {
  const [config, scene] = await Promise.all([
    fetch("ccc2wb://app/config.json").then((r) => r.json()).catch(() => ({})),
    fetch("ccc2wb://app/scene.json").then((r) => r.text()).catch(() => ""),
  ]);
  let initial = { elements: [], appState: {}, files: {} };
  if (scene.trim()) {
    try {
      const d = JSON.parse(scene);
      initial = {
        elements: d.elements ?? [],
        appState: { ...(d.appState ?? {}), collaborators: new Map() },
        files: d.files ?? {},
        scrollToContent: true,
      };
    } catch (e) {
      post({ type: "error", text: `ファイルを読めませんでした: ${e}` });
    }
  }
  createRoot(document.getElementById("root")).render(<App initial={initial} config={config} />);
}

main();
