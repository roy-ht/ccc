//! トークンの取り方（`config.json` の `accounts[].github.token_sources`）を設定の画面から書き換える。
//!
//! - 書くのは人間の画面（ui/token_sources_editor.rs）だけ。取り方は ccc2 が実行するコマンドを含むので、
//!   エージェントの道具（ccc2-mcp）には書く口を作らない（ccc2-mcp はこの crate に依らないので呼べない）
//! - 設定ファイルは JSON のまま読み書きし、ccc2 が知らない項目（新しい版の項目・手で書いた項目）も保つ。
//!   書き換えた結果が設定として読めることを確かめてから、丸ごと置き換える（途中で失敗しても元のまま）
//! - トークンの値はここに来ない（取り方の定義だけ）

use crate::config::{Config, GithubAccount};
use ccc2_github::SourceDef;
use serde_json::{Map, Value};
use std::path::Path;

/// 取り方への操作。名前で指す（画面を開いた後にほかで書き換えられても、違う項目を触らない）。
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Add(String, SourceDef),
    /// `name` を `new_name`（同じでよい）の `def` に直す。並びの位置は変えない
    Edit {
        name: String,
        new_name: String,
        def: SourceDef,
    },
    Remove(String),
    /// 上（-1）・下（+1）へ動かす
    Move(String, isize),
}

impl Op {
    pub fn done_label(&self) -> &'static str {
        match self {
            Op::Add(..) => "足しました",
            Op::Edit { .. } => "直しました",
            Op::Remove(_) => "消しました",
            Op::Move(..) => "並べ替えました",
        }
    }
}

/// 取り方の名前に使える形か（英数字・`_`・`-`・`.` で 40 文字まで）。
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 40
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// 取り方の一覧（JSON の object。書いた順）に操作を当てる。
pub fn apply(list: &Map<String, Value>, op: &Op) -> Result<Map<String, Value>, String> {
    let to_value = |d: &SourceDef| serde_json::to_value(d).map_err(|e| e.to_string());
    let check_new = |n: &str, skip: Option<&str>| -> Result<(), String> {
        if !valid_name(n) {
            return Err(format!(
                "名前「{n}」は使えません（英数字・_・-・. で 40 文字まで）"
            ));
        }
        if Some(n) != skip && list.contains_key(n) {
            return Err(format!("名前「{n}」はもうあります"));
        }
        Ok(())
    };
    let gone = |n: &str| format!("取り方「{n}」はもうありません（ほかで書き換えられました）");
    let mut out = Map::new();
    match op {
        Op::Add(n, d) => {
            check_new(n, None)?;
            out = list.clone();
            out.insert(n.clone(), to_value(d)?);
        }
        Op::Edit {
            name,
            new_name,
            def,
        } => {
            if !list.contains_key(name) {
                return Err(gone(name));
            }
            check_new(new_name, Some(name))?;
            let v = to_value(def)?;
            for (k, old) in list {
                if k == name {
                    out.insert(new_name.clone(), v.clone());
                } else {
                    out.insert(k.clone(), old.clone());
                }
            }
        }
        Op::Remove(n) => {
            if !list.contains_key(n) {
                return Err(gone(n));
            }
            out = list.clone();
            out.shift_remove(n);
        }
        Op::Move(n, by) => {
            let mut v: Vec<(String, Value)> =
                list.iter().map(|(k, x)| (k.clone(), x.clone())).collect();
            let i = v.iter().position(|(k, _)| k == n).ok_or_else(|| gone(n))?;
            if let Some(j) = i.checked_add_signed(*by).filter(|j| *j < v.len()) {
                v.swap(i, j);
            }
            out = v.into_iter().collect();
        }
    }
    Ok(out)
}

/// 設定ファイル `path` のアカウント `account` の取り方に操作を当てて保存する。保存した後の取り方を返す。
pub fn update_at(path: &Path, account: &str, op: &Op) -> Result<GithubAccount, String> {
    update_with(path, account, op, crate::config::write_atomic)
}

