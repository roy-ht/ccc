"""H4（裏の通信を英語にする）の比べに使う、ccc2 自身の日本語の文を取り出す。

顧客の情報を含みうる会話の記録は使わず、リポジトリの中の ccc2 の文だけを使う:
- epic_role: Epic Agent の役割の説明（crates/ccc2/src/launch.rs の WORKER_PROMPT）
- main_role_head: Main session の役割の説明（MAIN_PROMPT）の先頭 4,000 文字
- epic_get: epic_get の結果の例（golden。架空のデータ）
- notice / epic_tools は samples/ に手で置いた（架空のデータ・道具の定義）

使い方: python3 -I scripts/cost-analysis/h4/extract_ja.py   （リポジトリの根で）
"""

import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[3]
OUT = pathlib.Path(__file__).resolve().parent / "samples"


def rust_const(src: str, name: str) -> str:
    m = re.search(r"const " + name + r': &str = "\\\n(.*?)\n";', src, flags=re.S)
    if not m:
        raise SystemExit(f"{name} が見つかりません")
    body = m.group(1)
    body = re.sub(r"\\\n\s*", "", body)  # 行の続き
    return body.replace('\\"', '"').replace("\\\\", "\\")


def main():
    launch = (ROOT / "crates/ccc2/src/launch.rs").read_text(encoding="utf-8")
    (OUT / "epic_role.ja.txt").write_text(rust_const(launch, "WORKER_PROMPT"), encoding="utf-8")
    (OUT / "main_role_head.ja.txt").write_text(rust_const(launch, "MAIN_PROMPT")[:4000], encoding="utf-8")
    golden = (ROOT / "crates/ccc2-mcp/src/golden/epic_get_review_is_short_and_full_keeps_everything.txt").read_text(encoding="utf-8")
    m = re.search(r'\[main\] epic_get \{"epic_id":1\}\n--> ok\n(.*?)\n=====', golden, flags=re.S)
    (OUT / "epic_get.ja.txt").write_text(m.group(1).strip() + "\n", encoding="utf-8")
    for p in sorted(OUT.glob("*.ja.txt")):
        print(p.name, len(p.read_text(encoding="utf-8")), "文字")


if __name__ == "__main__":
    main()
