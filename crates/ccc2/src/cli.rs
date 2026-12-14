//! 画面を開かずに使うコマンド。
//!
//! - `ccc2 exec [--relay <アカウントの保存場所> --agent <名前> [--epic <番号>]] --secret 環境変数=名前 … -- コマンド …`:
//!   Keychain から secret を読んで環境変数に入れ、コマンドを動かす（エージェントの起動に使う）。
//!   `--relay` が無ければコマンドに置き換わる。あれば API の中継を動かしながら子として動かす（relay_exec）。
//!   `--gateway <アカウントの保存場所>` があれば MCP の gateway のポート・鍵を環境変数（`CCC2_GW_*`）で渡す
//! - `ccc2 gateway <serve|start|stop|status|reload|reconnect|consent> --account <ID>`: MCP の gateway（gateway.rs）
//! - `ccc2 secret list` / `ccc2 secret set <名前>`（値は標準入力から）/ `ccc2 secret rm <名前>`（割り当ても外す）
//! - `ccc2 workspace <status|mount|umount>`: アカウントの workspace（account_ws/cli.rs）
//! - `ccc2 statusline`: claude の statusLine から呼ばれ、状態を ccc2 に渡す
//! - `ccc2 --help-migration`: 初めて使うときの設定の用意の手順（エージェントに読ませる）

use ccc2_secrets::{Store, valid_env_name};
use std::io::{IsTerminal, Read};

/// 該当するコマンドなら実行して終了コードを返す。画面を開く場合は None。
pub fn dispatch(args: &[String]) -> Option<i32> {
    match args.get(1).map(String::as_str) {
        Some("exec") => Some(exec(&args[2..])),
        Some("secret") => Some(secret(&args[2..])),
        Some("statusline") => Some(crate::statusline::command()),
        // MCP の gateway（アカウントごとの常駐の中継。docs/ccc2-mcp-gateway.md）
        Some("gateway") => Some(crate::gateway::command(&args[2..])),
        Some("sandbox") => Some(crate::sandbox::command(&args[2..])),
        // アカウントの workspace（状態・マウント・外す。account_ws/cli.rs）
        Some("workspace") => Some(crate::account_ws::cli::command(&args[2..])),
        // ccc2 が push するときに git が起こす credential helper（親の ccc2 が渡した pipe から読む。github/mod.rs）
        Some("github-credential") => Some(ccc2_github::push::credential_helper_main(
            args.get(2).map(String::as_str).unwrap_or(""),
            &mut std::io::stdout(),
        )),
        Some("--help-migration") => {
            print!("{}", migration_guide());
            Some(0)
        }
        _ => None,
    }
}

fn exec(args: &[String]) -> i32 {
    let Some(sep) = args.iter().position(|a| a == "--") else {
        eprintln!("ccc2 exec: `--` の後に実行するコマンドを書いてください");
        return 2;
    };
    let (opts, cmd) = (&args[..sep], &args[sep + 1..]);
    if cmd.is_empty() {
        eprintln!("ccc2 exec: 実行するコマンドがありません");
        return 2;
    }
    let mut pairs = vec![];
    let (mut relay_dir, mut agent, mut epic, mut gateway) = (None, None, None, None);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match (o.as_str(), it.next()) {
            ("--relay", Some(v)) => relay_dir = Some(std::path::PathBuf::from(v)),
            ("--agent", Some(v)) => agent = Some(v.clone()),
            ("--gateway", Some(v)) => gateway = Some(std::path::PathBuf::from(v)),
            ("--epic", Some(v)) => match v.parse::<i64>() {
                Ok(n) => epic = Some(n),
                Err(_) => {
                    eprintln!("ccc2 exec: --epic は番号です: {v}");
                    return 2;
                }
            },
            ("--secret", Some(v)) => match v.split_once('=') {
                Some((env, name)) if valid_env_name(env) => pairs.push((env, name)),
                _ => {
                    eprintln!(
                        "ccc2 exec: --secret は 環境変数=secret の名前 の形で書いてください: {v}"
                    );
                    return 2;
                }
            },
            _ => {
                eprintln!("ccc2 exec: 分からない指定です: {o}");
                return 2;
            }
        }
    }
    let store = Store::default();
    let mut command = std::process::Command::new(&cmd[0]);
    command.args(&cmd[1..]);
    // MCP の gateway のポート・鍵（起動の瞬間に gw/state.json から読み、環境変数で渡す。コマンドラインに載せない）
    if let Some(dir) = &gateway {
        for (k, v) in crate::gateway::exec_env(dir, agent.as_deref().unwrap_or("?")) {
            command.env(k, v);
        }
    }
    // 認証のヘッダー（ANTHROPIC_CUSTOM_HEADERS）は、中継を使うなら claude に渡さず中継が付ける
    // （claude が会話を claude daemon に移すと、この環境変数は引き継がれないため。docs/ccc2-daemon-auth.md）
    let relayed = relay_dir.is_some();
    let mut custom_headers = None;
    for (env, name) in pairs {
        match store.get(name) {
            Ok(Some(v)) if relayed && env == crate::relay_exec::CUSTOM_HEADERS => {
                custom_headers = Some(v);
            }
            Ok(Some(v)) => {
                command.env(env, v);
            }
            Ok(None) => {
                eprintln!(
                    "[ccc2] secret「{name}」（環境変数 {env}）が Keychain にありません。ccc2 の 設定 → secret で登録してください"
                );
                return 3;
            }
            Err(e) => {
                eprintln!("[ccc2] secret「{name}」を読めません: {e}");
                return 3;
            }
        }
    }
    match (relay_dir, agent) {
        (Some(account_dir), Some(agent)) => crate::relay_exec::run(
            crate::relay_exec::RelayOpts {
                account_dir,
                agent,
                epic,
                // secret で渡されなければ、ccc2 が受け継いだ環境変数のもの
                custom_headers: custom_headers
                    .or_else(|| std::env::var(crate::relay_exec::CUSTOM_HEADERS).ok()),
            },
            command,
        ),
        (None, None) => exec_replace(command),
        _ => {
            eprintln!("ccc2 exec: --relay と --agent は一緒に指定してください");
            2
        }
    }
}

