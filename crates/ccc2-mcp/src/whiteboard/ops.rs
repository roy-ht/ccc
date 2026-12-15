//! board_apply: 要素の追加・変更・削除・移動を、差分の操作として当てる。
//!
//! - 座標は道具が計算する（`place: {right_of: "id", gap: 40}`・`arrange`・`align` などの相対の指示を受ける）
//! - 版の番号: 操作に `version` を付けると、その要素の今の版と違えば当てずに飛ばす（人間が先に直した）
//! - `busy`（窓で人間が文字を編集中・描いている途中の要素）に触る操作は当てずに飛ばす（選んでいるだけの要素は触れる）
//! - 結果は、変えた要素の最後の形（`upsert`）・消した要素・当てる前の版（`base`）。窓が開いていれば
//!   ccc2 がこれを画面に渡し、閉じていれば道具がファイルに書く

use super::scene::{STICKY_COLOR, Scene, bbox, f, i, measure_text, new_id, random_i32, s};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 当てた結果。
#[derive(Debug, Clone)]
pub struct Applied {
    pub scene: Scene,
    /// 変えた・足した要素（最後の形）
    pub upsert: Vec<Value>,
    /// 消した要素
    pub deleted: Vec<String>,
    /// 当てる前の版（前からあった要素だけ）
    pub base: BTreeMap<String, i64>,
    /// 足した要素（ref, id, 種類）
    pub created: Vec<(Option<String>, String, String)>,
    /// 飛ばした操作（わけ）
    pub skipped: Vec<String>,
}

impl Applied {
    /// 窓（JS）に渡す形。
    /// `removed` は消した要素の最後の形（isDeleted・版・versionNonce を変えたもの）。Excalidraw の取り消しの履歴は
    /// versionNonce の違いで変化を見つけるので、画面はこれをそのまま当てる（足す・消すを 1 回の ⌘Z で戻せるように）。
    pub fn payload(&self) -> Value {
        let removed: Vec<&Value> = self
            .deleted
            .iter()
            .filter_map(|id| {
                self.scene
                    .elements()
                    .iter()
                    .find(|e| e["id"] == id.as_str())
            })
            .collect();
        json!({"upsert": self.upsert, "delete": self.deleted, "removed": removed, "base": self.base})
    }

    /// 道具の返す文。
    pub fn report(&self) -> String {
        let mut out = format!(
            "当てました: 変えた・足した {} 件、消した {} 件",
            self.upsert.len(),
            self.deleted.len()
        );
        if !self.created.is_empty() {
            out += "\n足した要素:";
            for (r, id, t) in &self.created {
                match r {
                    Some(r) => out += &format!("\n- {r} → [{id}] {}", super::read::type_label(t)),
                    None => out += &format!("\n- [{id}] {}", super::read::type_label(t)),
                }
            }
        }
        if !self.skipped.is_empty() {
            out += &format!("\n当てなかった操作（{} 件）:", self.skipped.len());
            for sk in &self.skipped {
                out += &format!("\n- {sk}");
            }
        }
        out
    }
}

const GAP: f64 = 40.0;
const FONT: f64 = 20.0;

struct Ctx<'a> {
    scene: Scene,
    busy: &'a HashSet<String>,
    refs: HashMap<String, String>,
    changed: Vec<String>,
    deleted: Vec<String>,
    base: BTreeMap<String, i64>,
    created: Vec<(Option<String>, String, String)>,
    now: i64,
}

type R<T> = Result<T, String>;

