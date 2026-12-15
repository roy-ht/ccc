//! ホワイトボードの道具の試験（読み・差分の適用・版の衝突・窓との受け渡し・書き出し）。

use super::ops::apply;
use super::read::{ReadOpts, instructions, summary};
use super::scene::{INSTRUCTION_COLOR, Scene, bbox, f, i, s};
use super::*;
use serde_json::json;
use std::collections::HashSet;

fn none() -> HashSet<String> {
    HashSet::new()
}

fn build(ops: Value) -> super::ops::Applied {
    apply(&Scene::empty(), ops.as_array().unwrap(), &none()).unwrap()
}

fn id_of(a: &super::ops::Applied, r: &str) -> String {
    a.created
        .iter()
        .find(|(x, _, _)| x.as_deref() == Some(r))
        .map(|(_, id, _)| id.clone())
        .unwrap()
}

#[test]
fn add_places_relative_and_binds_text_and_arrows() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "a", "text": "価格", "x": 0, "y": 0, "w": 160, "h": 80},
        {"op": "add", "type": "ellipse", "ref": "b", "text": "性能", "place": {"right_of": "a", "gap": 100}},
        {"op": "add", "type": "arrow", "from": "a", "to": "b", "text": "比べる"},
    ]));
    assert!(a.skipped.is_empty(), "{:?}", a.skipped);
    let (ia, ib) = (id_of(&a, "a"), id_of(&a, "b"));
    let sc = &a.scene;
    let eb = sc.get(&ib).unwrap();
    // 右に 100 空けて、縦の真ん中をそろえる
    assert_eq!(f(eb, "x"), 260.0);
    let (_, by, _, bh) = bbox(eb);
    assert_eq!(by + bh / 2.0, 40.0);
    // 囲みの中の文字
    assert_eq!(sc.text_of(sc.get(&ia).unwrap()), "価格");
    let t = sc.bound_text(sc.get(&ia).unwrap()).unwrap();
    assert_eq!(t["containerId"], ia.as_str());
    // 矢印は両端をつなぎ、両方の boundElements に入る
    let arrow = sc.live().find(|e| s(e, "type") == "arrow").unwrap();
    assert_eq!(arrow["startBinding"]["elementId"], ia.as_str());
    assert_eq!(arrow["endBinding"]["elementId"], ib.as_str());
    for id in [&ia, &ib] {
        let b = sc.get(id).unwrap()["boundElements"]
            .as_array()
            .unwrap()
            .clone();
        assert!(b.iter().any(|x| x["id"] == arrow["id"]));
    }
    // 矢印は a の右の縁から b の左の縁へ
    assert!(f(arrow, "x") >= 160.0 && f(arrow, "x") < 260.0);
    assert_eq!(sc.text_of(arrow), "比べる");
}

