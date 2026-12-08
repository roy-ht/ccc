"""H4: ccc2 自身の文の日本語と英語訳のトークン数を数える（人間が実行する。ネットワークを使う）。

samples/<名前>.ja.txt と samples/<名前>.en.txt の組ごとに数え、結果を JSON で出す。
送るのはリポジトリの中の ccc2 の文と、架空のデータだけ（会話の記録は送らない）。

2 つのやり方がある:
  api    : Anthropic の count_tokens の API（費用はかからない）。資格情報は SDK の既定
           （`ant auth login` のプロファイルか ANTHROPIC_API_KEY）を使う。
             uv run --with anthropic python3 scripts/cost-analysis/h4/count_tokens.py api
  claude : API の資格情報が無いとき。claude -p を 1 回ずつ呼び、usage の入力の合計の差で数える
           （Claude Code の契約の利用量を少し使う。1 回あたり数千トークン）。
             python3 scripts/cost-analysis/h4/count_tokens.py claude

出力: .shared/cost-analysis/h4_counts.json（リポジトリの根から実行する）
"""

import json
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OUT = ROOT / ".shared" / "cost-analysis" / "h4_counts.json"
MODEL = "claude-opus-5-5"


def samples():
    for ja in sorted((HERE / "samples").glob("*.ja.txt")):
        name = ja.name[: -len(".ja.txt")]
        en = ja.with_name(name + ".en.txt")
        if en.exists():
            yield name, ja.read_text(encoding="utf-8"), en.read_text(encoding="utf-8")


def counter_api():
    import anthropic

    client = anthropic.Anthropic()

    def count(text):
        r = client.messages.count_tokens(model=MODEL, messages=[{"role": "user", "content": text}])
        return r.input_tokens

    return count


def counter_claude():
    def count(text):
        prompt = text + "\n\n---\nReply with OK only."
        p = subprocess.run(
            ["claude", "-p", "--output-format", "json", "--model", MODEL, "--max-turns", "1"],
            input=prompt, capture_output=True, text=True, check=True, cwd=HERE,
        )
        u = json.loads(p.stdout)["usage"]
        return u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0)

    return count


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "api"
    count = counter_api() if mode == "api" else counter_claude()
    base = count(".")  # 文の外にかかる分（役割・区切りなど）。差し引く
    rows = []
    for name, ja, en in samples():
        tj, te = count(ja) - base, count(en) - base
        rows.append({
            "sample": name, "ja_chars": len(ja), "en_chars": len(en),
            "ja_tokens": tj, "en_tokens": te,
            "en_over_ja": round(te / tj, 3) if tj else None,
            "ja_tokens_per_char": round(tj / len(ja), 3),
        })
        print(f"{name:16s} ja {tj:6d} tok ({len(ja)} 文字)  en {te:6d} tok ({len(en)} chars)  en/ja {te / tj:.2f}")
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps({"mode": mode, "model": MODEL, "baseline": base, "rows": rows}, ensure_ascii=False, indent=1), encoding="utf-8")
    print("->", OUT)


if __name__ == "__main__":
    main()