/// `update_at` の中身（書き方を差し替えてテストする）。
fn update_with(
    path: &Path,
    account: &str,
    op: &Op,
    write: impl FnOnce(&Path, &str) -> std::io::Result<()>,
) -> Result<GithubAccount, String> {
    // 設定として読めることを先に確かめる（壊れた設定には書かない）
    Config::load_from(path)?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("設定 {} を読めません（{e}）", path.display()))?;
    let mut root: Value = serde_json::from_str(&text)
        .map_err(|e| format!("設定 {} を読めません: {e}", path.display()))?;
    let acct = root
        .get_mut("accounts")
        .and_then(Value::as_array_mut)
        .and_then(|a| {
            a.iter_mut()
                .find(|x| x.get("id").and_then(Value::as_str) == Some(account))
        })
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("アカウント {account} がありません"))?;
    let empty = Map::new();
    let list = acct
        .get("github")
        .and_then(|g| g.get("token_sources"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let next = apply(list, op)?;
    let github = acct
        .entry("github")
        .or_insert_with(|| Value::Object(Map::new()));
    if !github.is_object() {
        *github = Value::Object(Map::new());
    }
    let g = github.as_object_mut().unwrap();
    if next.is_empty() {
        g.shift_remove("token_sources");
    } else {
        g.insert("token_sources".into(), Value::Object(next));
    }
    // 中身が無くなった github は書かない（読み込み・書き出しの形に合わせる）
    if g.is_empty() {
        acct.shift_remove("github");
    }
    let body = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    // 書く前に、設定として読めること（取り方の定義の形も）を確かめる
    let c: Config = serde_json::from_str(&body)
        .map_err(|e| format!("書き換えた設定を読めません（書いていません）: {e}"))?;
    let saved = c
        .accounts
        .into_iter()
        .find(|a| a.id == account)
        .map(|a| a.github)
        .unwrap_or_default();
    write(path, &body).map_err(|e| format!("設定を保存できません（元のまま）: {e}"))?;
    Ok(saved)
}

/// 既定の設定ファイルで `update_at` をする。
pub fn update(account: &str, op: &Op) -> Result<GithubAccount, String> {
    update_at(&Config::path(), account, op)
}

/// 画面の入力欄の中身（文字のまま）。取り方の定義との行き来をここでする（描画から切り離してテストする）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub kind: &'static str,
    pub host: String,
    /// ghtkn の app（空なら ghtkn の既定）
    pub app: String,
    pub manage_agent: bool,
    pub min_expiration: String,
    pub stop_on_exit: bool,
    /// command の引数（1 行に 1 つ）
    pub argv: String,
    /// command の覚えておく秒数（空なら既定）
    pub cache_secs: String,
    /// keychain の secret の名前
    pub secret: String,
    /// env の環境変数の名前（空なら GH_TOKEN → GITHUB_TOKEN）
    pub var: String,
    pub app_id: String,
    pub installation_id: String,
    pub key_secret: String,
}

/// 画面で選べる種類（並べる順）。
pub const KINDS: [&str; 7] = [
    "gh",
    "ghtkn",
    "command",
    "git_credential",
    "keychain",
    "env",
    "app_installation",
];

/// 種類の短い説明。
pub fn kind_hint(kind: &str) -> &'static str {
    match kind {
        "gh" => "`gh auth token --hostname <host>` の答え",
        "ghtkn" => "ghtkn（GitHub App のユーザーのトークン）。agent の管理もできる",
        "command" => "指定したコマンドの標準出力の 1 行目（1Password の op read など）",
        "git_credential" => "`git credential fill` の password",
        "keychain" => "ccc2 の秘密の保管庫（設定の secret）にある PAT",
        "env" => "ccc2 の起動のときの環境変数（既定 GH_TOKEN、次に GITHUB_TOKEN）",
        "app_installation" => "GitHub App の秘密鍵でインストールのトークンを作る（勧めない）",
        _ => "",
    }
}