pub fn apply(scene: &Scene, ops: &[Value], busy: &HashSet<String>) -> R<Applied> {
    let mut c = Ctx {
        scene: scene.clone(),
        busy,
        refs: HashMap::new(),
        changed: Vec::new(),
        deleted: Vec::new(),
        base: BTreeMap::new(),
        created: Vec::new(),
        now: now_ms(),
    };
    let mut skipped = Vec::new();
    for (n, op) in ops.iter().enumerate() {
        let name = op["op"].as_str().unwrap_or("");
        // 1 つの操作は全部当てるか全部やめるか（途中で失敗したら、その操作の前に戻す）
        let snap = (
            c.scene.clone(),
            c.changed.clone(),
            c.deleted.clone(),
            c.base.clone(),
            c.created.len(),
            c.refs.clone(),
        );
        let r = match name {
            "add" => c.add(op),
            "update" => c.update(op),
            "move" => c.mv(op),
            "delete" => c.delete(op),
            "align" => c.align(op),
            "arrange" => c.arrange(op),
            "group" => c.group(op, true),
            "ungroup" => c.group(op, false),
            "" => Err("op がありません".into()),
            other => Err(format!(
                "知らない op です: {other}（add・update・move・delete・align・arrange・group・ungroup）"
            )),
        };
        if let Err(why) = r {
            (c.scene, c.changed, c.deleted, c.base) = (snap.0, snap.1, snap.2, snap.3);
            c.created.truncate(snap.4);
            c.refs = snap.5;
            skipped.push(format!("{}番目（{name}）: {why}", n + 1));
        }
    }
    let deleted: HashSet<&String> = c.deleted.iter().collect();
    let mut seen = HashSet::new();
    let upsert = c
        .changed
        .iter()
        .filter(|id| !deleted.contains(id) && seen.insert(id.as_str()))
        .filter_map(|id| c.scene.get(id).cloned())
        .collect();
    let base = c
        .base
        .into_iter()
        .filter(|(id, _)| scene.get(id).is_some())
        .collect();
    Ok(Applied {
        scene: c.scene,
        upsert,
        deleted: c.deleted,
        base,
        created: c.created,
        skipped,
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn num(op: &Value, k: &str) -> Option<f64> {
    op[k].as_f64()
}

fn ids_of(op: &Value) -> Vec<String> {
    match (&op["ids"], &op["id"]) {
        (Value::Array(a), _) => a
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        (_, Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

impl Ctx<'_> {
    /// id か、同じ呼び出しの中で付けた ref を、今ある要素の id にする。
    fn resolve(&self, name: &str) -> R<String> {
        let id = self
            .refs
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string());
        if self.scene.get(&id).is_some() {
            Ok(id)
        } else {
            Err(format!("要素 {name} がありません"))
        }
    }

    fn el(&self, id: &str) -> &Value {
        self.scene.get(id).expect("resolve 済み")
    }

    fn el_mut(&mut self, id: &str) -> &mut Value {
        let p = self.scene.position(id).expect("resolve 済み");
        &mut self.scene.elements_mut()[p]
    }

    /// 触ってよいかを確かめる（人間が触っている・版が違うなら Err）。
    fn check(&self, id: &str, version: Option<i64>) -> R<()> {
        if self.busy.contains(id) {
            return Err(format!(
                "[{id}] は人間が文字を編集中・描いている途中なので触りません"
            ));
        }
        if let Some(v) = version {
            let now = i(self.el(id), "version");
            if now != v {
                return Err(format!(
                    "[{id}] の版が {now} になっています（指定は {v}。board_read で読み直してください）"
                ));
            }
        }
        Ok(())
    }

    /// 変える前に呼ぶ（前の版を覚え、版を上げる）。
    fn touch(&mut self, id: &str) {
        let now = self.now;
        let created = self.created.iter().any(|(_, c, _)| c == id);
        let el = self.el_mut(id);
        let v = i(el, "version");
        el["version"] = json!(v + 1);
        el["versionNonce"] = json!(random_i32());
        el["updated"] = json!(now);
        if !created {
            self.base.entry(id.to_string()).or_insert(v);
        }
        self.changed.push(id.to_string());
    }

    fn push(&mut self, el: Value, r: Option<String>) -> String {
        let id = s(&el, "id").to_string();
        let t = s(&el, "type").to_string();
        if let Some(r) = &r {
            self.refs.insert(r.clone(), id.clone());
        }
        self.scene.elements_mut().push(el);
        self.created.push((r, id.clone(), t));
        self.changed.push(id.clone());
        id
    }

    /// 何も置いていない所（全体の下）。
    fn free_spot(&self) -> (f64, f64) {
        let mut minx: Option<f64> = None;
        let mut bottom: Option<f64> = None;
        for e in self.scene.live() {
            let (x, y, _, h) = bbox(e);
            minx = Some(minx.map_or(x, |m| m.min(x)));
            bottom = Some(bottom.map_or(y + h, |b| b.max(y + h)));
        }
        (minx.unwrap_or(0.0), bottom.map_or(0.0, |b| b + 2.0 * GAP))
    }

    /// `place: {right_of|left_of|below|above: id, gap, align}` から左上を決める。
    fn placed(&self, place: &Value, w: f64, h: f64) -> R<Option<(f64, f64)>> {
        if !place.is_object() {
            return Ok(None);
        }
        let gap = place["gap"].as_f64().unwrap_or(GAP);
        let align = place["align"].as_str().unwrap_or("center");
        for (k, dir) in [
            ("right_of", (1, 0)),
            ("left_of", (-1, 0)),
            ("below", (0, 1)),
            ("above", (0, -1)),
        ] {
            let Some(target) = place[k].as_str() else {
                continue;
            };
            let id = self.resolve(target)?;
            let (tx, ty, tw, th) = bbox(self.el(&id));
            let (x, y) = match dir {
                (1, 0) => (tx + tw + gap, cross(align, ty, th, h)),
                (-1, 0) => (tx - gap - w, cross(align, ty, th, h)),
                (0, 1) => (cross(align, tx, tw, w), ty + th + gap),
                _ => (cross(align, tx, tw, w), ty - gap - h),
            };
            return Ok(Some((x, y)));
        }
        Err("place には right_of・left_of・below・above のどれかが要ります".into())
    }

    fn add(&mut self, op: &Value) -> R<()> {
        let kind = op["type"].as_str().unwrap_or("rectangle");
        let r = op["ref"].as_str().map(String::from);
        if let Some(r) = &r
            && self.refs.contains_key(r)
        {
            return Err(format!("ref {r} は前の操作で使っています"));
        }
        let text = op["text"].as_str().unwrap_or("");
        let fs = num(op, "font_size").unwrap_or(FONT);
        match kind {
            "arrow" | "line" => return self.add_arrow(op, kind, r),
            "frame" => return self.add_frame(op, r),
            "rectangle" | "ellipse" | "diamond" | "text" | "sticky" => {}
            other => {
                return Err(format!(
                    "知らない type です: {other}（rectangle・ellipse・diamond・text・sticky・frame・arrow・line）"
                ));
            }
        }
        let (tw, th) = measure_text(text, fs);
        let (dw, dh) = match kind {
            "text" => (tw, th),
            "sticky" => ((tw + 40.0).max(200.0), (th + 40.0).max(120.0)),
            _ => ((tw + 40.0).max(160.0), (th + 30.0).max(80.0)),
        };
        let w = num(op, "w").unwrap_or(dw);
        let h = num(op, "h").unwrap_or(dh);
        let (x, y) = match (num(op, "x"), num(op, "y")) {
            (Some(x), Some(y)) => (x, y),
            _ => match self.placed(&op["place"], w, h)? {
                Some(p) => p,
                None => self
                    .spot_in_frame(op, w, h)?
                    .unwrap_or_else(|| self.free_spot()),
            },
        };
        let t = if kind == "sticky" { "rectangle" } else { kind };
        let mut el = base(t, x, y, w, h, self.now);
        if kind == "text" {
            el = text_el(text, x, y, fs, None, "left", "top", self.now);
        }
        style(&mut el, op);
        if kind == "sticky" && op["fill"].is_null() {
            el["backgroundColor"] = json!(STICKY_COLOR);
            el["strokeColor"] = json!("#f08c00");
        }
        if let Some(fr) = op["inside"].as_str() {
            el["frameId"] = json!(self.resolve(fr)?);
        }
        let id = self.push(el, r);
        if kind != "text" && !text.is_empty() {
            self.set_label(&id, text, fs)?;
        }
        self.text_color(&id, op);
        Ok(())
    }

    /// `inside: フレーム` だけが付いているとき、フレームの中の空いた所（中身の下）。
    fn spot_in_frame(&self, op: &Value, _w: f64, _h: f64) -> R<Option<(f64, f64)>> {
        let Some(fr) = op["inside"].as_str() else {
            return Ok(None);
        };
        let fid = self.resolve(fr)?;
        let (fx, fy, _, _) = bbox(self.el(&fid));
        let bottom = self
            .scene
            .live()
            .filter(|e| e["frameId"] == fid.as_str())
            .map(|e| {
                let (_, y, _, h) = bbox(e);
                y + h
            })
            .fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))));
        Ok(Some((fx + GAP, bottom.map_or(fy + GAP, |b| b + GAP))))
    }

    fn add_frame(&mut self, op: &Value, r: Option<String>) -> R<()> {
        let contains: Vec<String> = op["contains"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .map(|n| self.resolve(n))
            .collect::<R<_>>()?;
        for c in &contains {
            self.check(c, None)?;
        }
        // 中身を囲む大きさ（x・y・w・h があればそちら）
        let fit = contains.iter().map(|c| bbox(self.el(c))).fold(
            None,
            |a: Option<(f64, f64, f64, f64)>, b| {
                Some(match a {
                    None => b,
                    Some(a) => union(a, b),
                })
            },
        );
        let (dx, dy, dw, dh) = match fit {
            Some((x, y, w, h)) => (x - GAP, y - GAP, w + 2.0 * GAP, h + 2.0 * GAP),
            None => {
                let (x, y) = self.free_spot();
                (x, y, 600.0, 400.0)
            }
        };
        let w = num(op, "w").unwrap_or(dw);
        let h = num(op, "h").unwrap_or(dh);
        let (x, y) = match (num(op, "x"), num(op, "y")) {
            (Some(x), Some(y)) => (x, y),
            _ => match self.placed(&op["place"], w, h)? {
                Some(p) => p,
                None => (dx, dy),
            },
        };
        let mut el = base("frame", x, y, w, h, self.now);
        el["name"] = json!(op["text"].as_str().or(op["name"].as_str()));
        el["roundness"] = Value::Null;
        style(&mut el, op);
        let fid = self.push(el, r);
        for c in contains {
            self.touch(&c);
            self.el_mut(&c)["frameId"] = json!(fid);
            if let Some(t) = self.bound_text_id(&c) {
                self.touch(&t);
                self.el_mut(&t)["frameId"] = json!(fid);
            }
        }
        Ok(())
    }

    fn add_arrow(&mut self, op: &Value, kind: &str, r: Option<String>) -> R<()> {
        let from = op["from"].as_str().map(|n| self.resolve(n)).transpose()?;
        let to = op["to"].as_str().map(|n| self.resolve(n)).transpose()?;
        let mut el = base(kind, 0.0, 0.0, 0.0, 0.0, self.now);
        el["roundness"] = json!({"type": 2});
        el["points"] = json!([[0, 0], [100, 0]]);
        el["lastCommittedPoint"] = Value::Null;
        el["startArrowhead"] = Value::Null;
        el["endArrowhead"] = if kind == "arrow" {
            json!("arrow")
        } else {
            Value::Null
        };
        el["startBinding"] = Value::Null;
        el["endBinding"] = Value::Null;
        el["elbowed"] = json!(false);
        style(&mut el, op);
        match (&from, &to) {
            (Some(a), Some(b)) => {
                if a == b {
                    return Err("from と to が同じ要素です".into());
                }
                el["startBinding"] = json!({"elementId": a, "focus": 0, "gap": 8});
                el["endBinding"] = json!({"elementId": b, "focus": 0, "gap": 8});
            }
            (None, None) => {
                let (x, y) = match (num(op, "x"), num(op, "y")) {
                    (Some(x), Some(y)) => (x, y),
                    _ => self.free_spot(),
                };
                let w = num(op, "w").unwrap_or(200.0);
                let h = num(op, "h").unwrap_or(0.0);
                el["x"] = json!(x);
                el["y"] = json!(y);
                el["points"] = json!([[0.0, 0.0], [w, h]]);
                el["width"] = json!(w.abs());
                el["height"] = json!(h.abs());
            }
            _ => return Err("矢印は from と to の両方か、どちらも無し（x・y・w・h）です".into()),
        }
        let id = self.push(el, r);
        for b in [from, to].into_iter().flatten() {
            self.touch(&b);
            add_bound(self.el_mut(&b), &id, "arrow");
        }
        self.reroute(&id);
        if let Some(text) = op["text"].as_str().filter(|t| !t.is_empty()) {
            let fs = num(op, "font_size").unwrap_or(16.0);
            self.set_label(&id, text, fs)?;
        }
        Ok(())
    }

    fn bound_text_id(&self, id: &str) -> Option<String> {
        self.scene
            .bound_text(self.el(id))
            .map(|t| s(t, "id").to_string())
    }

    /// 文字の色（op の text_color）。囲み・矢印なら中の文字に、文字の要素ならその文字に当てる。
    /// 線（color）・塗り（fill）とは連動させない。
    fn text_color(&mut self, id: &str, op: &Value) {
        let Some(c) = op["text_color"].as_str() else {
            return;
        };
        let target = if s(self.el(id), "type") == "text" {
            Some(id.to_string())
        } else {
            self.bound_text_id(id)
        };
        if let Some(tid) = target {
            self.touch(&tid);
            self.el_mut(&tid)["strokeColor"] = json!(c);
        }
    }

    /// 囲み・矢印に文字を入れる（あれば書き換える）。
    fn set_label(&mut self, id: &str, text: &str, fs: f64) -> R<()> {
        if let Some(t) = self.bound_text_id(id) {
            self.check(&t, None)?;
            self.touch(&t);
            let (w, h) = measure_text(text, f(self.el(&t), "fontSize").max(1.0));
            let el = self.el_mut(&t);
            el["text"] = json!(text);
            el["originalText"] = json!(text);
            el["width"] = json!(w);
            el["height"] = json!(h);
        } else {
            let frame = self.el(id)["frameId"].clone();
            let mut t = text_el(text, 0.0, 0.0, fs, Some(id), "center", "middle", self.now);
            t["frameId"] = frame;
            let tid = s(&t, "id").to_string();
            self.scene.elements_mut().push(t);
            self.changed.push(tid.clone());
            self.touch(id);
            add_bound(self.el_mut(id), &tid, "text");
        }
        self.center_label(id);
        Ok(())
    }

    /// 入れた文字を囲み（矢印なら中ほど）の真ん中に置く。
    fn center_label(&mut self, id: &str) {
        let Some(t) = self.bound_text_id(id) else {
            return;
        };
        let el = self.el(id);
        let (cx, cy) = if matches!(s(el, "type"), "arrow" | "line") {
            let pts = el["points"].as_array().cloned().unwrap_or_default();
            let mid = pts.get(pts.len() / 2).cloned().unwrap_or(json!([0, 0]));
            let first = pts.first().cloned().unwrap_or(json!([0, 0]));
            let last = pts.last().cloned().unwrap_or(json!([0, 0]));
            let (mx, my) = if pts.len() % 2 == 0 {
                (
                    (first[0].as_f64().unwrap_or(0.0) + last[0].as_f64().unwrap_or(0.0)) / 2.0,
                    (first[1].as_f64().unwrap_or(0.0) + last[1].as_f64().unwrap_or(0.0)) / 2.0,
                )
            } else {
                (
                    mid[0].as_f64().unwrap_or(0.0),
                    mid[1].as_f64().unwrap_or(0.0),
                )
            };
            (f(el, "x") + mx, f(el, "y") + my)
        } else {
            let (x, y, w, h) = bbox(el);
            (x + w / 2.0, y + h / 2.0)
        };
        let te = self.el_mut(&t);
        let (w, h) = (f(te, "width"), f(te, "height"));
        te["x"] = json!(cx - w / 2.0);
        te["y"] = json!(cy - h / 2.0);
    }

    fn update(&mut self, op: &Value) -> R<()> {
        let id = self.resolve(op["id"].as_str().ok_or("id が要ります")?)?;
        self.check(&id, op["version"].as_i64())?;
        self.touch(&id);
        let t = s(self.el(&id), "type").to_string();
        {
            let el = self.el_mut(&id);
            style(el, op);
            if let Some(w) = num(op, "w") {
                el["width"] = json!(w);
            }
            if let Some(h) = num(op, "h") {
                el["height"] = json!(h);
            }
            if let Some(l) = op.get("link") {
                el["link"] = l.clone();
            }
        }
        if let Some(text) = op["text"].as_str() {
            match t.as_str() {
                "text" => {
                    let fs = num(op, "font_size").unwrap_or(f(self.el(&id), "fontSize").max(1.0));
                    let (w, h) = measure_text(text, fs);
                    let el = self.el_mut(&id);
                    el["text"] = json!(text);
                    el["originalText"] = json!(text);
                    el["fontSize"] = json!(fs);
                    if el["containerId"].is_null() {
                        el["width"] = json!(w);
                        el["height"] = json!(h);
                    }
                }
                "frame" | "magicframe" => self.el_mut(&id)["name"] = json!(text),
                _ => {
                    let fs = num(op, "font_size").unwrap_or(FONT);
                    self.set_label(&id, text, fs)?;
                }
            }
        } else if let Some(fs) = num(op, "font_size") {
            let target = if t == "text" {
                Some(id.clone())
            } else {
                self.bound_text_id(&id)
            };
            if let Some(tid) = target {
                if tid != id {
                    self.touch(&tid);
                }
                let txt = s(self.el(&tid), "text").to_string();
                let (w, h) = measure_text(&txt, fs);
                let el = self.el_mut(&tid);
                el["fontSize"] = json!(fs);
                el["width"] = json!(w);
                el["height"] = json!(h);
            }
        }
        self.text_color(&id, op);
        self.center_label(&id);
        self.reroute_attached(&[id]);
        Ok(())
    }

    /// 動かす要素（入れた文字と、フレームなら中身も一緒に）。
    fn with_riders(&self, ids: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let add = |v: String, out: &mut Vec<String>| {
            if !out.contains(&v) {
                out.push(v)
            }
        };
        for id in ids {
            add(id.clone(), &mut out);
            if let Some(t) = self.bound_text_id(id) {
                add(t, &mut out);
            }
            if matches!(s(self.el(id), "type"), "frame" | "magicframe") {
                for e in self.scene.live().filter(|e| e["frameId"] == id.as_str()) {
                    add(s(e, "id").to_string(), &mut out);
                }
            }
        }
        out
    }

    fn shift(&mut self, ids: &[String], dx: f64, dy: f64) -> R<()> {
        let all = self.with_riders(ids);
        for id in &all {
            self.check(id, None)?;
        }
        for id in &all {
            self.touch(id);
            let el = self.el_mut(id);
            el["x"] = json!(f(el, "x") + dx);
            el["y"] = json!(f(el, "y") + dy);
        }
        self.reroute_attached(&all);
        Ok(())
    }

    fn mv(&mut self, op: &Value) -> R<()> {
        let ids: Vec<String> = ids_of(op)
            .iter()
            .map(|n| self.resolve(n))
            .collect::<R<_>>()?;
        if ids.is_empty() {
            return Err("id か ids が要ります".into());
        }
        if ids.len() == 1 {
            self.check(&ids[0], op["version"].as_i64())?;
        }
        let (bx, by, bw, bh) = self.union_of(&ids);
        let (dx, dy) = if let (Some(dx), Some(dy)) = (num(op, "dx"), num(op, "dy")) {
            (dx, dy)
        } else if let (Some(x), Some(y)) = (num(op, "x"), num(op, "y")) {
            (x - bx, y - by)
        } else if let Some((x, y)) = self.placed(&op["place"], bw, bh)? {
            (x - bx, y - by)
        } else {
            (num(op, "dx").unwrap_or(0.0), num(op, "dy").unwrap_or(0.0))
        };
        self.shift(&ids, dx, dy)
    }

    fn union_of(&self, ids: &[String]) -> (f64, f64, f64, f64) {
        ids.iter()
            .map(|id| bbox(self.el(id)))
            .reduce(union)
            .unwrap_or((0.0, 0.0, 0.0, 0.0))
    }

    fn delete(&mut self, op: &Value) -> R<()> {
        let ids: Vec<String> = ids_of(op)
            .iter()
            .map(|n| self.resolve(n))
            .collect::<R<_>>()?;
        if ids.is_empty() {
            return Err("id か ids が要ります".into());
        }
        if ids.len() == 1 {
            self.check(&ids[0], op["version"].as_i64())?;
        }
        let mut gone = Vec::new();
        for id in &ids {
            gone.push(id.clone());
            if let Some(t) = self.bound_text_id(id) {
                gone.push(t);
            }
        }
        for id in &gone {
            self.check(id, None)?;
        }
        let gone_set: HashSet<String> = gone.iter().cloned().collect();
        // つながっている相手から外す（矢印の端・囲みの boundElements・フレームの中身）
        let others: Vec<String> = self
            .scene
            .live()
            .map(|e| s(e, "id").to_string())
            .filter(|i| !gone_set.contains(i))
            .collect();
        for o in others {
            let e = self.el(&o).clone();
            let mut patch: Vec<(&str, Value)> = Vec::new();
            for k in ["startBinding", "endBinding"] {
                if e[k]["elementId"]
                    .as_str()
                    .is_some_and(|x| gone_set.contains(x))
                {
                    patch.push((k, Value::Null));
                }
            }
            if e["frameId"].as_str().is_some_and(|x| gone_set.contains(x)) {
                patch.push(("frameId", Value::Null));
            }
            if let Some(b) = e["boundElements"].as_array()
                && b.iter()
                    .any(|x| x["id"].as_str().is_some_and(|x| gone_set.contains(x)))
            {
                let kept: Vec<Value> = b
                    .iter()
                    .filter(|x| !x["id"].as_str().is_some_and(|x| gone_set.contains(x)))
                    .cloned()
                    .collect();
                patch.push(("boundElements", json!(kept)));
            }
            if !patch.is_empty() {
                if self.busy.contains(&o) {
                    return Err(format!(
                        "つながっている [{o}] を人間が文字を編集中・描いている途中なので消しません"
                    ));
                }
                self.touch(&o);
                let el = self.el_mut(&o);
                for (k, v) in patch {
                    el[k] = v;
                }
            }
        }
        for id in gone {
            self.touch(&id);
            self.el_mut(&id)["isDeleted"] = json!(true);
            self.deleted.push(id);
        }
        Ok(())
    }

    fn align(&mut self, op: &Value) -> R<()> {
        let ids: Vec<String> = ids_of(op)
            .iter()
            .map(|n| self.resolve(n))
            .collect::<R<_>>()?;
        if ids.len() < 2 {
            return Err("ids に 2 つ以上の要素が要ります".into());
        }
        let edge = op["edge"].as_str().unwrap_or("left");
        let (ux, uy, uw, uh) = self.union_of(&ids);
        for id in &ids {
            let (x, y, w, h) = bbox(self.el(id));
            let (dx, dy) = match edge {
                "left" => (ux - x, 0.0),
                "right" => (ux + uw - (x + w), 0.0),
                "center" => (ux + uw / 2.0 - (x + w / 2.0), 0.0),
                "top" => (0.0, uy - y),
                "bottom" => (0.0, uy + uh - (y + h)),
                "middle" => (0.0, uy + uh / 2.0 - (y + h / 2.0)),
                other => {
                    return Err(format!(
                        "edge は left・right・center・top・bottom・middle です（{other}）"
                    ));
                }
            };
            if dx != 0.0 || dy != 0.0 {
                self.shift(std::slice::from_ref(id), dx, dy)?;
            }
        }
        Ok(())
    }

    /// 並べる（row: 左から右へ・column: 上から下へ。書いた順に、同じ間隔で）。
    fn arrange(&mut self, op: &Value) -> R<()> {
        let ids: Vec<String> = ids_of(op)
            .iter()
            .map(|n| self.resolve(n))
            .collect::<R<_>>()?;
        if ids.is_empty() {
            return Err("ids が要ります".into());
        }
        let row = match op["direction"].as_str().unwrap_or("row") {
            "row" => true,
            "column" => false,
            other => return Err(format!("direction は row か column です（{other}）")),
        };
        let gap = num(op, "gap").unwrap_or(GAP);
        let (fx, fy, fw, fh) = bbox(self.el(&ids[0]));
        let (mut cx, mut cy) = match (num(op, "x"), num(op, "y")) {
            (Some(x), Some(y)) => (x, y),
            _ => match self.placed(&op["place"], fw, fh)? {
                Some(p) => p,
                None => (fx, fy),
            },
        };
        let mid = if row { cy + fh / 2.0 } else { cx + fw / 2.0 };
        for id in &ids {
            let (x, y, w, h) = bbox(self.el(id));
            let (tx, ty) = if row {
                (cx, mid - h / 2.0)
            } else {
                (mid - w / 2.0, cy)
            };
            self.shift(std::slice::from_ref(id), tx - x, ty - y)?;
            if row {
                cx += w + gap;
            } else {
                cy += h + gap;
            }
        }
        Ok(())
    }

    fn group(&mut self, op: &Value, on: bool) -> R<()> {
        let ids: Vec<String> = ids_of(op)
            .iter()
            .map(|n| self.resolve(n))
            .collect::<R<_>>()?;
        if on && ids.len() < 2 {
            return Err("ids に 2 つ以上の要素が要ります".into());
        }
        let all = self.with_riders(&ids);
        for id in &all {
            self.check(id, None)?;
        }
        let g = new_id();
        for id in &all {
            self.touch(id);
            let el = self.el_mut(id);
            let mut gs: Vec<Value> = el["groupIds"].as_array().cloned().unwrap_or_default();
            if on {
                gs.push(json!(g));
            } else {
                gs.pop();
            }
            el["groupIds"] = json!(gs);
        }
        Ok(())
    }

    /// 動いた要素につながる矢印を引き直す。
    fn reroute_attached(&mut self, moved: &[String]) {
        let arrows: Vec<String> = self
            .scene
            .live()
            .filter(|e| matches!(s(e, "type"), "arrow" | "line"))
            .filter(|e| {
                ["startBinding", "endBinding"].iter().any(|k| {
                    e[*k]["elementId"]
                        .as_str()
                        .is_some_and(|x| moved.iter().any(|m| m == x))
                })
            })
            .map(|e| s(e, "id").to_string())
            .collect();
        for a in arrows {
            if self.busy.contains(&a) {
                continue;
            }
            if !moved.contains(&a) {
                self.touch(&a);
            }
            self.reroute(&a);
            if let Some(t) = self.bound_text_id(&a) {
                if !moved.contains(&t) {
                    self.touch(&t);
                }
                self.center_label(&a);
            }
        }
    }

    /// 矢印を、つないだ 2 つの要素の中心を結ぶ線の、外枠の縁から縁へ引き直す（まっすぐ）。
    fn reroute(&mut self, id: &str) {
        let el = self.el(id).clone();
        let get = |k: &str| {
            el[k]["elementId"]
                .as_str()
                .and_then(|x| self.scene.get(x))
                .map(bbox)
        };
        let pts = el["points"].as_array().cloned().unwrap_or_default();
        let abs = |p: Option<&Value>| {
            p.map(|p| {
                (
                    f(&el, "x") + p[0].as_f64().unwrap_or(0.0),
                    f(&el, "y") + p[1].as_f64().unwrap_or(0.0),
                )
            })
        };
        let (Some(p0), Some(p1)) = (abs(pts.first()), abs(pts.last())) else {
            return;
        };
        let a = get("startBinding");
        let b = get("endBinding");
        if a.is_none() && b.is_none() {
            return;
        }
        let ca = a.map(center).unwrap_or(p0);
        let cb = b.map(center).unwrap_or(p1);
        let start = a.map(|r| edge_point(r, ca, cb, 8.0)).unwrap_or(p0);
        let end = b.map(|r| edge_point(r, cb, ca, 8.0)).unwrap_or(p1);
        let e = self.el_mut(id);
        e["x"] = json!(start.0);
        e["y"] = json!(start.1);
        e["points"] = json!([[0.0, 0.0], [end.0 - start.0, end.1 - start.1]]);
        e["width"] = json!((end.0 - start.0).abs());
        e["height"] = json!((end.1 - start.1).abs());
    }
}

fn cross(align: &str, t0: f64, tlen: f64, len: f64) -> f64 {
    match align {
        "start" => t0,
        "end" => t0 + tlen - len,
        _ => t0 + (tlen - len) / 2.0,
    }
}

fn union(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let x0 = a.0.min(b.0);
    let y0 = a.1.min(b.1);
    let x1 = (a.0 + a.2).max(b.0 + b.2);
    let y1 = (a.1 + a.3).max(b.1 + b.3);
    (x0, y0, x1 - x0, y1 - y0)
}

fn center(r: (f64, f64, f64, f64)) -> (f64, f64) {
    (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0)
}

/// 中心 `c` から `toward` へ向かう線が、外枠 `r` を出る所（`gap` だけ外へ）。
fn edge_point(r: (f64, f64, f64, f64), c: (f64, f64), toward: (f64, f64), gap: f64) -> (f64, f64) {
    let (dx, dy) = (toward.0 - c.0, toward.1 - c.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return c;
    }
    let hw = r.2 / 2.0 + gap;
    let hh = r.3 / 2.0 + gap;
    let tx = if dx.abs() > 1e-9 {
        hw / dx.abs()
    } else {
        f64::MAX
    };
    let ty = if dy.abs() > 1e-9 {
        hh / dy.abs()
    } else {
        f64::MAX
    };
    let t = tx.min(ty).min(1.0);
    (c.0 + dx * t, c.1 + dy * t)
}

fn add_bound(el: &mut Value, id: &str, kind: &str) {
    let mut b: Vec<Value> = el["boundElements"].as_array().cloned().unwrap_or_default();
    if !b.iter().any(|x| x["id"] == id) {
        b.push(json!({"id": id, "type": kind}));
    }
    el["boundElements"] = json!(b);
}

/// 色・線の形（op の color・fill・fill_style・stroke_width・stroke_style・opacity・roughness）。
fn style(el: &mut Value, op: &Value) {
    for (k, field) in [
        ("color", "strokeColor"),
        ("fill", "backgroundColor"),
        ("fill_style", "fillStyle"),
        ("stroke_style", "strokeStyle"),
    ] {
        if let Some(v) = op[k].as_str() {
            el[field] = json!(v);
        }
    }
    for (k, field) in [
        ("stroke_width", "strokeWidth"),
        ("opacity", "opacity"),
        ("roughness", "roughness"),
    ] {
        if let Some(v) = op[k].as_f64() {
            el[field] = json!(v);
        }
    }
}

/// 要素の共通の項目（Excalidraw 0.18 の形）。
fn base(t: &str, x: f64, y: f64, w: f64, h: f64, now: i64) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(new_id()));
    m.insert("type".into(), json!(t));
    m.insert("x".into(), json!(x));
    m.insert("y".into(), json!(y));
    m.insert("width".into(), json!(w));
    m.insert("height".into(), json!(h));
    m.insert("angle".into(), json!(0));
    m.insert("strokeColor".into(), json!("#1e1e1e"));
    m.insert("backgroundColor".into(), json!("transparent"));
    m.insert("fillStyle".into(), json!("solid"));
    m.insert("strokeWidth".into(), json!(2));
    m.insert("strokeStyle".into(), json!("solid"));
    m.insert("roughness".into(), json!(1));
    m.insert("opacity".into(), json!(100));
    m.insert("groupIds".into(), json!([]));
    m.insert("frameId".into(), Value::Null);
    m.insert("index".into(), Value::Null);
    m.insert(
        "roundness".into(),
        match t {
            "rectangle" => json!({"type": 3}),
            "diamond" => json!({"type": 2}),
            _ => Value::Null,
        },
    );
    m.insert("seed".into(), json!(random_i32()));
    m.insert("version".into(), json!(1));
    m.insert("versionNonce".into(), json!(random_i32()));
    m.insert("isDeleted".into(), json!(false));
    m.insert("boundElements".into(), json!([]));
    m.insert("updated".into(), json!(now));
    m.insert("link".into(), Value::Null);
    m.insert("locked".into(), json!(false));
    Value::Object(m)
}

#[allow(clippy::too_many_arguments)]
fn text_el(
    text: &str,
    x: f64,
    y: f64,
    fs: f64,
    container: Option<&str>,
    align: &str,
    valign: &str,
    now: i64,
) -> Value {
    let (w, h) = measure_text(text, fs);
    let mut el = base("text", x, y, w, h, now);
    el["text"] = json!(text);
    el["originalText"] = json!(text);
    el["fontSize"] = json!(fs);
    // 5 = Excalifont（Excalidraw 0.18 の既定の手書きの字体。日本語は Xiaolai で補う）
    el["fontFamily"] = json!(5);
    el["textAlign"] = json!(align);
    el["verticalAlign"] = json!(valign);
    el["containerId"] = json!(container);
    el["autoResize"] = json!(true);
    el["lineHeight"] = json!(1.25);
    el["boundElements"] = Value::Null;
    el
}
