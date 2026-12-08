"""プロンプトのキャッシュ（1 時間の保持）が、止まった時間・入力の種類でどう効くかを、会話の記録の usage から数える（Epic #223）。

中身の文は出さない。出すのは件数・トークン数・USD・分・入力の種類の名前・道具の名前だけ。

使い方（リポジトリの根で）:
  python3 -I scripts/cost-analysis/cache_ttl.py \
      --projects ~/.ccc2/accounts/max_plan/claude/projects \
      --start 2026-11-24 --end 2026-12-08 \
      --out .shared/cost-analysis/cache_ttl.json

確かめること（docs/ccc2-cache-keepalive.md 2 章）:
  1. 前の要求からの間（分）ごとに、キャッシュが当たったか（読み出し）・切れたか（書き直し）。保持が 60 分かを見る。
  2. 読み出しで時計が延びるか: 前の書き直しから 60 分を超えているのに、前の要求からは 60 分未満の要求が当たるか。
  3. 入力の種類（人間・[ccc]・裏の作業の知らせ・道具の結果…）ごとに、30〜60 分の間の後で当たるか。
  4. 延ばす上限ごとの損得（55 分ごとに 1 回読む。上限を超えて止まった分と、会話の最後の止まり〔その後に要求が無い〕は読むだけ損）。
"""

import argparse
import collections
import datetime as dt
import json
import pathlib
import sys

sys.dont_write_bytecode = True  # 作業ツリーに __pycache__ を残さない
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from analyze import classify_input, price_of, session_kind, strip_wrappers, text_of  # noqa: E402

# ccc2 がキャッシュを保つために送る入力（crates/ccc2/src/cache_keepalive.rs の PROMPT）
KEEPALIVE = "[ccc] keepalive"

GAP_BUCKETS = [0, 5, 30, 45, 50, 55, 58, 60, 62, 65, 90, 120, 240, 480, 10**9]
PING_EVERY = 50  # 分（docs/ccc2-cache-keepalive.md 2.2）
# 1 回の延ばす入力の回で増える分（入力の文と短い返事。トークン）。読み出しのほかにかかる。
PING_NEW_TOKENS = 150
PING_OUT_TOKENS = 30
# Epic Agent がこの道具を呼んだ後に止まったら、その状態で待っているとみなす（次の入力まで）
STATE_TOOLS = {
    "mcp__ccc2__report_done": "完了の報告の後",
    "mcp__ccc2__ask": "相談の答え待ち",
    "mcp__ccc2__review_request": "レビュー待ち",
    "mcp__ccc2__report_failed": "失敗の報告の後",
}


def parse_ts(s):
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00"))


def bucket(m):
    for lo, hi in zip(GAP_BUCKETS, GAP_BUCKETS[1:]):
        if lo <= m < hi:
            return f"{lo}-{hi if hi < 10**9 else ''}"
    return "?"


def load_requests(path):
    """要求の並び（Opus など主のモデルだけ）と、要求の前の入力の種類・前の応答の最後の道具。"""
    rows = []
    for line in open(path, encoding="utf-8"):
        if line.strip():
            try:
                rows.append(json.loads(line))
            except Exception:
                pass
    reqs = collections.OrderedDict()
    for i, d in enumerate(rows):
        if d.get("type") != "assistant":
            continue
        m = d.get("message") or {}
        u = m.get("usage")
        if not u or m.get("model") == "<synthetic>" or not d.get("timestamp"):
            continue
        rid = d.get("requestId") or m.get("id") or f"row{i}"
        r = reqs.get(rid)
        if r is None:
            r = reqs[rid] = dict(first=i, last=i, usage=u, model=m.get("model"), ts=parse_ts(d["timestamp"]), tools=[])
        r["last"] = i
        for b in m.get("content") or []:
            if isinstance(b, dict) and b.get("type") == "tool_use":
                r["tools"].append(b.get("name", ""))
    order = list(reqs.values())
    if not order:
        return [], rows
    # 主のモデル = 要求の数が一番多いモデル
    main_model = collections.Counter(r["model"] for r in order).most_common(1)[0][0]
    order = [r for r in order if r["model"] == main_model]
    return order, rows


