"""H4: サブエージェントに samples/ の文を cat させた記録（jsonl）から、文のトークン数を読む。

API の資格情報が無いときのやり方（count_tokens.py の代わり）。
1 つのサブエージェントに 1 つのファイルを `cat <絶対パス>` させ、OK とだけ返させる。
その会話の 1 つ目の要求（cat を呼ぶ前）と 2 つ目の要求（cat の結果を読んだ後）の文脈の差が
「cat の呼び出し＋結果」のトークン数。baseline.txt（"." だけ）の差を引いて、文のトークン数とする。

使い方: python3 -I scripts/cost-analysis/h4/from_subagents.py <サブエージェントの jsonl のあるディレクトリ>
出力: .shared/cost-analysis/h4_counts.json
"""

import json
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OUT = ROOT / ".shared" / "cost-analysis" / "h4_counts.json"


def ctx(u):
    return u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0)


def read(path):
    reqs = {}
    sample = None
    model = None
    for l in open(path, encoding="utf-8"):
        d = json.loads(l)
        if d.get("type") != "assistant":
            continue
        m = d["message"]
        model = m.get("model")
        rid = d.get("requestId")
        if rid not in reqs:
            reqs[rid] = ctx(m["usage"])
        for b in m.get("content") or []:
            if isinstance(b, dict) and b.get("type") == "tool_use":
                cmd = (b.get("input") or {}).get("command", "")
                mm = re.search(r"samples/([\w.]+)\.txt", cmd)
                if mm:
                    sample = mm.group(1)
    v = list(reqs.values())
    if sample is None or len(v) < 2:
        return None
    return sample, v[1] - v[0], model


def main():
    d = pathlib.Path(sys.argv[1])
    got = {}
    for f in d.glob("*.jsonl"):
        r = read(f)
        if r:
            got[r[0]] = (r[1], r[2])
    base = got.pop("baseline")[0]
    rows = []
    for name in sorted({k.rsplit(".", 1)[0] for k in got}):
        ja, en = got.get(name + ".ja"), got.get(name + ".en")
        if not ja or not en:
            continue
        tj, te = ja[0] - base, en[0] - base
        cj = len((HERE / "samples" / f"{name}.ja.txt").read_text(encoding="utf-8"))
        ce = len((HERE / "samples" / f"{name}.en.txt").read_text(encoding="utf-8"))
        rows.append(dict(sample=name, ja_chars=cj, en_chars=ce, ja_tokens=tj, en_tokens=te,
                         en_over_ja=round(te / tj, 3), ja_tokens_per_char=round(tj / cj, 3), en_tokens_per_char=round(te / ce, 3)))
        print(f"{name:16s} ja {tj:6d} tok ({cj} 文字, {tj / cj:.2f}/文字)  en {te:6d} tok ({ce} chars, {te / ce:.2f}/char)  en/ja {te / tj:.2f}")
    tj = sum(r["ja_tokens"] for r in rows)
    te = sum(r["en_tokens"] for r in rows)
    print(f"{'合計':16s} ja {tj} en {te} en/ja {te / tj:.3f}")
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps({"mode": "subagent", "model": ja[1], "baseline_delta": base, "rows": rows,
                               "total": dict(ja=tj, en=te, en_over_ja=round(te / tj, 3))}, ensure_ascii=False, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