impl Default for Draft {
    fn default() -> Self {
        Draft::from_def(&SourceDef::Gh {
            host: "github.com".into(),
        })
    }
}

impl Draft {
    pub fn from_def(d: &SourceDef) -> Draft {
        let mut x = Draft {
            kind: d.type_name(),
            host: d.host().to_string(),
            app: String::new(),
            manage_agent: false,
            min_expiration: "30m".into(),
            stop_on_exit: false,
            argv: String::new(),
            cache_secs: String::new(),
            secret: String::new(),
            var: String::new(),
            app_id: String::new(),
            installation_id: String::new(),
            key_secret: String::new(),
        };
        match d {
            SourceDef::Gh { .. } | SourceDef::GitCredential { .. } => {}
            SourceDef::Ghtkn {
                app,
                manage_agent,
                min_expiration,
                stop_on_exit,
                ..
            } => {
                x.app = app.clone().unwrap_or_default();
                x.manage_agent = *manage_agent;
                x.min_expiration = min_expiration.clone();
                x.stop_on_exit = *stop_on_exit;
            }
            SourceDef::Command {
                argv, cache_secs, ..
            } => {
                x.argv = argv.join("\n");
                x.cache_secs = cache_secs.map(|s| s.to_string()).unwrap_or_default();
            }
            SourceDef::Keychain { secret, .. } => x.secret = secret.clone(),
            SourceDef::Env { var, .. } => x.var = var.clone().unwrap_or_default(),
            SourceDef::AppInstallation {
                app_id,
                installation_id,
                key_secret,
                ..
            } => {
                x.app_id = app_id.clone();
                x.installation_id = installation_id.to_string();
                x.key_secret = key_secret.clone();
            }
        }
        x
    }

    /// 入力を確かめて定義にする。足りない・おかしいときは理由。
    pub fn to_def(&self) -> Result<SourceDef, String> {
        let host = self.host.trim();
        if host.is_empty() || host.contains(['/', ' ', ':']) {
            return Err(
                "host を入れてください（例: github.com。https:// やパスは付けない）".into(),
            );
        }
        let host = host.to_string();
        let need = |v: &str, what: &str| -> Result<String, String> {
            let v = v.trim();
            if v.is_empty() {
                Err(format!("{what}を入れてください"))
            } else {
                Ok(v.to_string())
            }
        };
        let opt = |v: &str| Some(v.trim().to_string()).filter(|v| !v.is_empty());
        Ok(match self.kind {
            "gh" => SourceDef::Gh { host },
            "git_credential" => SourceDef::GitCredential { host },
            "ghtkn" => {
                let m = need(&self.min_expiration, "残りの期限の下限（例: 30m）")?;
                if !valid_duration(&m) {
                    return Err(format!(
                        "残りの期限の下限「{m}」を読めません（例: 30m・1h・90s）"
                    ));
                }
                SourceDef::Ghtkn {
                    app: opt(&self.app),
                    manage_agent: self.manage_agent,
                    min_expiration: m,
                    stop_on_exit: self.stop_on_exit,
                    host,
                }
            }
            "command" => {
                let argv: Vec<String> = self
                    .argv
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect();
                if argv.is_empty() {
                    return Err("コマンドを入れてください（1 行に引数 1 つ）".into());
                }
                let cache_secs = match opt(&self.cache_secs) {
                    None => None,
                    Some(s) => Some(
                        s.parse::<u64>()
                            .map_err(|_| format!("覚えておく秒数「{s}」は数で入れてください"))?,
                    ),
                };
                SourceDef::Command {
                    argv,
                    cache_secs,
                    host,
                }
            }
            "keychain" => {
                let secret = need(&self.secret, "secret の名前")?;
                if !ccc2_secrets::valid_name(&secret) {
                    return Err(format!("secret の名前「{secret}」は使えません"));
                }
                SourceDef::Keychain { secret, host }
            }
            "env" => {
                let var = opt(&self.var);
                if let Some(v) = &var
                    && !ccc2_secrets::valid_env_name(v)
                {
                    return Err(format!("環境変数の名前「{v}」は使えません"));
                }
                SourceDef::Env { var, host }
            }
            "app_installation" => {
                let app_id = need(&self.app_id, "App の ID")?;
                let iid = need(&self.installation_id, "インストールの ID")?;
                let installation_id = iid
                    .parse::<i64>()
                    .map_err(|_| format!("インストールの ID「{iid}」は数で入れてください"))?;
                let key_secret = need(&self.key_secret, "秘密鍵の secret の名前")?;
                SourceDef::AppInstallation {
                    app_id,
                    installation_id,
                    key_secret,
                    host,
                }
            }
            k => return Err(format!("種類「{k}」は知りません")),
        })
    }
}

