//! ホワイトボードの窓（Excalidraw）。設計は docs/ccc2-whiteboard.md。
//!
//! - 窓は WKWebView（webview.rs。macOS だけ）。GPUI の側はここで、窓から届いたものを 150ms ごとに受け取って処理する
//! - 保存: 画面の中身は変わるたびに（300ms に 1 回まで）届く。変わってから 1 秒たったら自動で書き、⌘S ・閉じたときはすぐ書く
//! - 道具（ccc2-mcp の board_*）からの頼みは、アカウントのディレクトリの whiteboard/ で受け渡す
//!   （ccc2_mcp::whiteboard::live）。開いている間は 1 秒ごとに「開いている印」を書き直す
//! - 「選んで頼む」は、選んだ要素と指示の文を、Main session（Project の札付き）か Epic Agent へ送る

#[cfg(target_os = "macos")]
mod webview;

use crate::ui::explorer::Owner;
use ccc2_mcp::whiteboard::{live::Spool, ops, scene::Scene};
use gpui::{App, AsyncApp};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 拡張子。
pub const EXT: &str = "excalidraw";
/// 変わってから自動で保存するまで。
const AUTOSAVE: Duration = Duration::from_millis(1000);
/// 開いている印を書き直す間隔。
const HEARTBEAT: Duration = Duration::from_millis(1000);
/// 画面に頼んだこと（当てる・書き出す）の答えを待つ長さ（道具の側は 15 秒で諦める）。
const PENDING_LIMIT: Duration = Duration::from_secs(12);

pub fn is_board(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == EXT)
}

/// 窓を開くときに要るもの。
#[derive(Debug, Clone)]
pub struct Opener {
    /// 送り先のアカウントと、Epic の worktree から開いたならその Epic
    pub owner: Option<Owner>,
    /// 道具と受け渡すアカウントのディレクトリ
    pub account_dir: Option<PathBuf>,
    /// 根（Project・worktree のディレクトリ）。題・道具に渡す相対パスに使う
    pub root: PathBuf,
}

struct Board {
    path: PathBuf,
    rel: String,
    opener: Opener,
    /// 画面から届いた最後の中身（serializeAsJSON の文）
    scene: Option<String>,
    /// Agent が触らない要素（人間が選んでいる・編集している。ただし「選んで頼む」で送った要素は、選びを変えるまで外す）
    busy: Vec<String>,
    /// 人間が選んでいる要素（並べ替え済み）
    selected: Vec<String>,
    /// 文字を編集中・描いている途中の要素
    editing: Option<String>,
    /// 「選んで頼む」で送ったときに選んでいた要素（並べ替え済み）。依頼の対象なので、文字の編集中でなければ Agent が触ってよい
    asked: Vec<String>,
    dirty: bool,
    changed_at: Instant,
    announced_at: Option<Instant>,
    announced_busy: Vec<String>,
    ready: bool,
    /// 画面に頼んで答えを待っているもの（画面への頼みの id → 道具の頼み）
    pending: HashMap<String, Pending>,
}

struct Pending {
    spool_id: String,
    report: String,
    since: Instant,
}

