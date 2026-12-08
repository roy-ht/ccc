"""Epic Agent のサブエージェントの費用を、1 会話ごとに測り直す（Epic #222 の D1）。

中身の文は読み出さない・出さない。使うのは、トークン数・要求の数・道具の名前と回数・モデル名・時刻・
ディレクトリ名から分かる Project 名と Epic 番号と、親（Epic Agent など）の Agent/Task の道具の呼び出しの入力のうち
subagent_type・model・isolation・run_in_background の値と prompt の文字数だけ。

使い方（リポジトリの根で）:
  python3 -I scripts/cost-analysis/subagents.py \
      --projects ~/.ccc2/accounts/max_plan/claude/projects \
      --start 2026-11-24 --end 2026-12-08 \
      --out-dir .shared/cost-analysis/d1

出すもの（--out-dir の下）:
  conversations.json  サブエージェント 1 会話ごとの数（中身の文は無い）
  tables.md           分布と型ごとの集計の表（report.md の元）

数え方
- 対象は analyze.py の session_kind が "epic_sub" とするもの
  （`…-worktrees-<Project>-<hash>-epic-<番号>/<会話>/subagents/agent-<id>.jsonl`）。
- 期間は JST の日付で start の 0 時から end の 0 時まで（end は含まない）。要求の時刻で絞り、期間の中の要求が 1 つも無い会話は数えない。
- 費用は analyze.py の cost_parts と PRICES（同じ requestId の行は 1 要求にまとめ、output が一番大きい行の usage を使う）。
- 初回の文脈 = 会話の最初の要求の input + 書き込み + cache read（渡された文脈の大きさの目安）。
  初回の書き込み = 最初の要求の input + 書き込み（その会話で新しく払った分）。
- キャッシュの書き直し = 前の要求からの文脈の増えた分より多く書き込んだ分（2,000 トークンを超えるもの。analyze.py と同じ）。
- 起こし方: Agent/Task の道具で起こしたもの（subagents/agent-*.jsonl）と、Workflow の道具の台本が起こしたもの
  （subagents/workflows/wf_<runId>/agent-*.jsonl。meta.json の agentType は workflow-subagent・score-judge）に分ける。
  Workflow の実行の記録（<会話>/workflows/wf_<runId>.json）からは agentCount・defaultModel・startTime・durationMs だけを読む
  （名前・台本・結果・ログは読まない）。
- 道具ごとの文脈の伸び: 要求 i の文脈 −（要求 i−1 の文脈 + 出力）を、要求 i−1 で呼んだ道具に等分する（道具の結果の大きさの目安）。
- 親の呼び出しとのつなぎ: 子の meta.json の toolUseId、または親の道具の結果の toolUseResult.agentId（この 2 つのキーの値だけを読む）。
- 「1 応答で並べた数」= 親の同じ要求（requestId）の中の Agent/Task の呼び出しの数。
  「同時に動いた数」= 同じ Epic のサブエージェントの、最初と最後の要求の時刻の区間が重なる最大の数。
"""

import argparse
import collections
import datetime as dt
import json
import os
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import analyze  # noqa: E402

AGENT_TOOLS = ("Agent", "Task")


def ts_of(s):
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00")) if s else None


def load_rows(path):
    rows = []
    try:
        with open(path, encoding="utf-8") as f:
            for l in f:
                if l.strip():
                    try:
                        rows.append(json.loads(l))
                    except Exception:
                        pass
    except Exception:
        pass
    return rows


def requests_of(rows):
    """要求ごとにまとめる（analyze.analyze_file と同じ）。道具は名前と id と入力（呼び出し側の数え方でだけ使う）。"""
    reqs = collections.OrderedDict()
    for i, d in enumerate(rows):
        if d.get("type") != "assistant":
            continue
        m = d.get("message") or {}
        u = m.get("usage")
        if not u or m.get("model") == "<synthetic>":
            continue
        rid = d.get("requestId") or m.get("id") or f"row{i}"
        r = reqs.get(rid)
        if r is None:
            r = reqs[rid] = dict(rid=rid, usage=u, model=m.get("model"), ts=d.get("timestamp"), tools=[])
        if (u.get("output_tokens") or 0) >= (r["usage"].get("output_tokens") or 0):
            r["usage"] = u
        for b in m.get("content") or []:
            if isinstance(b, dict) and b.get("type") == "tool_use":
                r["tools"].append((b.get("name", ""), b.get("id"), b.get("input")))
    return list(reqs.values())


