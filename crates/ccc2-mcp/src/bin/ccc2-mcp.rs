//! エージェントが起動する MCP サーバー。
//! 使い方: ccc2-mcp --db <board.db> --role main|worker [--epic <番号>] [--account <ID> --root <~/.ccc2>]
use ccc2_board::Board;
use ccc2_mcp::{Role, Server};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let Some(db) = get("--db") else {
        eprintln!("usage: ccc2-mcp --db <board.db> --role main|worker [--epic <id>]");
        std::process::exit(2);
    };
    let role = match get("--role").as_deref() {
        Some("worker") => match get("--epic").and_then(|t| t.parse().ok()) {
            Some(epic_id) => Role::Worker { epic_id },
            None => {
                eprintln!("--epic is required for worker");
                std::process::exit(2);
            }
        },
        _ => Role::Main,
    };
    let board = match Board::open(std::path::Path::new(&db)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("ccc2-mcp: {e}");
            std::process::exit(1);
        }
    };
    // アカウントをまたぐ連携（--account と --root があるときだけ）
    let peers = match (get("--account"), get("--root")) {
        (Some(me), Some(root)) => Some(ccc2_mcp::Peers {
            me,
            root: std::path::PathBuf::from(root),
        }),
        _ => None,
    };
    let root = peers.as_ref().map(|p| p.root.clone());
    // 会話の記録は Task Board の隣（同じアカウントのディレクトリ）だけを読む
    let chat_db = Server::chat_db_for(std::path::Path::new(&db));
    let server = Server {
        board,
        role,
        peers,
        root,
        seen: Default::default(),
        chat_db,
    };
    let stdin = std::io::stdin();
    if let Err(e) = server.serve(stdin.lock(), std::io::stdout()) {
        eprintln!("ccc2-mcp: {e}");
    }
}