thread_local! {
    static BOARDS: RefCell<HashMap<u64, Board>> = RefCell::new(HashMap::new());
    static POLLING: Cell<bool> = const { Cell::new(false) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// 画面のファイル（同梱したもの）の場所。
/// 1. 環境変数 CCC2_WHITEBOARD_DIR 2. ccc2.app/Contents/Resources/whiteboard 3. 開発: リポジトリの web/whiteboard/dist
pub fn asset_dir() -> Option<PathBuf> {
    let ok = |p: PathBuf| p.join("index.html").is_file().then_some(p);
    if let Some(d) = std::env::var_os("CCC2_WHITEBOARD_DIR") {
        return ok(PathBuf::from(d));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    if let Some(p) = ok(dir.join("../Resources/whiteboard")) {
        return Some(p);
    }
    dir.ancestors()
        .take(5)
        .find_map(|a| ok(a.join("web/whiteboard/dist")))
}

/// 新しいボードを `dir` に作る（whiteboard.excalidraw、あれば whiteboard-2.excalidraw …）。
pub fn create(dir: &Path) -> Result<PathBuf, String> {
    let p = (1..1000)
        .map(|n| {
            dir.join(if n == 1 {
                format!("whiteboard.{EXT}")
            } else {
                format!("whiteboard-{n}.{EXT}")
            })
        })
        .find(|p| !p.exists())
        .ok_or("名前を決められませんでした")?;
    Scene::empty().save(&p)?;
    Ok(p)
}

/// 窓を開く（同じファイルが開いていれば前に出す）。
pub fn open(path: PathBuf, opener: Opener, cx: &mut App) -> Result<(), String> {
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let open = BOARDS.with(|b| {
        b.borrow()
            .iter()
            .find(|(_, x)| x.path == path)
            .map(|(t, _)| *t)
    });
    if let Some(t) = open {
        #[cfg(target_os = "macos")]
        webview::focus(t);
        let _ = t;
        return Ok(());
    }
    open_new(path, opener, cx)
}

#[cfg(not(target_os = "macos"))]
fn open_new(_path: PathBuf, _opener: Opener, _cx: &mut App) -> Result<(), String> {
    Err("ホワイトボードは macOS でだけ使えます".into())
}

#[cfg(target_os = "macos")]
fn open_new(path: PathBuf, opener: Opener, cx: &mut App) -> Result<(), String> {
    if path.exists() {
        // 壊れたファイルは開かない（開いて保存すると上書きしてしまう）
        Scene::load(&path)?;
    }
    let root = std::fs::canonicalize(&opener.root).unwrap_or(opener.root.clone());
    let rel = path
        .strip_prefix(&root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.display().to_string());
    let token = NEXT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    let config = json!({
        "name": path.file_stem().map(|s| s.to_string_lossy().into_owned()),
        "file": rel,
        "epic": opener.owner.as_ref().and_then(|o| o.epic),
    });
    let serve = make_serve(asset_dir(), path.clone(), config);
    let dev = std::env::var_os("CCC2_WHITEBOARD_DEV").is_some();
    webview::open(token, &title(&rel, false), serve, dev);
    BOARDS.with(|b| {
        b.borrow_mut().insert(
            token,
            Board {
                path,
                rel,
                opener,
                scene: None,
                busy: Vec::new(),
                selected: Vec::new(),
                editing: None,
                asked: Vec::new(),
                dirty: false,
                changed_at: Instant::now(),
                announced_at: None,
                announced_busy: Vec::new(),
                ready: false,
                pending: HashMap::new(),
            },
        )
    });
    start_polling(cx);
    Ok(())
}

/// 開発の確かめ用: 開いているすべての窓で JS を走らせる（dev.rs の `wb-eval`）。
pub fn eval_all(js: &str) {
    let tokens: Vec<u64> = BOARDS.with(|b| b.borrow().keys().copied().collect());
    for t in tokens {
        eval(t, js);
    }
}

fn title(rel: &str, dirty: bool) -> String {
    format!(
        "ホワイトボード — {rel}{}",
        if dirty { "（未保存）" } else { "" }
    )
}

/// 画面のファイルを返す関数。パスは `..` を含むものを断り、画面のディレクトリの中だけを読む。
#[cfg(target_os = "macos")]
fn make_serve(assets: Option<PathBuf>, board: PathBuf, config: Value) -> webview::Serve {
    std::rc::Rc::new(move |path: &str| -> Option<(Vec<u8>, String)> {
        let p = path.trim_start_matches('/');
        match p {
            "config.json" => return Some((config.to_string().into_bytes(), mime(p))),
            "scene.json" => {
                return Some((std::fs::read(&board).unwrap_or_default(), mime(p)));
            }
            _ => {}
        }
        let Some(dir) = &assets else {
            return Some((missing_html().into_bytes(), mime("x.html")));
        };
        let p = if p.is_empty() { "index.html" } else { p };
        if p.split('/').any(|c| c == ".." || c.is_empty()) {
            return None;
        }
        std::fs::read(dir.join(p)).ok().map(|b| (b, mime(p)))
    })
}

fn missing_html() -> String {
    "<!doctype html><meta charset=utf-8><body style='font:14px -apple-system,sans-serif;padding:24px'>\
     <h3>ホワイトボードの画面のファイルがありません</h3>\
     <p>リポジトリで <code>just whiteboard</code> を実行してから開き直してください（docs/ccc2-whiteboard.md 3 章）。\
     配布のアプリでは <code>just app</code> が ccc2.app/Contents/Resources/whiteboard に入れます。</p>"
        .to_string()
}

pub fn mime(p: &str) -> String {
    let ext = p.rsplit('.').next().unwrap_or("");
    match ext {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn start_polling(cx: &mut App) {
    if POLLING.with(|p| p.replace(true)) {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let alive = cx.update(tick);
            if !alive {
                POLLING.with(|p| p.set(false));
                break;
            }
        }
    })
    .detach();
}

/// 1 回分の処理。開いている窓が残っていれば true。
fn tick(cx: &mut App) -> bool {
    #[cfg(target_os = "macos")]
    for ev in webview::take_events() {
        match ev {
            webview::Event::Message(t, body) => {
                if let Ok(v) = serde_json::from_str::<Value>(&body) {
                    on_message(t, v, cx);
                }
            }
            webview::Event::Closed(t) => on_closed(t),
        }
    }
    let tokens: Vec<u64> = BOARDS.with(|b| b.borrow().keys().copied().collect());
    for t in &tokens {
        housekeeping(*t);
    }
    !tokens.is_empty()
}

fn with_board<R>(t: u64, f: impl FnOnce(&mut Board) -> R) -> Option<R> {
    BOARDS.with(|b| b.borrow_mut().get_mut(&t).map(f))
}

fn spool(b: &Board) -> Option<Spool> {
    b.opener.account_dir.as_deref().map(Spool::new)
}

#[cfg(target_os = "macos")]
fn eval(t: u64, js: &str) {
    webview::eval(t, js)
}
#[cfg(not(target_os = "macos"))]
fn eval(_t: u64, _js: &str) {}

fn toast(t: u64, text: &str) {
    eval(
        t,
        &format!(
            "window.ccc2 && window.ccc2.toast({})",
            Value::String(text.into())
        ),
    );
}

fn save(b: &mut Board) -> Result<(), String> {
    if let Some(s) = &b.scene {
        // 画面の中身が .excalidraw として読めるときだけ書く
        Scene::parse(s)?;
        ccc2_mcp::whiteboard::scene::write_atomic(&b.path, s.as_bytes())?;
    }
    b.dirty = false;
    Ok(())
}

#[cfg(target_os = "macos")]
fn set_title(t: u64, b: &Board) {
    webview::set_title(t, &title(&b.rel, b.dirty));
}
#[cfg(not(target_os = "macos"))]
fn set_title(_t: u64, _b: &Board) {}

fn on_message(t: u64, v: Value, cx: &mut App) {
    match v["type"].as_str().unwrap_or("") {
        "ready" => {
            with_board(t, |b| b.ready = true);
        }
        "scene" => {
            with_board(t, |b| {
                let json = v["json"].as_str().unwrap_or("").to_string();
                let mut selected: Vec<String> = v["selected"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect();
                selected.sort();
                selected.dedup();
                // 選びを変えたら、送った要素も守る対象に戻す
                if b.asked != selected {
                    b.asked.clear();
                }
                b.selected = selected;
                b.editing = v["editing"].as_str().map(String::from);
                b.busy = busy_of(&b.selected, b.editing.as_deref(), &b.asked);
                if b.scene.as_deref() != Some(json.as_str()) {
                    // 最初に届いたもの（読み込んだまま）は保存しない
                    let first = b.scene.is_none();
                    b.scene = Some(json);
                    if !first {
                        b.dirty = true;
                        b.changed_at = Instant::now();
                        set_title(t, b);
                    }
                }
            });
        }
        "save" => {
            let r = with_board(t, |b| {
                let r = save(b);
                set_title(t, b);
                r
            });
            match r {
                Some(Ok(())) => toast(t, "保存しました"),
                Some(Err(e)) => toast(t, &format!("保存できませんでした: {e}")),
                None => {}
            }
        }
        "ask" => {
            let msg = with_board(t, |b| {
                // 送った要素は依頼の対象なので、選んだままでも Agent が触れるようにする（文字の編集中は除く）
                b.asked = b.selected.clone();
                b.busy = busy_of(&b.selected, b.editing.as_deref(), &b.asked);
                (b.opener.clone(), b.rel.clone(), b.path.clone())
            });
            if let Some((opener, rel, path)) = msg {
                let to_epic = v["dest"] == "epic";
                let text = ask_text(&rel, &v["selection"], v["text"].as_str().unwrap_or(""));
                let r = send_ask(&opener, &path, to_epic, text, cx);
                toast(
                    t,
                    &match r {
                        Ok(m) => m,
                        Err(e) => format!("送れませんでした: {e}"),
                    },
                );
            }
        }
        "applied" => {
            let req = v["reqId"].as_str().unwrap_or("").to_string();
            with_board(t, |b| {
                if let Some(p) = b.pending.remove(&req) {
                    let skipped: Vec<String> = v["skipped"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect();
                    let mut text = p.report;
                    if !skipped.is_empty() {
                        text += &format!(
                            "\n画面で当てなかった要素（人間がその間に選んだ・直した）: {}",
                            skipped.join(", ")
                        );
                    }
                    if let Some(sp) = spool(b) {
                        let _ =
                            sp.respond(&b.path, &p.spool_id, &json!({"ok": true, "text": text}));
                    }
                }
            });
        }
        "exported" => {
            let req = v["reqId"].as_str().unwrap_or("").to_string();
            with_board(t, |b| {
                if let Some(p) = b.pending.remove(&req)
                    && let Some(sp) = spool(b)
                {
                    let _ = sp.respond(
                        &b.path,
                        &p.spool_id,
                        &json!({"ok": v["error"].is_null(), "data": v["data"], "error": v["error"]}),
                    );
                }
            });
        }
        "error" => toast(t, v["text"].as_str().unwrap_or("")),
        _ => {}
    }
}

fn on_closed(t: u64) {
    let b = BOARDS.with(|b| b.borrow_mut().remove(&t));
    if let Some(mut b) = b {
        if b.dirty {
            let _ = save(&mut b);
        }
        if let Some(sp) = spool(&b) {
            for p in b.pending.values() {
                let _ = sp.respond(
                    &b.path,
                    &p.spool_id,
                    &json!({"ok": false, "text": "窓が閉じました。もう一度試すとファイルに直接書きます"}),
                );
            }
            sp.withdraw(&b.path);
        }
    }
    #[cfg(target_os = "macos")]
    webview::release(t);
}

/// 自動の保存・開いている印・道具の頼み・待ちすぎた頼み。
fn housekeeping(t: u64) {
    let mut evals: Vec<String> = Vec::new();
    with_board(t, |b| {
        if b.dirty && b.changed_at.elapsed() >= AUTOSAVE {
            let _ = save(b);
            set_title(t, b);
        }
        let Some(sp) = spool(b) else { return };
        if b.announced_at.is_none_or(|a| a.elapsed() >= HEARTBEAT) || b.announced_busy != b.busy {
            let _ = sp.announce(&b.path, &b.busy);
            b.announced_at = Some(Instant::now());
            b.announced_busy = b.busy.clone();
        }
        // 待ちすぎた頼みは断る
        let late: Vec<String> = b
            .pending
            .iter()
            .filter(|(_, p)| p.since.elapsed() > PENDING_LIMIT)
            .map(|(k, _)| k.clone())
            .collect();
        for k in late {
            if let Some(p) = b.pending.remove(&k) {
                let _ = sp.respond(
                    &b.path,
                    &p.spool_id,
                    &json!({"ok": false, "text": "画面が答えませんでした"}),
                );
            }
        }
        for req in sp.take_requests(&b.path) {
            if let Some(js) = handle_request(b, &sp, &req) {
                evals.push(js);
            }
        }
    });
    for js in evals {
        eval(t, &js);
    }
}

/// 道具の頼みを処理する。画面に頼むものは、走らせる JS を返す。
fn handle_request(b: &mut Board, sp: &Spool, req: &Value) -> Option<String> {
    let id = req["id"].as_str().unwrap_or("").to_string();
    let answer = |v: Value| {
        let _ = sp.respond(&b.path, &id, &v);
    };
    // 画面の今の中身（まだ届いていなければファイル）
    let current = b
        .scene
        .clone()
        .or_else(|| std::fs::read_to_string(&b.path).ok())
        .unwrap_or_default();
    match req["kind"].as_str().unwrap_or("") {
        "read" => {
            answer(json!({"ok": true, "scene": current, "busy": b.busy, "asked": b.asked}));
            None
        }
        "apply" if b.ready => {
            let scene = match Scene::parse(&current) {
                Ok(s) => s,
                Err(e) => {
                    answer(json!({"ok": false, "text": e}));
                    return None;
                }
            };
            let busy: HashSet<String> = b.busy.iter().cloned().collect();
            let ops_list = req["ops"].as_array().cloned().unwrap_or_default();
            match ops::apply(&scene, &ops_list, &busy) {
                Ok(a) if a.upsert.is_empty() && a.deleted.is_empty() => {
                    answer(
                        json!({"ok": false, "text": format!("何も当てませんでした\n{}", a.report())}),
                    );
                    None
                }
                Ok(a) => {
                    let js_id = format!("r{}", id);
                    b.pending.insert(
                        js_id.clone(),
                        Pending {
                            spool_id: id.clone(),
                            report: a.report(),
                            since: Instant::now(),
                        },
                    );
                    // 画面でも同じ決まりで守る（送った要素は、編集中でなければ触ってよい）
                    let mut payload = a.payload();
                    payload["allow"] = json!(b.asked);
                    Some(format!(
                        "window.ccc2.applyRemote({}, {})",
                        Value::String(js_id),
                        payload
                    ))
                }
                Err(e) => {
                    answer(json!({"ok": false, "text": e}));
                    None
                }
            }
        }
        "export" if b.ready => {
            let js_id = format!("e{}", id);
            b.pending.insert(
                js_id.clone(),
                Pending {
                    spool_id: id.clone(),
                    report: String::new(),
                    since: Instant::now(),
                },
            );
            let fmt = if req["format"] == "png" { "png" } else { "svg" };
            Some(format!(
                "window.ccc2.exportScene({}, {})",
                Value::String(js_id),
                Value::String(fmt.into())
            ))
        }
        "apply" | "export" => {
            answer(
                json!({"ok": false, "text": "窓の画面がまだ読み込み中です。少し待ってからもう一度試してください"}),
            );
            None
        }
        other => {
            answer(json!({"ok": false, "text": format!("知らない頼みです: {other}")}));
            None
        }
    }
}

/// Agent が触らない要素: 選んでいる要素（「選んで頼む」で送ったものを除く）と、編集中の要素（送ったものでも守る）。
pub fn busy_of(selected: &[String], editing: Option<&str>, asked: &[String]) -> Vec<String> {
    let mut v: Vec<String> = selected
        .iter()
        .filter(|s| !asked.contains(s))
        .cloned()
        .chain(editing.map(String::from))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// 「選んで頼む」の文の見出し（役割の説明の「ホワイトボード」の項と同じ名前）。
pub const ASK_HEADER: &str = "[ホワイトボードの依頼]";

/// 「選んで頼む」の文。
pub fn ask_text(rel: &str, selection: &Value, text: &str) -> String {
    let items: Vec<String> = selection
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let t = e["type"].as_str().unwrap_or("");
            let label = ccc2_mcp::whiteboard::read::type_label(t);
            let body = e["text"].as_str().unwrap_or("").replace('\n', " / ");
            let pos = format!(
                "({},{} {}x{})",
                e["x"].as_i64().unwrap_or(0),
                e["y"].as_i64().unwrap_or(0),
                e["w"].as_i64().unwrap_or(0),
                e["h"].as_i64().unwrap_or(0)
            );
            if body.is_empty() {
                format!("- [{}] {label} {pos}", e["id"].as_str().unwrap_or(""))
            } else {
                format!(
                    "- [{}] {label} {pos}「{body}」",
                    e["id"].as_str().unwrap_or("")
                )
            }
        })
        .collect();
    // 決まった形（見出し＋項目）。受け取り方は役割の説明（launch.rs）にある
    let sel = if items.is_empty() {
        "selected: （なし）".to_string()
    } else {
        format!("selected:\n{}", items.join("\n"))
    };
    // 複数行の指示は、続きの行を字下げして項目の中に収める
    let desc = text.trim().replace('\n', "\n  ");
    format!("{ASK_HEADER}\nfrom: {rel}\nwindow: open\ndescription: {desc}\n{sel}")
}

/// 会話の欄での「選んで頼む」の文の見せ方（表示だけ。Agent への入力・記録・検索は全文のまま）。
pub struct AskDisplay {
    /// いつも見せる部分（見出しの行・from・description）
    pub shown: String,
    /// 折りたたむ部分（window・selected など）
    pub folded: String,
    /// 折りたたんだときの 1 行
    pub title: String,
}

/// `[ホワイトボードの依頼]` の文なら、見せる部分と折りたたむ部分に分ける（違えば None）。
/// 項目の続きの行（字下げした行・`- ` の行）は、その項目に付ける。
pub fn ask_display(text: &str) -> Option<AskDisplay> {
    let lines: Vec<&str> = text.lines().collect();
    let head = lines.iter().position(|l| l.contains(ASK_HEADER))?;
    let mut shown: Vec<&str> = lines[..=head].to_vec();
    let mut folded: Vec<&str> = Vec::new();
    let mut show_current = true;
    let mut selected = 0;
    let mut in_selected = false;
    for l in &lines[head + 1..] {
        let cont = l.starts_with(' ') || l.starts_with('\t') || l.starts_with("- ");
        if !cont {
            let field = l.split(':').next().unwrap_or("").trim();
            show_current = matches!(field, "from" | "description");
            in_selected = field == "selected";
        } else if in_selected && l.starts_with("- ") {
            selected += 1;
        }
        if show_current {
            shown.push(l);
        } else {
            folded.push(l);
        }
    }
    if folded.is_empty() {
        return None;
    }
    let title = if selected > 0 {
        format!("選んだ要素 {selected} 件と、細かい項目")
    } else {
        "細かい項目".to_string()
    };
    Some(AskDisplay {
        shown: shown.join("\n"),
        folded: folded.join("\n"),
        title,
    })
}

/// アカウントのウィンドウを通して送る。
fn send_ask(
    opener: &Opener,
    path: &Path,
    to_epic: bool,
    text: String,
    cx: &mut App,
) -> Result<String, String> {
    let owner = opener
        .owner
        .clone()
        .ok_or("送り先のアカウントが分かりません")?;
    let w = cx
        .global::<crate::ui::workspace::Workspace>()
        .open
        .get(&owner.account)
        .and_then(|o| o.window)
        .ok_or("アカウントのウィンドウが閉じています。開いてからもう一度押してください")?;
    let epic = if to_epic { owner.epic } else { None };
    let path = path.to_path_buf();
    w.update(cx, |app, _, cx| app.send_board_ask(epic, &path, text, cx))
        .map_err(|e| e.to_string())?
}

/// Explorer から開く。
pub fn open_from_explorer(
    path: PathBuf,
    root: PathBuf,
    owner: Option<Owner>,
    cx: &mut App,
) -> Result<(), String> {
    let account_dir = owner
        .as_ref()
        .map(|o| crate::config::Paths::for_account(&o.account).dir);
    open(
        path,
        Opener {
            owner,
            account_dir,
            root,
        },
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_text_lists_selection_and_instruction() {
        let t = ask_text(
            "docs/a.excalidraw",
            &json!([{"id": "e1", "type": "rectangle", "text": "価格\n安い", "x": 10, "y": 20, "w": 160, "h": 80}]),
            " ここを派手に ",
        );
        assert_eq!(
            t,
            "[ホワイトボードの依頼]\nfrom: docs/a.excalidraw\nwindow: open\ndescription: ここを派手に\nselected:\n- [e1] 四角 (10,20 160x80)「価格 / 安い」"
        );
        let none = ask_text("a.excalidraw", &json!([]), "1 行目\n2 行目");
        assert!(
            none.ends_with("description: 1 行目\n  2 行目\nselected: （なし）"),
            "{none}"
        );
    }

    #[test]
    fn ask_display_shows_from_and_description_and_folds_the_rest() {
        let t = ask_text(
            "a/b.excalidraw",
            &json!([
                {"id": "e1", "type": "rectangle", "text": "A", "x": 0, "y": 0, "w": 1, "h": 1},
                {"id": "e2", "type": "text", "text": "B", "x": 0, "y": 0, "w": 1, "h": 1},
            ]),
            "俳句を\n入れて",
        );
        // Main session へは札が付き、Epic Agent へは [ccc] の頭が付く
        for prefix in ["", "[ccc] 人間からの指示: "] {
            let d = ask_display(&format!("{prefix}{t}")).unwrap();
            assert_eq!(
                d.shown,
                format!(
                    "{prefix}[ホワイトボードの依頼]\nfrom: a/b.excalidraw\ndescription: 俳句を\n  入れて"
                )
            );
            assert_eq!(
                d.folded,
                "window: open\nselected:\n- [e1] 四角 (0,0 1x1)「A」\n- [e2] 文字 (0,0 1x1)「B」"
            );
            assert_eq!(d.title, "選んだ要素 2 件と、細かい項目");
        }
        assert!(ask_display("ふつうの文").is_none());
    }

    #[test]
    fn asked_elements_are_not_busy_unless_being_edited() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // ふだんは、選んでいる要素と編集中の要素を守る
        assert_eq!(
            busy_of(&s(&["a", "b"]), Some("c"), &[]),
            s(&["a", "b", "c"])
        );
        // 選んだまま送った要素は守らない（依頼の対象）
        assert!(busy_of(&s(&["a", "b"]), None, &s(&["a", "b"])).is_empty());
        // 送った要素でも、文字を編集中なら守る
        assert_eq!(busy_of(&s(&["a"]), Some("a"), &s(&["a"])), s(&["a"]));
        // 送った後に別の要素を足して選べば、足した要素は守る（送った要素の印は scene の処理で外れる）
        assert_eq!(busy_of(&s(&["a", "x"]), None, &s(&["a"])), s(&["x"]));
    }

    #[test]
    fn create_picks_a_free_name() {
        let d = tempfile::tempdir().unwrap();
        let a = create(d.path()).unwrap();
        let b = create(d.path()).unwrap();
        assert!(a.ends_with("whiteboard.excalidraw"));
        assert!(b.ends_with("whiteboard-2.excalidraw"));
        assert!(Scene::load(&b).is_ok());
    }

    #[test]
    fn mime_types() {
        assert!(mime("a/b.js").starts_with("text/javascript"));
        assert_eq!(mime("x.woff2"), "font/woff2");
        assert_eq!(mime("x.bin"), "application/octet-stream");
    }
}