def agent_calls(rows, reqs, where):
    """Agent/Task の呼び出し（数えてよい値と prompt の文字数だけ）と、結果の agentId。"""
    calls = {}
    for r in reqs:
        n_in_req = sum(1 for n, _, _ in r["tools"] if n in AGENT_TOOLS)
        for n, tid, inp in r["tools"]:
            if n not in AGENT_TOOLS:
                continue
            inp = inp if isinstance(inp, dict) else {}
            p = inp.get("prompt")
            calls[tid] = dict(
                tool=n,
                subagent_type=str(inp.get("subagent_type") or "（指定なし）"),
                model_param=str(inp.get("model") or "（指定なし）"),
                isolation=str(inp.get("isolation") or "（なし）"),
                run_in_background=bool(inp.get("run_in_background")),
                prompt_chars=len(p) if isinstance(p, str) else 0,
                batch=n_in_req,
                called_by=where,
                call_ts=r["ts"],
            )
    agent_of = {}
    for d in rows:
        if d.get("type") != "user":
            continue
        c = (d.get("message") or {}).get("content")
        t = d.get("toolUseResult")
        if not isinstance(c, list) or not isinstance(t, dict):
            continue
        aid = t.get("agentId")
        if not isinstance(aid, str):
            continue
        for b in c:
            if isinstance(b, dict) and b.get("type") == "tool_result" and b.get("tool_use_id") in calls:
                agent_of[aid] = b.get("tool_use_id")
    return calls, agent_of


def result_block_types(rows, reqs, tool):
    """道具の結果のブロックの種類（text・image・document など、型の名前だけ）の数。中身は見ない。"""
    ids = {tid for r in reqs for n, tid, _ in r["tools"] if n == tool}
    c = collections.Counter()
    for d in rows:
        if d.get("type") != "user":
            continue
        cont = (d.get("message") or {}).get("content")
        if not isinstance(cont, list):
            continue
        for b in cont:
            if isinstance(b, dict) and b.get("type") == "tool_result" and b.get("tool_use_id") in ids:
                inner = b.get("content")
                if isinstance(inner, str):
                    c["text"] += 1
                elif isinstance(inner, list):
                    kinds = sorted({x.get("type", "?") for x in inner if isinstance(x, dict)})
                    c["+".join(kinds) or "空"] += 1
    return dict(c)


def read_meta(path):
    mp = path.with_name(path.stem + ".meta.json")
    if not mp.exists():
        return {}
    try:
        d = json.loads(mp.read_text(encoding="utf-8"))
    except Exception:
        return {}
    # 数えてよい値だけ（description は読まない）
    return {k: d.get(k) for k in ("agentType", "model", "toolUseId", "spawnDepth", "isFork", "spawnedWithWorktree")
            if k in d}