#[cfg(unix)]
fn exec_replace(mut command: std::process::Command) -> i32 {
    use std::os::unix::process::CommandExt;
    // 成功すれば戻らない（このプロセスがコマンドに置き換わる。端末・状態報告はそのまま）
    let e = command.exec();
    eprintln!("ccc2 exec: 起動できません: {e}");
    127
}

#[cfg(not(unix))]
fn exec_replace(mut command: std::process::Command) -> i32 {
    match command.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("ccc2 exec: 起動できません: {e}");
            127
        }
    }
}

fn secret(args: &[String]) -> i32 {
    let store = Store::default();
    let r = match (args.first().map(String::as_str), args.get(1)) {
        (Some("list"), _) => store.list().map(|names| {
            for n in names {
                println!("{n}");
            }
        }),
        (Some("set"), Some(name)) => match read_value() {
            Ok(v) if !v.is_empty() => store.set(name, &v).map(|()| {
                eprintln!("secret「{name}」を保存しました");
            }),
            Ok(_) => {
                eprintln!("値が空です");
                return 2;
            }
            Err(e) => {
                eprintln!("値を読めません: {e}");
                return 2;
            }
        },
        // 設定（config.json）の割り当ても全アカウントから外す（config.rs の delete_secret_at）
        (Some("rm"), Some(name)) => {
            match crate::config::delete_secret_at(&crate::config::Config::path(), &store, name) {
                Ok(gone) if gone.is_empty() => eprintln!("secret「{name}」を消しました"),
                Ok(gone) => eprintln!(
                    "secret「{name}」を消し、割り当て（{}）も外しました",
                    crate::config::describe_uses(&gone)
                ),
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            }
            Ok(())
        }
        _ => {
            eprintln!(
                "使い方: ccc2 secret list | ccc2 secret set <名前>（値は標準入力から） | ccc2 secret rm <名前>"
            );
            return 2;
        }
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// 値を標準入力から読む。端末なら入力を画面に出さない。末尾の改行は除く。
fn read_value() -> std::io::Result<String> {
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    let mut s = String::new();
    if tty {
        eprint!("値を入力して Enter: ");
        let _ = std::process::Command::new("stty").arg("-echo").status();
        let r = stdin.read_line(&mut s);
        let _ = std::process::Command::new("stty").arg("echo").status();
        eprintln!();
        r?;
    } else {
        stdin.lock().read_to_string(&mut s)?;
    }
    Ok(s.trim_end_matches(['\n', '\r']).to_string())
}

/// 初めて使うときの設定の用意の手順。人が読んでも、手持ちのエージェントに渡してもよいように書く。
pub fn migration_guide() -> String {
    let root = crate::config::root();
    MIGRATION
        .replace("{ROOT}", &root.display().to_string())
        .replace("{FORBIDDEN}", &crate::profile::FORBIDDEN_ENV.join(", "))
}

const MIGRATION: &str = r#"# ccc2 の設定の用意（移行の手順）

ccc2 は設定ファイル {ROOT}/config.json が無いと起動しません。
この手順は、人が読んでも、手持ちの Claude Code などのエージェントに渡して作業してもらってもかまいません。
（エージェントに渡すときは「この手順に沿って ccc2 の設定を用意して」と頼んでください）

## 1. アカウントを決める

Claude のアカウント設定ごとに、ccc2 のアカウントを 1 つ作ります。

- id: 英小文字・数字・_・- で 32 文字まで。**作ったら変えない**（保存場所と認証情報の鍵になる）
- name: 画面に出す名前（いつでも変えてよい）

## 2. {ROOT}/config.json を書く

```json
{
  "default_account": "max_plan",
  "accounts": [
    {
      "id": "max_plan",
      "name": "Claude Max（個人）",
      "level": "B",
      "color": 3978891,
      "main_cwd": "/Users/you/src",
      "auth": "auto"
    },
    {
      "id": "proxy",
      "name": "社内 proxy",
      "auth": "external",
      "secrets": { "ANTHROPIC_AUTH_TOKEN": "proxy-token" }
    }
  ]
}
```

主な項目（省略すると既定値）:

| 項目 | 意味 |
|---|---|
| level | 扱ってよい情報のレベル B / A / S（既定 B） |
| color | ウィンドウの色（0xRRGGBB を 10 進で） |
| main_cwd | Main session の作業ディレクトリ（既定は `~/.ccc2/accounts/<ID>/main`。ホームにすると macOS が保護されたフォルダへの許可を求めることがある） |
| main_model / worker_model | Main session / Epic Agent のモデル |
| main_recall_chars | Main session を起動するときに渡す直近の会話の文字数の上限（既定 7000） |
| main_send_grace_secs | 入力欄から Main session に送った入力を、渡す前に送信待ちに置く秒数（その間は取り消して入力欄に戻せる。既定 10。0 ですぐ渡す） |
| cache_keepalive | 止まっている Main session・Epic Agent に 50 分ごとに短い入力を送り、プロンプトのキャッシュを切らさない（既定 true） |
| cache_keepalive_hours | キャッシュを保つ上限（最後の本物の入力からの時間。既定 12。0 で保たない） |
| worker_permission_mode | Epic Agent の権限モード |
| max_workers | 同時に動かす Epic Agent の上限（既定 4） |
| finished_agent_grace_secs | 終わった Epic Agent を片付けるまでの秒数（既定 120） |
| auth_retry_delays_secs | 403（Please run /login）で止まったエージェントに続きを促すまでの待ち時間（秒の一覧。既定 [60, 180, 600]） |
| auth_retry_max | 403 で止まったエージェントに続きを促す回数（既定 3。超えたら認証切れの扱い） |
| auth | auto（既定）/ login / external（token や proxy で、ログインしない） |
| login_args | claude auth login に足す引数（例: ["--sso"]） |
| env | エージェントに渡す環境変数（secret ではないもの） |
| secrets | エージェントに渡す secret（環境変数の名前 → secret の名前） |

## 3. claude の設定を {ROOT}/accounts/<id>/profile/ に置く

ccc2 はここを正として、エージェント用の CLAUDE_CONFIG_DIR（{ROOT}/accounts/<id>/claude/）へ配ります。
既存の CLAUDE_CONFIG_DIR（例: ~/.claude）から**コピー**します（共有しない。リンクにしない）。

コピーするもの（あれば）:

- settings.json
- CLAUDE.md
- rules/ skills/ agents/ commands/ output-styles/
- mcp.json: 既存の .claude.json の "mcpServers" だけを {"mcpServers": {...}} の形で書き出したもの

コピーしないもの: projects/ history.jsonl sessions/ file-history/ cache/ backups/ plugins/ .claude.json そのもの、
.credentials.json（認証は ccc2 で改めてログインする）。過去の会話は引き継がない。

settings.json について:

- env に次の値を書かない（書いてあると ccc2 はエージェントを起動しない）。消して、4 の secret で渡す:
  {FORBIDDEN}
- statusLine は ccc2 が置き換える（ccc2 が状態を受け取るのに使う）。残してあっても使われない
- hooks は ccc2 のエージェントでも動く。旧 ccc など、ほかの道具のための hooks は消しておく
- MCP サーバーの設定（mcp.json）に token を書かない。必要なら環境変数を参照する形にして secret で渡す

## 4. secret を Keychain に入れる

token などの値は、**人が**次のコマンドで入れます（エージェントは値を読んだり表示したりしない）:

    ccc2 secret set <secret の名前>      # 値を聞かれるので貼り付けて Enter（画面には出ない）
    ccc2 secret list                     # 名前の一覧（値は出ない）

入れた secret を、config.json の "secrets" で環境変数に割り当てます。ccc2 の画面の「設定」からも登録・割り当てができます。

## 5. 起動する

    open ccc2.app            # または ccc2 --account <id>

claude.ai などのログインが要るアカウントは、起動するとブラウザでログインの画面が開きます。
"#;
