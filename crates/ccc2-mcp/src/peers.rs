//! アカウントをまたぐ連携の道具（Main session 用）。
//!
//! - レベルは ccc2 が起動時に固定した `levels.json` を読む（`config.json` は表示名だけに使う）
//! - 別のアカウントの Task Board は、読める相手（レベルが自分以下）だけを読み取り専用で開く
//! - 引き継ぎ・請け負いは `exchange.db` に記録し、相手の Task Board には書かない
//!   （相手への知らせと状態の反映は、それぞれのアカウントの ccc2 が行う）

use crate::tools::{arg_i64, arg_str, e, find_project, overview, resolve_cwd, task_detail, tool};
use ccc2_board::exchange::{can_read, can_write};
use ccc2_board::{Board, Exchange, Link, LinkOrigin, MessageKind, NewMessage, NewTask, Task};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 連携に使う情報の場所と、自分のアカウント。
pub struct Peers {
    pub me: String,
    pub root: PathBuf,
}

pub struct PeerAccount {
    pub id: String,
    pub name: String,
    pub level: String,
}

impl Peers {
    fn levels(&self) -> Result<BTreeMap<String, String>, String> {
        let p = self.root.join("levels.json");
        let s = std::fs::read_to_string(&p).map_err(|_| {
            "アカウントのレベルを読めません（ccc2 を起動し直してください）".to_string()
        })?;
        let v: Value = serde_json::from_str(&s).map_err(|err| err.to_string())?;
        Ok(v["accounts"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(k, l)| Some((k.clone(), l.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// 連携できるアカウント（レベルが固定されているもの）。
    pub fn accounts(&self) -> Result<Vec<PeerAccount>, String> {
        let levels = self.levels()?;
        let names: BTreeMap<String, String> =
            std::fs::read_to_string(self.root.join("config.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| {
                    v["accounts"].as_array().map(|a| {
                        a.iter()
                            .filter_map(|x| {
                                let id = x["id"].as_str()?.to_string();
                                let name = x["name"].as_str().unwrap_or("").to_string();
                                Some((id, name))
                            })
                            .collect()
                    })
                })
                .unwrap_or_default();
        Ok(levels
            .into_iter()
            .map(|(id, level)| PeerAccount {
                name: names
                    .get(&id)
                    .filter(|n| !n.is_empty())
                    .cloned()
                    .unwrap_or_else(|| id.clone()),
                id,
                level,
            })
            .collect())
    }

    fn account(&self, id: &str) -> Result<PeerAccount, String> {
        self.accounts()?
            .into_iter()
            .find(|a| a.id == id.trim())
            .ok_or_else(|| {
                format!("アカウント「{id}」はありません（accounts_list で一覧を見られます）")
            })
    }

    fn my_level(&self) -> Result<String, String> {
        Ok(self.account(&self.me)?.level)
    }

    fn exchange(&self) -> Result<Exchange, String> {
        Exchange::open(&self.root.join("exchange.db")).map_err(e)
    }

    /// 読める相手の Task Board を読み取り専用で開く。
    fn readable_board(&self, id: &str) -> Result<(PeerAccount, Board), String> {
        let other = self.account(id)?;
        if other.id == self.me {
            return Err("自分のアカウントは board_overview / task_get で読んでください".into());
        }
        let mine = self.my_level()?;
        if !can_read(&mine, &other.level) {
            return Err(format!(
                "レベル {mine} からレベル {} のアカウント「{}」の内容は読めません",
                other.level, other.name
            ));
        }
        let path = self.root.join("accounts").join(&other.id).join("board.db");
        if !path.exists() {
            return Err(format!(
                "アカウント「{}」の Task Board はまだありません",
                other.name
            ));
        }
        let b = Board::open_read_only(&path).map_err(e)?;
        Ok((other, b))
    }
}

fn label(a: &PeerAccount) -> String {
    format!("「{}」（{}・レベル {}）", a.name, a.id, a.level)
}

pub fn instructions() -> &'static str {
    "ほかのアカウント（Claude のアカウント設定）とも連携できます。レベルは低い順に B → A → S です。\
     自分以下のレベルのアカウントの Task Board は peer_overview / peer_task で読めます（書けません）。\
     自分以上のレベルのアカウントには link_handoff で仕事を引き継げます（上のレベルの成果の内容は見えず、状態だけが返ります）。\
     下か同じレベルのアカウントのタスクの一部を、link_take で自分の Task Board のタスクとして請け負えます。\
     引き継ぎの依頼が届いたら、内容を見て link_accept で受けるか link_decline で断ってください。\
     上のレベルで知った内容を、下のレベルのアカウントへ伝えようとしてはいけません。"
}

pub fn list() -> Vec<Value> {
    let int = |d: &str| json!({"type": "integer", "description": d});
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool(
            "accounts_list",
            "ほかのアカウントの一覧と、それぞれとの関係（読めるか・引き継げるか）を読む。",
            json!({}),
            &[],
        ),
        tool(
            "peer_overview",
            "自分以下のレベルのアカウントの Task Board の全体を読む（読むだけ）。",
            json!({"account": s("アカウントの ID")}),
            &["account"],
        ),
        tool(
            "peer_task",
            "自分以下のレベルのアカウントのタスクの詳細を読む（読むだけ）。",
            json!({"account": s("アカウントの ID"), "task_id": int("相手のタスク番号")}),
            &["account", "task_id"],
        ),
        tool(
            "link_handoff",
            "自分以上のレベルのアカウントに仕事を引き継ぐ。相手の Main session に依頼が届き、相手が自分の Project でタスクにする。返ってくるのは状態だけ。",
            json!({
                "account": s("引き継ぐ先のアカウントの ID"),
                "task_id": int("自分のタスクのうち、この依頼が関係するもの（任意）"),
                "title": s("依頼のタイトル"),
                "goal": s("依頼の内容（相手の Task Agent への指示の元になる）"),
            }),
            &["account", "title", "goal"],
        ),
        tool(
            "link_take",
            "自分以下のレベルのアカウントのタスクの一部を、自分の Project のタスクとして請け負う。相手には「請け負った」ことと状態だけが伝わる。",
            json!({
                "account": s("相手のアカウントの ID"),
                "task_id": int("相手のタスク番号"),
                "project": s("自分の Project の名前"),
                "title": s("自分のタスクのタイトル"),
                "goal": s("自分のタスクの目的"),
                "cwd": s("作業ディレクトリ（省略時は Project のディレクトリ）"),
            }),
            &["account", "task_id", "project", "title", "goal"],
        ),
        tool(
            "link_accept",
            "届いた引き継ぎの依頼を受け、自分の Project のタスクにする。",
            json!({
                "link_id": int("依頼の番号（link #）"),
                "project": s("自分の Project の名前"),
                "title": s("タイトル（省略時は依頼のタイトル）"),
                "goal": s("目的（省略時は依頼の内容）"),
                "cwd": s("作業ディレクトリ（省略時は Project のディレクトリ）"),
            }),
            &["link_id", "project"],
        ),
        tool(
            "link_decline",
            "届いた引き継ぎの依頼を断る（理由は相手に伝わらない）。",
            json!({"link_id": int("依頼の番号")}),
            &["link_id"],
        ),
        tool(
            "link_withdraw",
            "自分が出した引き継ぎの依頼を取り下げる（まだ受けられていないものだけ）。",
            json!({"link_id": int("依頼の番号")}),
            &["link_id"],
        ),
        tool(
            "link_list",
            "自分が関わる引き継ぎ・請け負いの一覧（見える範囲だけ）。",
            json!({}),
            &[],
        ),
    ]
}

fn opt_str<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
    args[k].as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// 自分の Project にタスクを作る。
fn create_local(
    board: &Board,
    project: &str,
    title: &str,
    goal: &str,
    cwd: Option<&str>,
) -> Result<Task, String> {
    let p = find_project(board, project)?;
    let cwd = resolve_cwd(&p, cwd.unwrap_or(""))?;
    let t = board
        .create_task(&NewTask {
            title: title.into(),
            goal: goal.into(),
            machine: p.host.clone(),
            cwd,
            worktree: false,
            base: None,
            depends_on: vec![],
            permission_mode: None,
            created_by: "main".into(),
            project_id: Some(p.id),
        })
        .map_err(e)?;
    let _ = board.set_main_focus(p.id);
    Ok(t)
}

/// 連携の 1 行（自分から見える範囲）。
fn describe(p: &Peers, l: &Link, names: &BTreeMap<String, String>) -> String {
    let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_string());
    if l.worker_account == p.me {
        let src = l
            .source_task_id
            .map(|t| format!(" の #{t}"))
            .unwrap_or_default();
        let mine = l
            .worker_task_id
            .map(|t| format!(" → 自分の #{t}"))
            .unwrap_or_default();
        let content = if l.origin == LinkOrigin::Handoff {
            format!("「{}」: {}", l.title, one_line(&l.body))
        } else {
            String::new()
        };
        format!(
            "- link #{} [{}] {}から{}{src}{mine} {content}",
            l.id,
            l.state_label(),
            name(&l.source_account),
            l.origin.label(),
        )
    } else {
        let mine = l
            .source_task_id
            .map(|t| format!("自分の #{t} について、"))
            .unwrap_or_default();
        match l.origin {
            LinkOrigin::Handoff => format!(
                "- link #{} [{}] {mine}{} へ引き継ぎ「{}」（相手の作業の内容は見えません）",
                l.id,
                l.state_label(),
                name(&l.worker_account),
                l.title
            ),
            LinkOrigin::Take => format!(
                "- link #{} [{}] {mine}{} が一部を請け負い（相手の作業の内容は見えません）",
                l.id,
                l.state_label(),
                name(&l.worker_account)
            ),
        }
    }
}

fn one_line(s: &str) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() > 200 {
        format!("{}…", s.chars().take(200).collect::<String>())
    } else {
        s
    }
}

/// 連携の道具を処理する。連携の道具でなければ None。
pub fn call(board: &Board, p: &Peers, name: &str, args: &Value) -> Option<Result<String, String>> {
    let r = match name {
        "accounts_list" => (|| {
            let mine = p.my_level()?;
            let mut out = format!("自分: {}（レベル {mine}）\n", p.me);
            for a in p.accounts()? {
                if a.id == p.me {
                    continue;
                }
                let read = can_read(&mine, &a.level);
                let write = can_write(&mine, &a.level);
                let rel = match (read, write) {
                    (true, true) => "同じレベル: 読める・引き継げる・請け負える",
                    (true, false) => "下のレベル: 読める・請け負える（引き継げない）",
                    (false, true) => "上のレベル: 引き継げる（読めない）",
                    (false, false) => "連携できない",
                };
                out.push_str(&format!("- {} — {rel}\n", label(&a)));
            }
            Ok(out)
        })(),
        "peer_overview" => (|| {
            let (a, b) = p.readable_board(arg_str(args, "account")?)?;
            Ok(format!(
                "# アカウント {} の Task Board（読むだけ）\n{}",
                label(&a),
                overview(&b)?
            ))
        })(),
        "peer_task" => (|| {
            let (a, b) = p.readable_board(arg_str(args, "account")?)?;
            Ok(format!(
                "（アカウント {} のタスク。読むだけ）\n{}",
                label(&a),
                task_detail(&b, arg_i64(args, "task_id")?)?
            ))
        })(),
        "link_handoff" => (|| {
            let other = p.account(arg_str(args, "account")?)?;
            let mine = p.my_level()?;
            let task = args["task_id"].as_i64();
            if let Some(t) = task {
                board.get_task(t).map_err(e)?;
            }
            let l = p
                .exchange()?
                .request_handoff(
                    &p.me,
                    &mine,
                    task,
                    &other.id,
                    &other.level,
                    arg_str(args, "title")?,
                    arg_str(args, "goal")?,
                )
                .map_err(e)?;
            let _ = board.add_message(&NewMessage {
                task_id: task,
                kind: MessageKind::System,
                author: "main".into(),
                body: format!(
                    "アカウント {} へ引き継ぎを頼みました（link #{}「{}」）",
                    label(&other),
                    l.id,
                    l.title
                ),
                reference: None,
                notify_main: false,
            });
            Ok(format!(
                "link #{} として {} に引き継ぎを頼みました。相手の ccc2 が開いていれば、相手の Main session に届きます。以後は状態だけが知らされます。",
                l.id,
                label(&other)
            ))
        })(),
        "link_take" => (|| {
            let (other, b) = p.readable_board(arg_str(args, "account")?)?;
            let src_task = b.get_task(arg_i64(args, "task_id")?).map_err(e)?;
            let mine = p.my_level()?;
            let goal = format!(
                "{}\n\n（アカウント {} の #{}「{}」の一部を請け負ったもの）",
                arg_str(args, "goal")?,
                label(&other),
                src_task.id,
                src_task.title
            );
            let t = create_local(
                board,
                arg_str(args, "project")?,
                arg_str(args, "title")?,
                &goal,
                opt_str(args, "cwd"),
            )?;
            let l = p
                .exchange()?
                .record_take(
                    &other.id,
                    &other.level,
                    src_task.id,
                    &p.me,
                    &mine,
                    t.id,
                    t.state.as_str(),
                )
                .map_err(e)?;
            Ok(format!(
                "{} の #{} の一部を、自分のタスク #{} として請け負いました（link #{}）。相手には状態だけが伝わります。",
                label(&other),
                src_task.id,
                t.id,
                l.id
            ))
        })(),
        "link_accept" => (|| {
            let x = p.exchange()?;
            let l = x.get(arg_i64(args, "link_id")?).map_err(e)?;
            if l.worker_account != p.me {
                return Err(format!("link #{} は自分あての依頼ではありません", l.id));
            }
            if l.state != "requested" {
                return Err(format!("link #{} は{}です", l.id, l.state_label()));
            }
            let src = p.account(&l.source_account)?;
            let title = opt_str(args, "title").unwrap_or(&l.title).to_string();
            let goal = format!(
                "{}\n\n（アカウント {}{} からの引き継ぎ・link #{}）",
                opt_str(args, "goal").unwrap_or(&l.body),
                label(&src),
                l.source_task_id
                    .map(|t| format!(" の #{t}"))
                    .unwrap_or_default(),
                l.id
            );
            let t = create_local(
                board,
                arg_str(args, "project")?,
                &title,
                &goal,
                opt_str(args, "cwd"),
            )?;
            x.accept(l.id, &p.me, t.id, t.state.as_str()).map_err(e)?;
            Ok(format!(
                "link #{} を受け、タスク #{} にしました。相手には状態だけが伝わります。",
                l.id, t.id
            ))
        })(),
        "link_decline" => (|| {
            let l = p
                .exchange()?
                .decline(arg_i64(args, "link_id")?, &p.me)
                .map_err(e)?;
            Ok(format!("link #{} を断りました。", l.id))
        })(),
        "link_withdraw" => (|| {
            let l = p
                .exchange()?
                .withdraw(arg_i64(args, "link_id")?, &p.me)
                .map_err(e)?;
            Ok(format!("link #{} を取り下げました。", l.id))
        })(),
        "link_list" => (|| {
            let links = p.exchange()?.for_account(&p.me).map_err(e)?;
            if links.is_empty() {
                return Ok("引き継ぎ・請け負いはまだありません。".into());
            }
            let names: BTreeMap<String, String> = p
                .accounts()?
                .iter()
                .map(|a| (a.id.clone(), label(a)))
                .collect();
            Ok(links
                .iter()
                .map(|l| describe(p, l, &names))
                .collect::<Vec<_>>()
                .join("\n"))
        })(),
        _ => return None,
    };
    Some(r)
}