def measure(path, reqs, t0, t1):
    live = [r for r in reqs if r["ts"] and t0 <= ts_of(r["ts"]) < t1]
    if not live:
        return None
    c = collections.Counter()
    tools = collections.Counter()
    models = collections.Counter()
    first = reqs[0]
    _, ft = analyze.cost_parts(first["usage"], first["model"])
    first_ctx = ft["input"] + ft["w5"] + ft["w1h"] + ft["read"]
    first_write = ft["input"] + ft["w5"] + ft["w1h"]
    prev_ctx = None
    max_ctx = 0
    rw_tok = rw_usd = 0.0
    rw_n = 0
    compactions = 0
    prev_ts = None
    live_ids = {id(r) for r in live}
    growth = collections.Counter()
    growth_n = collections.Counter()
    growth_usd = collections.Counter()  # 伸びの書き込みと、その後の要求での読み出し（USD の目安）
    read_growth = []  # Read だけを呼んだ応答の次の伸びを、Read 1 回ずつに分けたもの
    prev_tools = None
    prev_out = 0
    for ri, r in enumerate(reqs):
        parts, toks = analyze.cost_parts(r["usage"], r["model"])
        ctx = toks["input"] + toks["w5"] + toks["w1h"] + toks["read"]
        writes = toks["w5"] + toks["w1h"]
        is_live = id(r) in live_ids
        if prev_ctx is not None and is_live and prev_tools and ctx >= prev_ctx * 0.5:
            g = max(ctx - prev_ctx - prev_out, 0)
            if set(prev_tools) == {"Read"}:
                read_growth.extend([round(g / len(prev_tools))] * len(prev_tools))
            pr = analyze.price_of(r["model"])
            later = len(reqs) - ri - 1
            for n in prev_tools:
                growth_usd[n] += g / len(prev_tools) * (pr["w5"] + pr["read"] * later) / 1e6
                growth[n] += g / len(prev_tools)
                growth_n[n] += 1 / len(prev_tools)
        prev_tools = [analyze.tool_category(n) for n, _, _ in r["tools"]]
        prev_out = toks["output"]
        if prev_ctx is not None:
            if ctx < prev_ctx * 0.5:
                if is_live:
                    compactions += 1
            else:
                rew = max(writes - max(ctx - prev_ctx, 0), 0)
                if is_live and rew > 2000:
                    p = analyze.price_of(r["model"])
                    wprice = (toks["w5"] * p["w5"] + toks["w1h"] * p["w1h"]) / writes if writes else p["w5"]
                    rw_tok += rew
                    rw_usd += rew * wprice / 1e6
                    rw_n += 1
        prev_ctx = ctx
        if not is_live:
            continue
        max_ctx = max(max_ctx, ctx)
        for k, v in parts.items():
            c["usd_" + k] += v
        c["usd"] += sum(parts.values())
        for k, v in toks.items():
            c["tok_" + k] += v
        c["requests"] += 1
        models[r["model"] or "?"] += 1
        for n, _, _ in r["tools"]:
            tools[analyze.tool_category(n)] += 1
        if not r["tools"]:
            tools["（道具なし）"] += 1
    t_first, t_last = ts_of(live[0]["ts"]), ts_of(live[-1]["ts"])
    out = {k: (round(v, 6) if isinstance(v, float) else v) for k, v in c.items()}
    out.update(
        first_ctx=first_ctx,
        first_write=first_write,
        first_in_period=id(first) in live_ids,
        max_ctx=max_ctx,
        rewrite_tokens=rw_tok,
        rewrite_usd=round(rw_usd, 6),
        rewrite_count=rw_n,
        compactions=compactions,
        models=dict(models),
        model=models.most_common(1)[0][0],
        tools=dict(tools),
        growth={k: round(v) for k, v in growth.items()},
        growth_n={k: round(v, 3) for k, v in growth_n.items()},
        read_growth=read_growth,
        growth_usd={k: round(v, 6) for k, v in growth_usd.items()},
        start=live[0]["ts"],
        end=live[-1]["ts"],
        minutes=round((t_last - t_first).total_seconds() / 60, 2),
    )
    out["tok_write"] = out.get("tok_w5", 0) + out.get("tok_w1h", 0)
    return out


def collect(projects, t0, t1):
    convs = []
    calls = {}  # tool_use_id -> 呼び出しの値
    agent_to_call = {}
    epic_sessions = collections.defaultdict(set)
    wf_meta = {}
    wf_calls = collections.Counter()  # (proj, epic) -> 期間の中の Workflow の呼び出しの数
    for top in sorted(projects.iterdir()):
        if not top.is_dir():
            continue
        m = analyze.EPIC_DIR.search(top.name)
        if not m:
            continue
        proj, epic = m.group(1), int(m.group(2))
        for f in sorted(top.rglob("*.jsonl")):
            if f.stat().st_mtime < t0.timestamp():
                continue
            kind, _, _ = analyze.session_kind(f, projects)
            rows = load_rows(f)
            reqs = requests_of(rows)
            if not reqs:
                continue
            cs, ao = agent_calls(rows, reqs, "epic" if kind == "epic" else "sub")
            for tid, v in cs.items():
                v.update(project=proj, epic=epic)
            calls.update(cs)
            agent_to_call.update(ao)
            if kind == "epic":
                for r in reqs:
                    if r["ts"] and t0 <= ts_of(r["ts"]) < t1:
                        wf_calls[(proj, epic)] += sum(1 for n, _, _ in r["tools"] if n == "Workflow")
                if any(r["ts"] and t0 <= ts_of(r["ts"]) < t1 for r in reqs):
                    epic_sessions[(proj, epic)].add(f.stem)
                continue
            if kind != "epic_sub":
                continue
            mm = measure(f, reqs, t0, t1)
            if mm is None:
                continue
            mm["read_blocks"] = result_block_types(rows, reqs, "Read")
            aid = f.stem[len("agent-"):] if f.stem.startswith("agent-") else f.stem
            wf = f.parent.name if "workflows" in f.relative_to(top).parts else None
            sess = f.relative_to(top).parts[0]
            if wf and (sess, wf) not in wf_meta:
                wp = top / sess / "workflows" / (wf + ".json")
                wm = {}
                if wp.exists():
                    try:
                        d = json.loads(wp.read_text(encoding="utf-8"))
                        wm = {k: d.get(k) for k in ("agentCount", "defaultModel", "startTime", "durationMs")}
                    except Exception:
                        pass
                wf_meta[(sess, wf)] = wm
            mm.update(project=proj, epic=epic, agent_id=aid, parent_session=sess[:8], meta=read_meta(f),
                      launcher="Workflow" if wf else "Agent", wf_run=wf, wf_meta=wf_meta.get((sess, wf)) if wf else None)
            convs.append(mm)
    # 呼び出しの値をつなぐ
    linked = 0
    for c in convs:
        tid = c["meta"].get("toolUseId") or agent_to_call.get(c["agent_id"])
        call = calls.get(tid)
        if call:
            linked += 1
            c["call"] = {k: v for k, v in call.items() if k not in ("project", "epic")}
        else:
            c["call"] = None
        mt = c["meta"]
        if mt.get("isFork"):
            st = "fork"
        elif call and call["subagent_type"] != "（指定なし）":
            st = call["subagent_type"]
        elif mt.get("agentType"):
            st = mt["agentType"]
        elif call:
            st = "（指定なし）"
        else:
            st = "（不明）"
        c["subagent_type"] = st
        c["worktree"] = bool(mt.get("spawnedWithWorktree")) or ((call or {}).get("isolation") == "worktree")
        c["nested"] = (call or {}).get("called_by") == "sub" or (mt.get("spawnDepth") or 1) > 1
    return convs, calls, linked, epic_sessions, wf_calls