/// `30m` のような長さ（数と単位 s・m・h の並び）か。
fn valid_duration(s: &str) -> bool {
    let mut digits = false;
    let mut any = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits = true;
        } else if matches!(c, 's' | 'm' | 'h') && digits {
            digits = false;
            any = true;
        } else {
            return false;
        }
    }
    any && !digits
}

/// 取り方の定義を 1 行で（画面の一覧用。値は持たないので出してよい）。
pub fn summary(d: &SourceDef) -> String {
    let host = |h: &str| {
        if h == "github.com" {
            String::new()
        } else {
            format!("・{h}")
        }
    };
    match d {
        SourceDef::Gh { host: h } => format!("gh{}", host(h)),
        SourceDef::GitCredential { host: h } => format!("git credential{}", host(h)),
        SourceDef::Ghtkn {
            app,
            manage_agent,
            min_expiration,
            host: h,
            ..
        } => format!(
            "ghtkn・app {}・期限 {min_expiration} 以上{}{}",
            app.as_deref().unwrap_or("（ghtkn の既定）"),
            if *manage_agent {
                "・agent を ccc2 が起動"
            } else {
                ""
            },
            host(h)
        ),
        SourceDef::Command {
            argv,
            cache_secs,
            host: h,
        } => format!(
            "command・{}（{} 秒覚える）{}",
            argv.first().map(String::as_str).unwrap_or(""),
            cache_secs.unwrap_or(300),
            host(h)
        ),
        SourceDef::Keychain { secret, host: h } => format!("keychain・secret {secret}{}", host(h)),
        SourceDef::Env { var, host: h } => format!(
            "env・{}{}",
            var.as_deref().unwrap_or("GH_TOKEN / GITHUB_TOKEN"),
            host(h)
        ),
        SourceDef::AppInstallation {
            app_id,
            installation_id,
            host: h,
            ..
        } => format!(
            "app_installation・App {app_id}・インストール {installation_id}{}",
            host(h)
        ),
    }
}