#[test]
fn summary_is_short_and_lists_instructions() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "t", "text": "価格の軸", "x": 0, "y": 0},
        {"op": "add", "type": "rectangle", "ref": "n", "text": "ここをもう少し派手に", "x": 100, "y": 40, "fill": INSTRUCTION_COLOR},
        {"op": "add", "type": "text", "ref": "x", "text": "4 象限", "x": 0, "y": 400},
        {"op": "add", "type": "frame", "text": "指示: 2 象限で書き直して", "contains": ["x"]},
    ]));
    let sc = &a.scene;
    let text = summary(sc, &ReadOpts::default(), None);
    // 生の JSON ではない
    assert!(!text.contains("versionNonce"), "{text}");
    assert!(text.contains("四角 v"), "{text}");
    assert!(text.contains("「価格の軸」"), "{text}");
    // 囲みの中の文字は別の行にしない
    let body = text.split("指示（").next().unwrap();
    assert_eq!(body.matches("価格の軸").count(), 1, "{text}");
    let ins = instructions(sc);
    assert_eq!(ins.len(), 2, "{ins:?}");
    let sticky = ins.iter().find(|n| n.kind == "付箋").unwrap();
    assert_eq!(sticky.text, "ここをもう少し派手に");
    assert_eq!(sticky.targets, vec![id_of(&a, "t")]);
    let frame = ins.iter().find(|n| n.kind == "フレーム").unwrap();
    assert_eq!(frame.text, "2 象限で書き直して");
    assert_eq!(frame.targets, vec![id_of(&a, "x")]);
    assert!(text.contains("指示（2 件）"), "{text}");
    let only = summary(
        sc,
        &ReadOpts {
            instructions_only: true,
            ..Default::default()
        },
        None,
    );
    assert!(
        !only.contains("「価格の軸」 塗り") && only.contains("【指示】"),
        "{only}"
    );
    // 窓が開いているとき: 人間が今選んでいる要素（消えた要素・選んだ囲みの中の文字は出さない）と、
    // 文字の編集中・描いている途中の要素（board_apply で触れない）を分けて出す
    let it = id_of(&a, "t");
    let label = s(sc.bound_text(sc.get(&it).unwrap()).unwrap(), "id").to_string();
    let ix = id_of(&a, "x");
    let busy: HashSet<String> = [ix.clone(), "gone".to_string()].into();
    let live = summary(
        sc,
        &ReadOpts {
            selected: vec![it.clone(), label, "gone".into()],
            ..Default::default()
        },
        Some(&busy),
    );
    assert!(
        live.contains(&format!("人間が今選んでいる要素: {it}\n")),
        "{live}"
    );
    assert!(
        live.contains(&format!(
            "描いている途中の要素（board_apply では触れない）: {ix}\n"
        )),
        "{live}"
    );
    assert!(!live.contains("gone"), "{live}");
    let free = summary(sc, &ReadOpts::default(), Some(&HashSet::new()));
    assert!(free.contains("人間が今選んでいる要素: なし"), "{free}");
    assert!(!free.contains("触れない"), "{free}");
}

#[test]
fn version_mismatch_and_busy_elements_are_skipped() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "a", "text": "A", "x": 0, "y": 0},
        {"op": "add", "type": "rectangle", "ref": "b", "text": "B", "x": 300, "y": 0},
    ]));
    let (ia, ib) = (id_of(&a, "a"), id_of(&a, "b"));
    let va = i(a.scene.get(&ia).unwrap(), "version");
    let busy: HashSet<String> = [ib.clone()].into();
    let r = apply(
        &a.scene,
        &[
            json!({"op": "update", "id": ia, "version": va + 5, "fill": "#ff0000"}),
            json!({"op": "update", "id": ia, "version": va, "fill": "#00ff00"}),
            json!({"op": "move", "id": ib, "dx": 10, "dy": 0}),
        ],
        &busy,
    )
    .unwrap();
    assert_eq!(r.skipped.len(), 2, "{:?}", r.skipped);
    assert!(r.skipped[0].contains("版"), "{:?}", r.skipped);
    assert!(r.skipped[1].contains("編集中"), "{:?}", r.skipped);
    let ea = r.scene.get(&ia).unwrap();
    assert_eq!(s(ea, "backgroundColor"), "#00ff00");
    assert_eq!(r.base.get(&ia), Some(&va));
    assert!(i(ea, "version") > va);
    assert_eq!(f(r.scene.get(&ib).unwrap(), "x"), 300.0);
}

#[test]
fn move_carries_label_and_reroutes_arrows_and_delete_unbinds() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "a", "text": "A", "x": 0, "y": 0, "w": 100, "h": 50},
        {"op": "add", "type": "rectangle", "ref": "b", "text": "B", "x": 300, "y": 0, "w": 100, "h": 50},
        {"op": "add", "type": "arrow", "ref": "ar", "from": "a", "to": "b"},
    ]));
    let (ia, ib, iar) = (id_of(&a, "a"), id_of(&a, "b"), id_of(&a, "ar"));
    let r = apply(
        &a.scene,
        &[json!({"op": "move", "id": ib, "place": {"below": ia, "gap": 100}})],
        &none(),
    )
    .unwrap();
    let eb = r.scene.get(&ib).unwrap();
    assert_eq!((f(eb, "x"), f(eb, "y")), (0.0, 150.0));
    let label = r.scene.bound_text(eb).unwrap();
    assert!(f(label, "y") > 150.0);
    // 矢印は下向きに引き直す
    let ar = r.scene.get(&iar).unwrap();
    assert!(ar["points"][1][1].as_f64().unwrap() > 0.0);
    assert!(r.upsert.iter().any(|e| e["id"] == iar.as_str()));
    // 消すと、矢印の端と相手の boundElements から外れる
    let d = apply(&r.scene, &[json!({"op": "delete", "id": ib})], &none()).unwrap();
    assert!(d.deleted.contains(&ib));
    assert!(d.scene.get(&ib).is_none());
    assert!(d.scene.get(&iar).unwrap()["endBinding"].is_null());
    // 消した要素はファイルに残す（isDeleted）
    assert!(d.scene.elements().iter().any(|e| e["id"] == ib.as_str()));
}