# ---- 集計 ----

def q(vals, p):
    if not vals:
        return 0
    v = sorted(vals)
    k = (len(v) - 1) * p
    lo = int(k)
    hi = min(lo + 1, len(v) - 1)
    return v[lo] + (v[hi] - v[lo]) * (k - lo)


def dist(vals):
    n = len(vals)
    if not n:
        return dict(n=0)
    return dict(n=n, sum=sum(vals), mean=sum(vals) / n, p50=q(vals, .5), p75=q(vals, .75), p90=q(vals, .9),
                p99=q(vals, .99), max=max(vals))


def fmt(x, kind):
    if kind == "usd":
        return f"${x:,.2f}"
    if kind == "tok":
        return f"{x/1000:,.1f}k"
    return f"{x:,.1f}" if isinstance(x, float) and x != int(x) else f"{int(x):,}"


def dist_table(title, groups, metrics):
    """groups: [(名前, [conv])]、metrics: [(見出し, 取り出し, 書式)]"""
    out = [f"### {title}", ""]
    for mname, get, kind in metrics:
        out.append(f"**{mname}**")
        out.append("")
        out.append("| 群 | 件数 | 合計 | 平均 | 中央 | p75 | p90 | p99 | 最大 |")
        out.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
        for name, cs in groups:
            d = dist([get(c) for c in cs])
            if not d["n"]:
                continue
            out.append(f"| {name} | {d['n']:,} | " + " | ".join(fmt(d[k], kind) for k in ("sum", "mean", "p50", "p75", "p90", "p99", "max")) + " |")
        out.append("")
    return out