def kind_of_text(text, role):
    if strip_wrappers(text).startswith(KEEPALIVE):
        return "keepalive"
    return classify_input(text, role)[0]


def input_kind(rows, lo, hi, role):
    """行 lo..hi の間で、要求を起こした最後の入力の種類。"""
    kind = None
    for i in range(lo, hi):
        d = rows[i]
        t = d.get("type")
        if t == "user":
            if d.get("isMeta"):
                continue
            c = (d.get("message") or {}).get("content")
            if isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c):
                kind = "道具の結果"
                continue
            origin = d.get("origin") or {}
            if origin.get("kind") == "task-notification":
                kind = "裏の作業の知らせ"
                continue
            if d.get("isCompactSummary"):
                kind = "圧縮"
                continue
            kind = kind_of_text(text_of(c), role)
        elif t == "attachment":
            a = d.get("attachment") or {}
            if a.get("type") == "queued_command":
                kind = kind_of_text(str(a.get("prompt") or ""), role)
        elif t == "system" and d.get("subtype") == "compact_boundary":
            kind = "圧縮"
    return kind or "?"


def cost_usd(u, p):
    cc = u.get("cache_creation") or {}
    w5 = cc.get("ephemeral_5m_input_tokens") or 0
    w1 = cc.get("ephemeral_1h_input_tokens") or 0
    if not cc:
        w1 = u.get("cache_creation_input_tokens") or 0
    return ((u.get("input_tokens") or 0) * p["inp"] + w5 * p["w5"] + w1 * p["w1h"]
            + (u.get("cache_read_input_tokens") or 0) * p["read"] + (u.get("output_tokens") or 0) * p["out"]) / 1e6