#[test]
fn arrange_and_align() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "a", "x": 0, "y": 0, "w": 100, "h": 100},
        {"op": "add", "type": "rectangle", "ref": "b", "x": 500, "y": 300, "w": 50, "h": 50},
        {"op": "add", "type": "rectangle", "ref": "c", "x": -200, "y": 80, "w": 80, "h": 40},
        {"op": "arrange", "ids": ["a", "b", "c"], "direction": "row", "gap": 20},
    ]));
    assert!(a.skipped.is_empty(), "{:?}", a.skipped);
    let x = |r: &str| f(a.scene.get(&id_of(&a, r)).unwrap(), "x");
    assert_eq!((x("a"), x("b"), x("c")), (0.0, 120.0, 190.0));
    let b = apply(
        &a.scene,
        &[json!({"op": "align", "ids": [id_of(&a, "a"), id_of(&a, "c")], "edge": "top"})],
        &none(),
    )
    .unwrap();
    assert_eq!(f(b.scene.get(&id_of(&a, "c")).unwrap(), "y"), 0.0);
}

#[test]
fn bad_ops_are_reported_without_partial_changes() {
    let a = build(json!([{"op": "add", "type": "rectangle", "ref": "a", "x": 0, "y": 0}]));
    let r = apply(
        &a.scene,
        &[
            json!({"op": "move", "ids": [id_of(&a, "a"), "nope"], "dx": 10, "dy": 0}),
            json!({"op": "fly"}),
        ],
        &none(),
    )
    .unwrap();
    assert_eq!(r.skipped.len(), 2);
    assert!(r.upsert.is_empty());
    assert_eq!(f(r.scene.get(&id_of(&a, "a")).unwrap(), "x"), 0.0);
}

#[test]
fn exports_svg_png_and_drawio() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "a", "text": "A & <B>", "x": 0, "y": 0},
        {"op": "add", "type": "diamond", "ref": "b", "text": "判断", "place": {"right_of": "a"}},
        {"op": "add", "type": "arrow", "from": "a", "to": "b"},
    ]));
    let svg = export::to_svg(&a.scene);
    assert!(
        svg.starts_with("<svg") && svg.contains("A &amp; &lt;B&gt;") && svg.contains("<polygon")
    );
    let png = export::svg_to_png(&svg, 1.0).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let d = export::to_drawio(&a.scene, "図");
    assert!(d.contains("rhombus") && d.contains("edge=\"1\"") && d.contains("source=\"x"));
}

#[test]
fn relative_paths_stay_inside_the_root() {
    let root = Path::new("/p/proj");
    assert_eq!(relative(root, "a/b.excalidraw").unwrap(), "a/b.excalidraw");
    assert_eq!(
        relative(root, "/p/proj/x.excalidraw").unwrap(),
        "x.excalidraw"
    );
    assert!(relative(root, "../x.excalidraw").is_err());
    assert!(relative(root, "/etc/x.excalidraw").is_err());
    assert!(relative(root, "/p/project2/x.excalidraw").is_err());
}

#[test]
fn base64_round_trip() {
    assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(base64_decode("AAEC").unwrap(), vec![0, 1, 2]);
    assert!(base64_decode("@@").is_err());
}