def group_table(title, groups, total_usd):
    out = [f"### {title}", "",
           "| 群 | 件数 | 費用 | 費用の割合 | 1 件の平均 | 1 件の中央 | 要求の平均 | 書き込みの平均 | 初回の文脈の中央 | 1 要求の平均 | 書き直しの割合 |",
           "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for name, cs in groups:
        if not cs:
            continue
        usd = sum(c["usd"] for c in cs)
        req = sum(c["requests"] for c in cs)
        rw = sum(c["rewrite_usd"] for c in cs)
        out.append(
            f"| {name} | {len(cs):,} | ${usd:,.0f} | {usd / total_usd:.1%} | ${usd / len(cs):,.2f} | ${q([c['usd'] for c in cs], .5):,.2f} | "
            f"{req / len(cs):,.1f} | {sum(c['tok_write'] for c in cs) / len(cs) / 1000:,.0f}k | "
            f"{q([c['first_ctx'] for c in cs], .5) / 1000:,.1f}k | ${usd / req:,.3f} | {rw / usd if usd else 0:.1%} |")
    out.append("")
    return out


def bucket(v, edges, unit=""):
    for i, e in enumerate(edges):
        if v < e:
            lo = edges[i - 1] if i else 0
            return f"{i:02d} {lo:,}{unit}〜{e:,}{unit} 未満"
    return f"{len(edges):02d} {edges[-1]:,}{unit} 以上"


def by(convs, keyf):
    g = collections.defaultdict(list)
    for c in convs:
        g[keyf(c)].append(c)
    return g


def sorted_groups(g, by_name=False):
    items = list(g.items())
    if by_name:
        items.sort(key=lambda x: str(x[0]))
    else:
        items.sort(key=lambda x: -sum(c["usd"] for c in x[1]))
    return [(str(k), v) for k, v in items]


def max_overlap(cs):
    ev = []
    for c in cs:
        ev.append((ts_of(c["start"]), 1))
        ev.append((ts_of(c["end"]), -1))
    ev.sort(key=lambda x: (x[0], x[1]))
    cur = best = 0
    for _, d in ev:
        cur += d
        best = max(best, cur)
    return best


def profile(c):
    t = collections.Counter({k: v for k, v in c["tools"].items() if k != "（道具なし）"})
    n = sum(t.values())
    if not n:
        return "道具なし"
    edit = t["Edit"] + t["Write"] + t["MultiEdit"] + t["NotebookEdit"]
    read = t["Read"] + t["Grep"] + t["Glob"]
    web = t["WebFetch"] + t["WebSearch"]
    if edit / n >= 0.15:
        return "書き換えあり（Edit/Write が 15% 以上）"
    if web / n >= 0.3:
        return "Web の調べが主（30% 以上）"
    if t["Bash"] / n >= 0.5:
        return "Bash が主（50% 以上）"
    if read / n >= 0.5:
        return "読むだけが主（Read/Grep/Glob が 50% 以上）"
    return "混ざり"


def tables(convs, calls, linked, epic_sessions, wf_calls):
    total = sum(c["usd"] for c in convs)
    ag = [c for c in convs if c["launcher"] == "Agent"]
    wf = [c for c in convs if c["launcher"] == "Workflow"]
    L = ["# D1 の表（scripts/cost-analysis/subagents.py が出す）", ""]
    L.append(f"- サブエージェントの会話: {len(convs):,} 件、費用 ${total:,.2f}、要求 {sum(c['requests'] for c in convs):,}")
    L.append(f"- 起こし方: Agent の道具 {len(ag):,} 件 ${sum(c['usd'] for c in ag):,.0f}、Workflow の台本 {len(wf):,} 件 ${sum(c['usd'] for c in wf):,.0f}")
    L.append(f"- Agent の会話のうち、親の呼び出しにつながったもの: {linked:,} 件")
    parts = collections.Counter()
    for c in convs:
        for k in ("usd_input", "usd_write", "usd_read", "usd_output"):
            parts[k] += c.get(k, 0)
    L.append("- 内訳: " + "・".join(f"{k[4:]} ${v:,.0f}（{v / total:.0%}）" for k, v in parts.items()))
    rw = sum(c["rewrite_usd"] for c in convs)
    fw = sum(c["first_write"] * analyze.price_of(c["model"])["w5"] / 1e6 for c in convs if c["first_in_period"])
    L.append(f"- 書き込み ${parts['usd_write']:,.0f} のうち: 初回の書き込み 約 ${fw:,.0f}、キャッシュの書き直し ${rw:,.0f}"
             f"（{sum(c['rewrite_count'] for c in convs):,} 回）、残り（約 ${parts['usd_write'] - fw - rw:,.0f}）は会話の中で文脈が伸びた分")
    L.append("")
    M = [("費用（USD）", lambda c: c["usd"], "usd"),
         ("キャッシュ書き込みトークン", lambda c: c["tok_write"], "tok"),
         ("要求の数", lambda c: c["requests"], "n")]
    L += ["## 1. 分布", ""]
    L += dist_table("1.1 全体と起こし方ごと", [("全体", convs), ("Agent の道具", ag), ("Workflow の台本", wf)], M + [
        ("初回の文脈（input+書き込み+読み出し）", lambda c: c["first_ctx"], "tok"),
        ("初回の書き込み（input+書き込み）", lambda c: c["first_write"], "tok"),
        ("最大の文脈", lambda c: c["max_ctx"], "tok"),
        ("出力トークン", lambda c: c.get("tok_output", 0), "tok"),
        ("1 要求あたりの費用", lambda c: c["usd"] / c["requests"], "usd"),
        ("続いた時間（分）", lambda c: c["minutes"], "n")])
    pg = sorted_groups(by(convs, lambda c: c["project"]))
    L += dist_table("1.2 Project ごと", pg, M)
    eg = by(convs, lambda c: (c["project"], c["epic"]))
    top = sorted(eg.items(), key=lambda x: -sum(c["usd"] for c in x[1]))
    L += ["### 1.3 Epic ごと（費用の上位 20 件）", "",
          "| Project | Epic | サブエージェント | うち Workflow | Workflow の呼び出し | 費用 | 1 件の平均 | 1 件の中央 | 1 件の最大 | 要求の平均 | 書き込みの平均 | Sonnet の件数 | 同時に動いた最大 | Epic Agent の会話 |",
          "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for (p, e), cs in top[:20]:
        usd = sum(c["usd"] for c in cs)
        L.append(f"| {p} | {e} | {len(cs)} | {sum(1 for c in cs if c['launcher'] == 'Workflow')} | {wf_calls.get((p, e), 0)} | ${usd:,.0f} | "
                 f"${usd / len(cs):,.2f} | ${q([c['usd'] for c in cs], .5):,.2f} | ${max(c['usd'] for c in cs):,.2f} | "
                 f"{sum(c['requests'] for c in cs) / len(cs):,.1f} | {sum(c['tok_write'] for c in cs) / len(cs) / 1000:,.0f}k | "
                 f"{sum(1 for c in cs if 'sonnet' in c['model'])} | {max_overlap(cs)} | {len(epic_sessions.get((p, e), ()))} |")
    L.append("")
    ecost = sorted((sum(c["usd"] for c in cs) for cs in eg.values()), reverse=True)
    L.append(f"上位 15 件で ${sum(ecost[:15]):,.0f}（{sum(ecost[:15]) / total:.0%}）。サブエージェントを使った Epic: {len(eg)} 件。")
    L.append("")
    L += ["### 1.4 Epic ごとのサブエージェントの数と費用の分布", "",
          "| | Epic の数 | 合計 | 平均 | 中央 | p75 | p90 | p99 | 最大 |", "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for name, vals, kind in (("サブエージェントの数", [len(cs) for cs in eg.values()], "n"),
                             ("サブエージェントの費用", ecost, "usd"),
                             ("同時に動いた最大の数", [max_overlap(cs) for cs in eg.values()], "n")):
        d = dist(vals)
        L.append(f"| {name} | {d['n']} | " + " | ".join(fmt(d[k], kind) for k in ("sum", "mean", "p50", "p75", "p90", "p99", "max")) + " |")
    L.append("")
    nb = by(list(eg.values()), lambda cs: bucket(len(cs), [5, 10, 20, 50, 100, 200]))
    L += ["| Epic のサブエージェントの数 | Epic の数 | 費用 | 費用の割合 | 1 件の平均 |", "|---|---:|---:|---:|---:|"]
    for k in sorted(nb):
        css = [c for cs in nb[k] for c in cs]
        u = sum(c["usd"] for c in css)
        L.append(f"| {k[3:]} | {len(nb[k])} | ${u:,.0f} | {u / total:.0%} | ${u / len(css):,.2f} |")
    L.append("")
    # Workflow の実行ごと
    runs = by(wf, lambda c: (c["project"], c["epic"], c["parent_session"], c["wf_run"]))
    L += ["### 1.5 Workflow の実行ごと", ""]
    L += ["| | 実行の数 | 合計 | 平均 | 中央 | p75 | p90 | p99 | 最大 |", "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    rpe = collections.Counter((k[0], k[1]) for k in runs)
    for name, vals, kind in (("1 実行のサブエージェント（期間の中の会話）", [len(v) for v in runs.values()], "n"),
                             ("1 実行の費用", [sum(c["usd"] for c in v) for v in runs.values()], "usd"),
                             ("1 実行の時間（分、記録の durationMs）", [((v[0]["wf_meta"] or {}).get("durationMs") or 0) / 60000 for v in runs.values()], "n"),
                             ("1 Epic の実行の数", list(rpe.values()), "n")):
        d = dist(vals)
        L.append(f"| {name} | {d['n']} | " + " | ".join(fmt(d[k], kind) for k in ("sum", "mean", "p50", "p75", "p90", "p99", "max")) + " |")
    L.append("")
    L += ["費用の上位 15 の実行:", "", "| Project | Epic | サブエージェント | 費用 | 1 件の平均 | 要求の平均 | 既定のモデル | Sonnet の会話 | 時間（分） |",
          "|---|---:|---:|---:|---:|---:|---|---:|---:|"]
    for (p, e, _s, _w), v in sorted(runs.items(), key=lambda x: -sum(c["usd"] for c in x[1]))[:15]:
        u = sum(c["usd"] for c in v)
        wm = v[0]["wf_meta"] or {}
        L.append(f"| {p} | {e} | {len(v)} | ${u:,.0f} | ${u / len(v):,.2f} | {sum(c['requests'] for c in v) / len(v):,.1f} | "
                 f"{wm.get('defaultModel', '?')} | {sum(1 for c in v if 'sonnet' in c['model'])} | {(wm.get('durationMs') or 0) / 60000:,.0f} |")
    L.append("")
    rb = by(list(runs.values()), lambda v: bucket(len(v), [5, 10, 20, 40, 80]))
    L += ["| 1 実行のサブエージェントの数 | 実行の数 | 費用 | 費用の割合 | 1 件の平均 |", "|---|---:|---:|---:|---:|"]
    for k in sorted(rb):
        css = [c for v in rb[k] for c in v]
        u = sum(c["usd"] for c in css)
        L.append(f"| {k[3:]} | {len(rb[k])} | ${u:,.0f} | {u / total:.0%} | ${u / len(css):,.2f} |")
    L.append("")

    L += ["## 2. 型ごと", ""]
    pre = lambda c: c["launcher"] + " / "
    L += group_table("2.1 サブエージェントの種類（Agent は subagent_type、Workflow は meta.json の agentType）",
                     sorted_groups(by(convs, lambda c: pre(c) + c["subagent_type"])), total)
    L += group_table("2.2 モデル（会話で一番多く使ったモデル）", sorted_groups(by(convs, lambda c: pre(c) + c["model"])), total)
    L += group_table("2.3 Agent の呼び出しの model の指定", sorted_groups(by(ag, lambda c: (c["call"] or {}).get("model_param", "（つながらない）"))), total)
    L += group_table("2.4 Project × モデル", sorted_groups(by(convs, lambda c: f"{c['project']} / {c['model']}")), total)
    L += group_table("2.5 初回の文脈の大きさ", sorted_groups(by(convs, lambda c: bucket(c["first_ctx"], [15000, 20000, 30000, 60000], " tok")), True), total)
    L += group_table("2.6 要求の数", sorted_groups(by(convs, lambda c: bucket(c["requests"], [3, 6, 11, 21, 41, 81])), True), total)
    L += group_table("2.7 最大の文脈", sorted_groups(by(convs, lambda c: bucket(c["max_ctx"], [50000, 100000, 150000, 200000, 300000], " tok")), True), total)
    L += group_table("2.8 Agent の prompt の文字数（親の呼び出し）", sorted_groups(by(ag, lambda c: bucket((c["call"] or {}).get("prompt_chars", -1), [1000, 2000, 4000, 8000], " 字") if c["call"] else "（つながらない）"), True), total)
    L += group_table("2.9 Agent を 1 応答で並べた数（親の同じ要求の Agent の数）", sorted_groups(by(ag, lambda c: bucket((c["call"] or {}).get("batch", 0), [2, 3, 5, 9]) if c["call"] else "（つながらない）"), True), total)
    L += group_table("2.10 Agent の worktree の隔離・バックグラウンド・入れ子", sorted_groups(by(ag, lambda c: f"worktree={'あり' if c['worktree'] else 'なし'} / 裏={'あり' if (c['call'] or {}).get('run_in_background') else 'なし'} / 親={'サブエージェント' if c['nested'] else 'Epic Agent'}")), total)
    L += group_table("2.11 続いた時間", sorted_groups(by(convs, lambda c: bucket(c["minutes"], [1, 2, 5, 10, 20], " 分")), True), total)
    L += group_table("2.12 道具の使い方の型", sorted_groups(by(convs, lambda c: pre(c) + profile(c))), total)
    small = [c for c in convs if c["requests"] <= 5]
    L += group_table("2.13 要求 5 以下（小さな調べ）", sorted_groups(by(small, lambda c: pre(c) + bucket(c["max_ctx"], [30000, 60000, 100000], " tok（最大の文脈）")), True), total)
    srt = sorted(convs, key=lambda c: -c["usd"])
    L += group_table("2.14 費用の上位 10% と残り", [("上位 10%", srt[:len(convs) // 10]), ("残り 90%", srt[len(convs) // 10:])], total)

    # 道具
    tu, tn, tc, gr, gn = (collections.Counter() for _ in range(5))
    for c in convs:
        n = sum(c["tools"].values()) or 1
        for k, v in c["tools"].items():
            tn[k] += v
            tu[k] += c["usd"] * v / n
            tc[k] += 1
        for k, v in c["growth"].items():
            gr[k] += v
            gn[k] += c["growth_n"].get(k, 0)
    L += ["### 2.15 道具（呼んだ回数・使った会話の数・費用を呼び出しの数で割り当てた分・結果で文脈が伸びた量）", "",
          "| 道具 | 回数 | 使った会話 | 割り当てた費用 | 伸びの合計 | 1 回の伸びの平均 | 伸びの割合 | 伸びの費用（書き込み+後の読み出し） |", "|---|---:|---:|---:|---:|---:|---:|---:|"]
    gu = collections.Counter()
    for c in convs:
        gu.update(c["growth_usd"])
    gtot = sum(gr.values()) or 1
    for k, v in tu.most_common(25):
        L.append(f"| {k} | {tn[k]:,} | {tc[k]:,} | ${v:,.0f} | {gr[k] / 1e6:,.1f}M | {gr[k] / gn[k] / 1000 if gn[k] else 0:,.1f}k | {gr[k] / gtot:.0%} | ${gu[k]:,.0f} |")
    L.append("")
    rg = [g for c in convs for g in c["read_growth"]]
    d = dist(rg)
    L += ["", "Read 1 回の結果で文脈が伸びた量（Read だけを呼んだ応答の次の要求で数えた）:", "",
          "| 群 | 回数 | 合計 | 平均 | 中央 | p75 | p90 | p99 | 最大 |", "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for name, cs in (("全体", convs), ("Agent", ag), ("Workflow", wf)):
        d = dist([g for c in cs for g in c["read_growth"]])
        if d["n"]:
            L.append(f"| {name} | {d['n']:,} | " + " | ".join(fmt(d[k], "tok") for k in ("sum", "mean", "p50", "p75", "p90", "p99", "max")) + " |")
    rb2 = collections.Counter(bucket(g, [2000, 5000, 10000, 20000, 40000], " tok") for g in rg)
    rs2 = collections.Counter()
    for g in rg:
        rs2[bucket(g, [2000, 5000, 10000, 20000, 40000], " tok")] += g
    L += ["", "| Read 1 回の伸び | 回数 | 伸びの合計 | 伸びの割合 |", "|---|---:|---:|---:|"]
    for k in sorted(rb2):
        L.append(f"| {k[3:]} | {rb2[k]:,} | {rs2[k] / 1e6:,.1f}M | {rs2[k] / (sum(rg) or 1):.0%} |")
    bt = collections.Counter()
    for c in convs:
        bt.update(c["read_blocks"])
    L += ["", "Read の結果のブロックの種類（型の名前だけ）: " + "・".join(f"{k} {v:,}" for k, v in bt.most_common()), ""]
    per_conv = [len(c["read_growth"]) for c in convs]
    L.append(f"1 会話の Read の回数（Read だけの応答の分）: 平均 {sum(per_conv) / len(per_conv):.1f}、中央 {q(per_conv, .5):.0f}、p90 {q(per_conv, .9):.0f}")
    L.append("")
    for name, cs in (("Agent", ag), ("Workflow", wf)):
        u = sum(c["growth_usd"].get("Read", 0) for c in cs)
        L.append(f"- Read の伸びの費用（{name}）: ${u:,.0f}（その群の費用の {u / sum(c['usd'] for c in cs):.0%}）")
    L.append("")
    L.append(f"伸びの合計 {gtot / 1e6:,.1f}M トークン（書き込み {sum(c['tok_write'] for c in convs) / 1e6:,.1f}M のうち、道具の結果で伸びた分の目安。残りは初回・自分の出力・書き直し）。")
    L.append("")
    return L


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--projects", default=os.path.expanduser("~/.ccc2/accounts/max_plan/claude/projects"))
    ap.add_argument("--start", default="2026-11-24")
    ap.add_argument("--end", default="2026-12-08")
    ap.add_argument("--out-dir", default=".shared/cost-analysis/d1")
    a = ap.parse_args()
    t0 = dt.datetime.fromisoformat(a.start).replace(tzinfo=analyze.JST)
    t1 = dt.datetime.fromisoformat(a.end).replace(tzinfo=analyze.JST)
    convs, calls, linked, epic_sessions, wf_calls = collect(pathlib.Path(a.projects), t0, t1)
    out = pathlib.Path(a.out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "conversations.json").write_text(json.dumps(dict(period=[a.start, a.end], prices_per_mtok=analyze.PRICES,
                                                            conversations=convs), ensure_ascii=False, indent=1), encoding="utf-8")
    (out / "tables.md").write_text("\n".join(tables(convs, calls, linked, epic_sessions, wf_calls)) + "\n", encoding="utf-8")
    print(f"-> {out}/conversations.json, tables.md ({len(convs)} 会話)", file=sys.stderr)


if __name__ == "__main__":
    main()