def ctx_of(u):
    return (u.get("input_tokens") or 0) + (u.get("cache_read_input_tokens") or 0) + (u.get("cache_creation_input_tokens") or 0)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--projects", required=True)
    ap.add_argument("--start", required=True)
    ap.add_argument("--end", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--every", type=int, default=PING_EVERY, help="延ばす入力の間（分）")
    ap.add_argument("--board", help="board.db（Epic の閉じた時刻で、Epic Agent の最後の止まりを切る。読むだけで開く）")
    a = ap.parse_args()
    every = a.every
    jst = dt.timezone(dt.timedelta(hours=9))
    t0 = dt.datetime.fromisoformat(a.start).replace(tzinfo=jst)
    t1 = dt.datetime.fromisoformat(a.end).replace(tzinfo=jst)
    projects = pathlib.Path(a.projects).expanduser()

    gaps = collections.defaultdict(lambda: collections.Counter())  # (role, bucket) -> hit/miss
    by_input = collections.defaultdict(lambda: collections.Counter())  # (role, kind) -> hit/miss（30〜60 分）
    refresh = collections.Counter()  # 読み出しで延びるか
    idle = []  # 55 分以上の止まり: dict(role, gap, ctx, rewrite_usd, read_usd, last_tool, input)
    tails = []  # 会話の最後の止まり（その後に要求が無い）: dict(role, gap, ctx, last_tool)
    ttl_kinds = collections.Counter()
    main_sessions = []
    keepalive = collections.defaultdict(lambda: collections.Counter())  # role -> 回数・当たり・USD
    finished = {}
    if a.board:
        import sqlite3
        con = sqlite3.connect(f"file:{pathlib.Path(a.board).expanduser()}?mode=ro", uri=True)
        for eid, fin in con.execute("select id, finished_at from epics where finished_at is not null"):
            finished[eid] = dt.datetime.fromtimestamp(fin / 1000 if fin > 10**11 else fin, dt.timezone.utc)
        con.close()

    for path in sorted(projects.glob("*/*.jsonl")):
        kind, _epic, _proj = session_kind(path, projects)
        if kind not in ("main", "epic"):
            continue
        order, rows = load_requests(path)
        if not order:
            continue
        p = price_of(order[0]["model"])
        if kind == "main":
            main_sessions.append((order[0]["ts"], order[-1]["ts"], ctx_of(order[-1]["usage"]), order[-1]["tools"][-1:] or ["(文)"]))
        last_write_at = order[0]["ts"]  # 文脈の大部分を最後に書いた時刻
        state = "作業の後"
        for prev, r in zip(order, order[1:]):
            ik = input_kind(rows, prev["last"] + 1, r["first"], "main" if kind == "main" else "epic")
            prev_state = state
            if ik != "道具の結果":
                state = "作業の後"
            for tname in r["tools"]:
                st_ = STATE_TOOLS.get(tname)
                if st_:
                    state = st_
            if not (t0 <= r["ts"] < t1):
                continue
            u = r["usage"]
            cc = u.get("cache_creation") or {}
            if cc.get("ephemeral_1h_input_tokens"):
                ttl_kinds["1h"] += 1
            if cc.get("ephemeral_5m_input_tokens"):
                ttl_kinds["5m"] += 1
            pctx = ctx_of(prev["usage"])
            ctx = ctx_of(u)
            writes = u.get("cache_creation_input_tokens") or 0
            read = u.get("cache_read_input_tokens") or 0
            gap = (r["ts"] - prev["ts"]).total_seconds() / 60
            rewrite = max(writes - max(ctx - pctx, 0), 0)
            if pctx < 20000:
                continue  # 起動の直後など、比べられない
            hit = read >= 0.8 * pctx
            miss = rewrite > 0.5 * pctx
            res = "hit" if hit else ("miss" if miss else "part")
            gaps[(kind, bucket(gap))][res] += 1
            if ik == "keepalive":
                ka = keepalive[kind]
                ka["n"] += 1
                ka[res] += 1
                ka["usd"] += cost_usd(u, p)
            if 30 <= gap < 60:
                by_input[(kind, ik)][res] += 1
            # 読み出しで延びるか: 最後の書き直しから 60 分を超え、前の要求からは 60 分未満
            since_write = (r["ts"] - last_write_at).total_seconds() / 60
            if gap < 60 and since_write >= 60:
                refresh[(kind, "書き直しから60分超・間60分未満", res)] += 1
                if since_write >= 180:
                    refresh[(kind, "書き直しから180分超・間60分未満", res)] += 1
            if miss:
                last_write_at = r["ts"]
            if gap >= every:
                idle.append(dict(role=kind, gap=gap, ctx=pctx, res=res, input=ik, state=prev_state,
                                 last_tool=(prev["tools"][-1] if prev["tools"] else "(文)"),
                                 rewrite_usd=rewrite * p["w1h"] / 1e6, read_usd=pctx * p["read"] / 1e6))
        last = order[-1]
        if kind == "epic" and t0 <= last["ts"] < t1:
            end = min(t1, finished.get(_epic, t1))
            tails.append(dict(role=kind, ctx=ctx_of(last["usage"]), state=state,
                              last_tool=(last["tools"][-1] if last["tools"] else "(文)"),
                              gap=max((end - last["ts"]).total_seconds() / 60, 0)))

    # Main は会話が替わる（起動し直し）までを最後の止まりとする
    main_sessions.sort()
    for (s0, e0, ctx, lt), nxt in zip(main_sessions, main_sessions[1:] + [None]):
        if not (t0 <= e0 < t1):
            continue
        end = nxt[0] if nxt else t1
        tails.append(dict(role="main", ctx=ctx, last_tool=lt[0], gap=(end - e0).total_seconds() / 60))

    # 延ばす上限ごとの損得
    def pings_for(gap, cap_min):
        n = 0
        t = every
        while t <= cap_min and t < gap:
            n += 1
            t += every
        last_ping = (n * every) if n else 0
        covered = n > 0 and gap < last_ping + 60
        return n, covered

    caps = {}
    po = price_of("claude-opus-5-5")
    ping_extra = (PING_NEW_TOKENS * po["w1h"] + PING_OUT_TOKENS * po["out"]) / 1e6
    # 方針: (名前, 役割, 延ばさない状態)
    policies = [
        ("main", "main", set()),
        ("epic:すべての状態", "epic", set()),
        ("epic:完了・失敗の報告の後は延ばさない", "epic", {"完了の報告の後", "失敗の報告の後"}),
    ]
    for name, role, skip in policies:
        rows_ = []
        for cap_h in [0, 1, 1.5, 2, 3, 4, 5, 6, 8, 10, 12, 16, 24]:
            cap = cap_h * 60
            saved = spent = 0.0
            n_cov = n_ping = 0
            for g in idle:
                if g["role"] != role or g["state"] in skip:
                    continue
                n, cov = pings_for(g["gap"], cap)
                spent += n * (g["ctx"] * po["read"] / 1e6 + ping_extra)
                n_ping += n
                if cov and g["res"] != "hit":
                    saved += max(g["rewrite_usd"] - g["read_usd"], 0)
                    n_cov += 1
            tail_usd = 0.0
            for g in tails:
                if g["role"] != role or g.get("state") in skip:
                    continue
                n, _ = pings_for(g["gap"], cap)
                tail_usd += n * (g["ctx"] * po["read"] / 1e6 + ping_extra)
                n_ping += n
            rows_.append(dict(cap_h=cap_h, covered=n_cov, pings=n_ping, saved=round(saved, 2),
                              ping_usd=round(spent, 2), tail_usd=round(tail_usd, 2),
                              net=round(saved - spent - tail_usd, 2)))
        caps[name] = rows_

    idle_summary = collections.defaultdict(lambda: collections.Counter())
    for g in idle:
        k = (g["role"], bucket(g["gap"]), g["res"])
        idle_summary[k]["n"] += 1
        idle_summary[k]["rewrite_usd"] += g["rewrite_usd"]
    last_tool = collections.Counter((g["role"], g["last_tool"], g["res"]) for g in idle)
    tail_tools = collections.Counter((g["role"], g["last_tool"]) for g in tails)
    idle_state = collections.defaultdict(lambda: collections.Counter())
    for g in idle:
        k = (g["role"], g["state"], g["res"])
        idle_state[k]["n"] += 1
        idle_state[k]["rewrite_usd"] += g["rewrite_usd"]
        idle_state[k]["gap_min_sum"] += g["gap"]
    tail_state = collections.defaultdict(lambda: collections.Counter())
    for g in tails:
        k = (g["role"], g.get("state", "-"))
        tail_state[k]["n"] += 1
        tail_state[k]["gap_min_sum"] += g["gap"]

    out = dict(
        period=[a.start, a.end],
        ttl_kinds=dict(ttl_kinds),
        gaps={f"{k[0]}|{k[1]}": dict(v) for k, v in sorted(gaps.items(), key=lambda x: (x[0][0], int(x[0][1].split("-")[0])))},
        refresh={"|".join(k): v for k, v in sorted(refresh.items())},
        by_input_30_60={f"{k[0]}|{k[1]}": dict(v) for k, v in sorted(by_input.items())},
        idle={"|".join(k): {"n": v["n"], "rewrite_usd": round(v["rewrite_usd"], 2)} for k, v in sorted(idle_summary.items())},
        idle_last_tool={"|".join(k): v for k, v in sorted(last_tool.items(), key=lambda x: -x[1])},
        keepalive={k: {kk: round(vv, 2) for kk, vv in v.items()} for k, v in keepalive.items()},
        idle_state={"|".join(k): {kk: round(vv, 2) for kk, vv in v.items()} for k, v in sorted(idle_state.items())},
        tail_state={"|".join(k): {kk: round(vv, 1) for kk, vv in v.items()} for k, v in sorted(tail_state.items())},
        tails=dict(n={r: sum(1 for g in tails if g["role"] == r) for r in ("main", "epic")},
                   last_tool={"|".join(k): v for k, v in sorted(tail_tools.items(), key=lambda x: -x[1])}),
        caps=caps,
        assumptions=dict(ping_every_min=every, ping_new_tokens=PING_NEW_TOKENS, ping_out_tokens=PING_OUT_TOKENS),
    )
    pathlib.Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    pathlib.Path(a.out).write_text(json.dumps(out, ensure_ascii=False, indent=1))
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