/// ghtkn の設定から選べる app の名前。読めないときは理由（画面では手で入れてもらう）。
pub fn ghtkn_apps() -> Result<Vec<String>, String> {
    let env = |k: &str| std::env::var(k).ok();
    let path = ccc2_github::ghtkn::config_path(&env, &crate::config::home());
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("{} を読めません（{e}）", path.display()))?;
    let apps = ccc2_github::ghtkn::config_apps(&text);
    if apps.is_empty() {
        return Err(format!("{} に app がありません", path.display()));
    }
    Ok(apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gh(h: &str) -> SourceDef {
        SourceDef::Gh { host: h.into() }
    }

    /// 架空のアカウントと、ccc2 が知らない項目を含む設定。
    fn sample() -> String {
        serde_json::json!({
            "accounts": [
                {"id": "work", "name": "仕事（架空）", "future_field": {"x": 1},
                 "github": {"token_sources": {
                     "default": {"type": "gh", "host": "github.com", "note": "手で書いた"},
                     "ent": {"type": "keychain", "secret": "ent-pat", "host": "ghe.example.com"}
                 }, "unknown_github": true}},
                {"id": "home"}
            ],
            "default_account": "work",
            "top_unknown": [1, 2, 3]
        })
        .to_string()
    }

    fn dir() -> tempfile::TempDir {
        // TMPDIR を worktree の tmp/ に向けて走らせる（/tmp は使わない）
        tempfile::tempdir().unwrap()
    }

    fn read(p: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn add_edit_remove_move_keep_unknown_fields() {
        let t = dir();
        let p = t.path().join("config.json");
        std::fs::write(&p, sample()).unwrap();

        // 足す（ほかのアカウントにも）
        let g = update_at(&p, "home", &Op::Add("default".into(), gh("github.com"))).unwrap();
        assert_eq!(g.names(), vec!["default"]);
        let g = update_at(
            &p,
            "work",
            &Op::Add(
                "bot".into(),
                SourceDef::Ghtkn {
                    app: Some("example-org/write".into()),
                    manage_agent: true,
                    min_expiration: "30m".into(),
                    stop_on_exit: false,
                    host: "github.com".into(),
                },
            ),
        )
        .unwrap();
        assert_eq!(g.names(), vec!["default", "ent", "bot"]);

        // 並べ替え（書いた順が保たれる）
        let g = update_at(&p, "work", &Op::Move("bot".into(), -1)).unwrap();
        assert_eq!(g.names(), vec!["default", "bot", "ent"]);
        // 端から外へは動かさない
        let g = update_at(&p, "work", &Op::Move("default".into(), -1)).unwrap();
        assert_eq!(g.names(), vec!["default", "bot", "ent"]);

        // 直す（名前も変える。位置は同じ）
        let g = update_at(
            &p,
            "work",
            &Op::Edit {
                name: "ent".into(),
                new_name: "enterprise".into(),
                def: SourceDef::Env {
                    var: Some("EXAMPLE_TOKEN".into()),
                    host: "ghe.example.com".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(g.names(), vec!["default", "bot", "enterprise"]);
        assert_eq!(
            g.source("enterprise"),
            Some(SourceDef::Env {
                var: Some("EXAMPLE_TOKEN".into()),
                host: "ghe.example.com".into()
            })
        );

        // 消す
        let g = update_at(&p, "work", &Op::Remove("bot".into())).unwrap();
        assert_eq!(g.names(), vec!["default", "enterprise"]);

        let v = read(&p);
        // 知らない項目が残る（最上位・アカウント・github・触っていない取り方の中）
        assert_eq!(v["top_unknown"], serde_json::json!([1, 2, 3]));
        assert_eq!(v["default_account"], "work");
        assert_eq!(v["accounts"][0]["future_field"]["x"], 1);
        assert_eq!(v["accounts"][0]["name"], "仕事（架空）");
        assert_eq!(v["accounts"][0]["github"]["unknown_github"], true);
        assert_eq!(
            v["accounts"][0]["github"]["token_sources"]["default"]["note"],
            "手で書いた"
        );
        assert_eq!(
            v["accounts"][1]["github"]["token_sources"]["default"]["type"],
            "gh"
        );
        // ccc2 が読める
        let c = Config::load_from(&p).unwrap();
        assert_eq!(c.accounts[0].github.names(), vec!["default", "enterprise"]);

        // 全部消すと github も書かない（ほかの項目が無いとき）
        update_at(&p, "home", &Op::Remove("default".into())).unwrap();
        let v = read(&p);
        assert!(v["accounts"][1].get("github").is_none());
    }

    #[test]
    fn refuses_bad_ops_and_keeps_the_file() {
        let t = dir();
        let p = t.path().join("config.json");
        std::fs::write(&p, sample()).unwrap();
        let before = std::fs::read_to_string(&p).unwrap();
        // 重複・使えない名前・無い名前・無いアカウント
        assert!(
            update_at(&p, "work", &Op::Add("ent".into(), gh("x")))
                .unwrap_err()
                .contains("もうあります")
        );
        assert!(update_at(&p, "work", &Op::Add("a b".into(), gh("x"))).is_err());
        assert!(update_at(&p, "work", &Op::Remove("none".into())).is_err());
        assert!(
            update_at(
                &p,
                "work",
                &Op::Edit {
                    name: "default".into(),
                    new_name: "ent".into(),
                    def: gh("x")
                }
            )
            .is_err()
        );
        assert!(update_at(&p, "nobody", &Op::Add("x".into(), gh("x"))).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before);

        // 壊れた設定には書かない
        std::fs::write(&p, "{ broken").unwrap();
        assert!(update_at(&p, "work", &Op::Add("x".into(), gh("x"))).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ broken");
    }

    #[test]
    fn write_failure_keeps_the_original() {
        let t = dir();
        let p = t.path().join("config.json");
        std::fs::write(&p, sample()).unwrap();
        let before = std::fs::read_to_string(&p).unwrap();
        let r = update_with(
            &p,
            "work",
            &Op::Add("x".into(), gh("github.com")),
            |_, _| Err(std::io::Error::other("disk full")),
        );
        assert!(r.unwrap_err().contains("元のまま"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before);
    }

    #[test]
    fn draft_round_trips_every_kind() {
        let defs = [
            gh("github.com"),
            SourceDef::GitCredential {
                host: "ghe.example.com".into(),
            },
            SourceDef::Ghtkn {
                app: Some("example-org/write".into()),
                manage_agent: true,
                min_expiration: "1h30m".into(),
                stop_on_exit: true,
                host: "github.com".into(),
            },
            SourceDef::Command {
                argv: vec!["op".into(), "read".into(), "op://example/token".into()],
                cache_secs: Some(3600),
                host: "github.com".into(),
            },
            SourceDef::Keychain {
                secret: "example-pat".into(),
                host: "github.com".into(),
            },
            SourceDef::Env {
                var: None,
                host: "github.com".into(),
            },
            SourceDef::AppInstallation {
                app_id: "12345".into(),
                installation_id: 678,
                key_secret: "example-key".into(),
                host: "github.com".into(),
            },
        ];
        for d in defs {
            assert_eq!(Draft::from_def(&d).to_def().unwrap(), d);
        }
    }

    #[test]
    fn draft_rejects_missing_values() {
        let mut d = Draft {
            host: "https://github.com".into(),
            ..Default::default()
        };
        assert!(d.to_def().is_err());
        d.host = "github.com".into();
        d.kind = "command";
        assert!(d.to_def().unwrap_err().contains("コマンド"));
        d.argv = "op\n read \n\n".into();
        d.cache_secs = "x".into();
        assert!(d.to_def().is_err());
        d.cache_secs = String::new();
        assert_eq!(
            d.to_def().unwrap(),
            SourceDef::Command {
                argv: vec!["op".into(), "read".into()],
                cache_secs: None,
                host: "github.com".into()
            }
        );
        d.kind = "ghtkn";
        d.min_expiration = "30".into();
        assert!(d.to_def().is_err());
        d.min_expiration = "30m".into();
        // app が空なら ghtkn の既定
        assert!(matches!(
            d.to_def().unwrap(),
            SourceDef::Ghtkn { app: None, .. }
        ));
        d.kind = "keychain";
        assert!(d.to_def().is_err());
        d.kind = "app_installation";
        d.app_id = "1".into();
        d.installation_id = "x".into();
        d.key_secret = "k".into();
        assert!(d.to_def().is_err());
    }
}
