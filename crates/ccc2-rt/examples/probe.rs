//! 実行基盤の応答の形を確かめる（開発用）。
use ccc2_rt::*;
fn main() {
    let bin = find_runtime_bin().expect("runtime bin");
    let home = std::path::PathBuf::from("/var/tmp/ccc2-probe2");
    let rt = Runtime::new(bin, home, "probe");
    let c = rt.ensure_started().expect("start");
    println!(
        "status: {}",
        c.call("server.status", serde_json::json!({})).unwrap()
    );
    let (mut ev, snap) = EventStream::subscribe(&rt.socket()).unwrap();
    println!("snapshot: {snap}");
    let info = c.run(&RunRequest { argv: vec!["sh".into(), "-c".into(), "printf '\\033]7501;state=working:app=probe\\033\\\\'; echo hello; sleep 1; printf '\\033]7501;state=done:app=probe\\033\\\\'; read x; echo got:$x; sleep 1".into()], name: Some("probe".into()), no_parent: true, ..Default::default() }).unwrap();
    println!("run: {info:?}");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    println!(
        "raw read: {}",
        c.call(
            "terminal.read",
            serde_json::json!({"terminal":"probe","lines":5})
        )
        .unwrap()
    );
    println!("get: {:?}", c.get("probe").unwrap());
    println!("send: {:?}", c.send("probe", "abc"));
    for _ in 0..20 {
        match ev.next_event() {
            Ok(e) => {
                println!("event: {e:?}");
                if matches!(e, Event::Finished { .. }) {
                    break;
                }
            }
            Err(e) => {
                println!("ev err {e}");
                break;
            }
        }
    }
    println!("list: {:?}", c.list().map(|l| l.len()));
    let _ = c.kill("probe");
    let _ = c.rm("probe");
    rt.stop().unwrap();
}