#[test]
fn live_spool_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.excalidraw");
    std::fs::write(&board, Scene::empty().to_text()).unwrap();
    let sp = live::Spool::new(tmp.path());
    assert!(sp.presence(&board).is_none());
    sp.announce(&board, &["e1".into()], &["t1".into()]).unwrap();
    let p = sp.presence(&board).unwrap();
    assert_eq!(p.selected, vec!["e1".to_string()]);
    assert_eq!(p.busy, vec!["t1".to_string()]);
    // 窓の役を別の thread で
    let b2 = board.clone();
    let dir = tmp.path().to_path_buf();
    let h = std::thread::spawn(move || {
        let sp = live::Spool::new(&dir);
        for _ in 0..100 {
            let reqs = sp.take_requests(&b2);
            if let Some(r) = reqs.first() {
                let id = r["id"].as_str().unwrap().to_string();
                sp.respond(&b2, &id, &json!({"ok": true, "text": r["kind"]}))
                    .unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let ans = sp
        .request(&board, json!({"kind": "apply"}), Duration::from_secs(5))
        .unwrap();
    h.join().unwrap();
    assert_eq!(ans["text"], "apply");
    sp.withdraw(&board);
    assert!(sp.presence(&board).is_none());
}

#[test]
fn tools_work_for_worker_and_main() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let board = Board::open_in_memory().unwrap();
    let p = board
        .create_project(&ccc2_board::NewProject {
            name: "web".into(),
            dir: dir.to_string_lossy().into(),
            ..Default::default()
        })
        .unwrap();
    let ep = board
        .create_epic(&ccc2_board::NewEpic {
            project_id: Some(p.id),
            cwd: dir.to_string_lossy().into(),
            ..ccc2_board::NewEpic::new("t", "g")
        })
        .unwrap()
        .id;
    let acc = tmp.path().join("acc");
    let worker = Role::Worker { epic_id: ep };
    let names: Vec<String> = list(&worker)
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["board_read", "board_apply", "board_export"]);
    let r = call(
        &board,
        &worker,
        Some(&acc),
        "board_apply",
        &json!({"path": "docs/idea.excalidraw", "ops": [{"op": "add", "type": "sticky", "text": "案 1"}]}),
    )
    .unwrap()
    .unwrap();
    assert!(r.contains("新しく作りました"), "{r}");
    assert!(dir.join("docs/idea.excalidraw").exists());
    let r = call(
        &board,
        &Role::Main,
        Some(&acc),
        "board_read",
        &json!({"project": "web", "path": "docs/idea.excalidraw"}),
    )
    .unwrap()
    .unwrap();
    assert!(r.contains("「案 1」"), "{r}");
    let r = call(
        &board,
        &worker,
        Some(&acc),
        "board_export",
        &json!({"path": "docs/idea.excalidraw", "format": "drawio"}),
    )
    .unwrap()
    .unwrap();
    assert!(dir.join("docs/idea.drawio").exists(), "{r}");
    // 外は断る
    let r = call(
        &board,
        &worker,
        Some(&acc),
        "board_read",
        &json!({"path": "../x.excalidraw"}),
    )
    .unwrap();
    assert!(r.is_err());
    assert!(call(&board, &worker, None, "my_epic", &json!({})).is_none());
}

#[test]
fn payload_changes_version_nonce_of_every_touched_element_so_undo_sees_it() {
    // Excalidraw の取り消しの履歴は versionNonce の違いで変化を見つける。足す・消すを含む 1 回の当てで、
    // 変えた要素・消した要素のどれも versionNonce が変わっていること（⌘Z 1 回で戻せる）
    let a = build(
        json!([{"op": "add", "type": "rectangle", "ref": "a", "text": "四角", "x": 0, "y": 0}]),
    );
    let ia = id_of(&a, "a");
    let before: std::collections::HashMap<String, Value> = a
        .scene
        .elements()
        .iter()
        .map(|e| (s(e, "id").to_string(), e.clone()))
        .collect();
    let r = apply(
        &a.scene,
        &[
            json!({"op": "add", "type": "ellipse", "text": "楕円", "x": 0, "y": 0}),
            json!({"op": "delete", "id": ia}),
        ],
        &none(),
    )
    .unwrap();
    let p = r.payload();
    let removed = p["removed"].as_array().unwrap();
    // 四角と、中の文字の 2 件
    assert_eq!(removed.len(), 2, "{p}");
    for e in removed {
        let old = &before[s(e, "id")];
        assert_eq!(e["isDeleted"], true);
        assert_ne!(e["versionNonce"], old["versionNonce"]);
        assert!(i(e, "version") > i(old, "version"));
    }
    assert_eq!(p["delete"].as_array().unwrap().len(), 2);
    for e in p["upsert"].as_array().unwrap() {
        if let Some(old) = before.get(s(e, "id")) {
            assert_ne!(e["versionNonce"], old["versionNonce"]);
        }
    }
}

#[test]
fn selected_elements_can_be_changed_only_editing_ones_are_protected() {
    // 窓は、人間が選んでいるだけの要素は busy に入れない（文字の編集中・描いている途中だけを入れる）。
    // ops は busy に無い要素なら、選んでいても当てる
    let a =
        build(json!([{"op": "add", "type": "rectangle", "ref": "a", "text": "A", "x": 0, "y": 0}]));
    let ia = id_of(&a, "a");
    let r = apply(
        &a.scene,
        &[json!({"op": "update", "id": ia, "text": "B"})],
        &none(),
    )
    .unwrap();
    assert!(r.skipped.is_empty());
    assert_eq!(r.scene.text_of(r.scene.get(&ia).unwrap()), "B");
    let label = s(a.scene.bound_text(a.scene.get(&ia).unwrap()).unwrap(), "id").to_string();
    // 中の文字を編集中なら、文字の変更は当てない
    let busy: HashSet<String> = [label].into();
    let r = apply(
        &a.scene,
        &[json!({"op": "update", "id": ia, "text": "C"})],
        &busy,
    )
    .unwrap();
    assert_eq!(r.skipped.len(), 1, "{:?}", r.skipped);
    assert!(r.skipped[0].contains("編集"), "{:?}", r.skipped);
}

#[test]
fn line_fill_and_text_colors_change_independently() {
    let a = build(json!([
        {"op": "add", "type": "rectangle", "ref": "a", "text": "価格", "x": 0, "y": 0},
        {"op": "add", "type": "text", "ref": "t", "text": "メモ", "x": 0, "y": 200},
    ]));
    let (ia, it) = (id_of(&a, "a"), id_of(&a, "t"));
    let label = |sc: &Scene| sc.bound_text(sc.get(&ia).unwrap()).unwrap().clone();
    let colors = |sc: &Scene| {
        let r = sc.get(&ia).unwrap();
        (
            s(r, "strokeColor").to_string(),
            s(r, "backgroundColor").to_string(),
            s(&label(sc), "strokeColor").to_string(),
        )
    };
    let step = |sc: &Scene, op: Value| apply(sc, &[op], &none()).unwrap().scene;
    let (line0, fill0, text0) = colors(&a.scene);

    // color だけ → 線だけ
    let sc = step(
        &a.scene,
        json!({"op": "update", "id": ia, "color": "#e03131"}),
    );
    assert_eq!(colors(&sc), ("#e03131".into(), fill0, text0.clone()));
    // fill だけ → 塗りだけ
    let sc = step(&sc, json!({"op": "update", "id": ia, "fill": "#a5d8ff"}));
    assert_eq!(colors(&sc), ("#e03131".into(), "#a5d8ff".into(), text0));
    // text_color だけ → 中の文字だけ
    let sc = step(
        &sc,
        json!({"op": "update", "id": ia, "text_color": "#1971c2"}),
    );
    assert_eq!(
        colors(&sc),
        ("#e03131".into(), "#a5d8ff".into(), "#1971c2".into())
    );
    assert_ne!(line0, "#e03131");
    // 文字の要素は color でその文字の色が変わる
    let sc = step(&sc, json!({"op": "update", "id": it, "color": "#2f9e44"}));
    assert_eq!(s(sc.get(&it).unwrap(), "strokeColor"), "#2f9e44");
    // add でも分けて指定できる
    let b = build(json!([
        {"op": "add", "type": "ellipse", "ref": "b", "text": "性能", "color": "#e03131", "fill": "#ffec99", "text_color": "#1971c2"},
    ]));
    let ib = id_of(&b, "b");
    let eb = b.scene.get(&ib).unwrap();
    assert_eq!(s(eb, "strokeColor"), "#e03131");
    assert_eq!(s(eb, "backgroundColor"), "#ffec99");
    assert_eq!(s(b.scene.bound_text(eb).unwrap(), "strokeColor"), "#1971c2");
}
