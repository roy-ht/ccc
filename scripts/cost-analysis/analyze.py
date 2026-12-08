"""ccc2 のオーケストレーションが LLM の費用に足している分を、Claude Code の会話の記録 (jsonl) から数える。

中身の文は出さない。出すのは件数・トークン数・定価に直した USD と、道具の名前・知らせの種類の名前・Epic の番号だけ。

使い方（リポジトリの根で）:
  python3 -I scripts/cost-analysis/analyze.py \
      --projects ~/.ccc2/accounts/max_plan/claude/projects \
      --start 2026-11-24 --end 2026-12-08 \
      --out .shared/cost-analysis/analysis.json

期間は JST の日付で、start の 0 時から end の 0 時まで（end は含まない）。要求の時刻で絞る。

数え方（詳しくは docs/ccc2-cost-analysis.md）
- 要求ごとの費用 = input×入力の単価 + 5 分の書き込み×1.25 倍 + 1 時間の書き込み×2 倍 + cache read×読み出しの単価 + output×出力の単価
- 3 つの見方で同じ費用を分ける:
  1. きっかけ（trigger）: 要求を、その前の最後の入力（人間の発言・[ccc] の知らせ・フォームの答え…）に割り当てる。
     「知らせ 1 回を処理するのにいくらかかったか」が分かる。
  2. 呼んだ道具（purpose）: 要求を、その応答で呼んだ道具に割り当てる（複数なら等分。道具を呼ばない応答は「文の返事」）。
  3. 文脈の中身（content）: 要求の文脈の増えた分（前の要求との差）を、その間に入った物（道具の結果・入力・自分の出力）に
     文字数の比で割り当て、その物が入ってから圧縮・会話の終わりまでの間に読み直された量（cache read）と、書き込みの費用を足す。
     キャッシュが切れて書き直した分（差より大きい書き込み）は「キャッシュの書き直し」として別に数える。
"""

import argparse
import collections
import datetime as dt
import json
import os
import pathlib
import re
import sys

# 定価（USD / 100 万トークン）。claude-api のスキルの価格表（2026-11-03 時点）から。
# 書き込みは 5 分 = 入力の 1.25 倍、1 時間 = 入力の 2 倍。
PRICES = {
    "claude-opus-5-5": dict(inp=4.0, w5=5.0, w1h=8.0, read=0.20, out=20.0),
    "claude-sonnet-5-5": dict(inp=2.0, w5=2.5, w1h=4.0, read=0.10, out=10.0),
    "claude-haiku-5-5": dict(inp=0.10, w5=0.125, w1h=0.20, read=0.01, out=0.50),
}
DEFAULT_PRICE = "claude-opus-5-5"
JST = dt.timezone(dt.timedelta(hours=9))

# Main session への知らせの 1 行の種類（crates/ccc2/src/orchestrator/notify.rs の形）
LINE_KINDS = [
    ("完了の報告", re.compile(r"の完了の報告（")),
    ("マージの結果", re.compile(r"の成果のマージ: ")),
    ("相談", re.compile(r"^- 相談 msg #")),
    ("人間の質問", re.compile(r"^- 人間からの質問 msg #")),
    ("要判断", re.compile(r"^- 要判断（")),
    ("レビュー依頼", re.compile(r"から人間へのレビュー依頼: ")),
    ("人間の判断", re.compile(r"^- 人間の判断（")),
    ("失敗", re.compile(r"が失敗: ")),
    ("取り込み（ccc2 の記録）", re.compile(r"^- 取り込みが済んだ")),
    ("GitHub の知らせ", re.compile(r"^- GitHub: ")),
    ("worktree の片付け", re.compile(r"^- worktree ")),
]
# Epic Agent への [ccc] の入力の種類
EPIC_INPUT_KINDS = [
    ("起動の入力", re.compile(r"^Task Board の Epic #\d+")),
    ("Main からの指示", re.compile(r"^\[ccc\] Main session からの指示")),
    ("人間からの指示", re.compile(r"^\[ccc\] 人間からの指示")),
    ("相談への答え", re.compile(r"^\[ccc\] 相談への答え")),
    ("レビューの結果", re.compile(r"^\[ccc\] レビュー #")),
    ("Task・完了条件の追加", re.compile(r"^\[ccc\] Main session が(Task|完了条件)")),
    ("再開・やり直し", re.compile(r"^\[ccc\] .*(再開|やり直|開き直)")),
    ("認証のやり直し", re.compile(r"^\[ccc\] 認証")),
]

CCC2 = "mcp__ccc2__"
EPIC_DIR = re.compile(r"-worktrees-(.+)-[0-9a-f]{6}-epic-(\d+)")
EPIC_REF = re.compile(r"Epic #(\d+)")


def price_of(model):
    return PRICES.get(model) or PRICES[DEFAULT_PRICE]


def cost_parts(u, model):
    p = price_of(model)
    cc = u.get("cache_creation") or {}
    w1h = cc.get("ephemeral_1h_input_tokens", 0) or 0
    w5 = cc.get("ephemeral_5m_input_tokens")
    if w5 is None:
        w5 = (u.get("cache_creation_input_tokens", 0) or 0) - w1h
    inp = u.get("input_tokens", 0) or 0
    cr = u.get("cache_read_input_tokens", 0) or 0
    out = u.get("output_tokens", 0) or 0
    return {
        "input": inp * p["inp"] / 1e6,
        "write": (w5 * p["w5"] + w1h * p["w1h"]) / 1e6,
        "read": cr * p["read"] / 1e6,
        "output": out * p["out"] / 1e6,
    }, dict(input=inp, w5=w5, w1h=w1h, read=cr, output=out)


def text_of(content):
    if isinstance(content, str):
        return content
    out = []
    if isinstance(content, list):
        for b in content:
            if not isinstance(b, dict):
                continue
            t = b.get("type")
            if t == "text":
                out.append(b.get("text", ""))
            elif t == "tool_result":
                out.append(text_of(b.get("content")))
            elif t == "tool_reference":
                out.append(" " * 400)  # 道具の定義（中身は記録に無い。おおよその大きさ）
    return "".join(out)


def strip_wrappers(t):
    t = re.sub(r"<system-reminder>.*?</system-reminder>", "", t, flags=re.S)
    t = re.sub(r"</?pasted_content[^>]*>", "", t)
    return t.strip()


def classify_input(t, role):
    """入力（人間・ccc2 から）の種類。中身は返さない。"""
    s = strip_wrappers(t)
    if s.startswith("<task-notification>"):
        return "裏の作業の知らせ", []
    if s.startswith("<command-") or s.startswith("<local-command"):
        return "コマンド", []
    if role == "main":
        if s.startswith("[ccc]"):
            body = re.sub(r"^\[ccc\] (\[Project: [^\]]*\] )?", "", s)
            if body.startswith("Task Board からの知らせ"):
                kinds = []
                for line in body.split("\n")[1:]:
                    if not line.startswith("- "):
                        continue
                    k = next((n for n, rx in LINE_KINDS if rx.search(line)), "そのほかの知らせ")
                    kinds.append(k)
                return "知らせ", kinds or ["そのほかの知らせ"]
            if body.startswith("フォーム F"):
                return "フォームの答え", []
            if "決まりごと" in body[:40]:
                return "決まりごとの変更", []
            return "そのほかの [ccc]", []
        return "人間の発言", []
    # Epic Agent / サブエージェント
    for n, rx in EPIC_INPUT_KINDS:
        if rx.search(s):
            return n, []
    if s.startswith("[ccc]"):
        return "そのほかの [ccc]", []
    return "人間・親からの入力", []


def tool_category(name):
    if name.startswith(CCC2):
        return name[len(CCC2):]
    if name.startswith("mcp__"):
        return "MCP(ccc2 以外)"
    return name


def session_kind(path: pathlib.Path, projects: pathlib.Path):
    rel = path.relative_to(projects)
    top = rel.parts[0]
    sub = "subagents" in rel.parts
    if top.endswith("-max-plan-main"):
        return ("main_sub" if sub else "main"), None, None
    m = EPIC_DIR.search(top)
    if m:
        return ("epic_sub" if sub else "epic"), int(m.group(2)), m.group(1)
    return "other", None, None


def new_acc():
    return collections.defaultdict(lambda: collections.Counter())


class Stats:
    def __init__(self):
        self.files = collections.Counter()
        self.total = new_acc()  # kind -> Counter(usd, tokens...)
        self.by_model = new_acc()
        self.trigger = new_acc()  # (kind, trigger) -> ...
        self.notice_lines = collections.Counter()
        self.purpose = new_acc()
        self.content = new_acc()
        self.per_epic = new_acc()  # epic -> Counter
        self.main_turns = []  # Main のきっかけごとの費用（H1 用）
        self.epic_input_first = new_acc()  # [ccc] の入力の直後 1 要求
        self.epic_orientation = new_acc()
        self.main_epic_share = collections.Counter()  # Main の費用の Epic ごとの割り当て
        self.ccc2_results = new_acc()  # 道具の結果の大きさ（文字）と重なり
        self.cache_gaps = collections.Counter()
        self.sessions_per_epic = collections.defaultdict(set)
        self.base = new_acc()  # 起動時の文脈の内訳（文字数）
        self.compactions = collections.Counter()
        self.requests_ctx = collections.defaultdict(list)
        self.calls = []
        self.mgmt_only = new_acc()
        self.rewrites = new_acc()
        self.per_project = new_acc()


def add(c: collections.Counter, parts, toks, n=1.0):
    for k, v in parts.items():
        c["usd_" + k] += v * n
    c["usd"] += sum(parts.values()) * n
    for k, v in toks.items():
        c["tok_" + k] += v * n
    c["requests"] += n


def shingle_dup_ratio(text, k=12):
    """k 文字の断片のうち、同じ結果の中で 2 回目以降に出たものの割合（重なりの目安）。"""
    s = re.sub(r"\s+", " ", text)
    if len(s) < k * 2:
        return 0.0, 0
    seen = set()
    dup = 0
    n = 0
    for i in range(0, len(s) - k + 1, 4):
        g = s[i : i + k]
        n += 1
        if g in seen:
            dup += 1
        seen.add(g)
    return dup / n, n


def epic_get_sections(text):
    """epic_get の結果を見出し（## …）ごとの文字数に分ける。見出しの名前は ccc2 の定型（件数は外す）。
    「やり取り」は、行の頭の種類の札（[報告] など）と書き手（main・ccc・epic）ごとにも数える。"""
    out = collections.Counter()
    cur = "頭の欄"
    msg_kind = "?"
    for line in text.split("\n"):
        if line.startswith("## "):
            cur = re.sub(r"（.*?）|\(.*?\)", "", line[3:]).strip()
            if cur not in SECTION_NAMES:
                cur = "（goal の中の見出し）"
        out[cur] += len(line) + 1
        if cur == "やり取り":
            m = re.match(r"- msg #\d+ \[([^\]]{1,12})\] ([\w-]+):", line)
            if m:
                who = m.group(2)
                who = "main" if who == "main" else "ccc" if who == "ccc" else "epic" if who.startswith("epic") else "その他"
                msg_kind = m.group(1) + "/" + who
            out["やり取り:" + msg_kind] += len(line) + 1
    return out


SECTION_NAMES = {"目的", "完了条件", "結果", "Task", "成果物", "再開のための情報", "やり取り", "人間が決めること", "レビュー依頼",
                 "Epic の成果", "マージ: 片付いていない成果", "この Project の追加の指示"}


def analyze_file(path, kind, epic, st: Stats, t0, t1, proj=None):
    try:
        rows = [json.loads(l) for l in open(path, encoding="utf-8") if l.strip()]
    except Exception:
        return
    role = "main" if kind.startswith("main") else "epic"
    # 要求をまとめる（同じ requestId の複数の行）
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
            r = reqs[rid] = dict(first=i, last=i, usage=u, model=m.get("model"), ts=d.get("timestamp"), tools=[], out_chars=0)
        r["last"] = i
        if (u.get("output_tokens") or 0) >= (r["usage"].get("output_tokens") or 0):
            r["usage"] = u
        for b in m.get("content") or []:
            if isinstance(b, dict) and b.get("type") == "tool_use":
                r["tools"].append((b.get("name", ""), b.get("id"), b.get("input") or {}))
    if not reqs:
        return
    order = list(reqs.values())
    req_at_row = {}
    for idx, r in enumerate(order):
        req_at_row[r["first"]] = idx

    def in_period(r):
        ts = r["ts"]
        if not ts:
            return False
        t = dt.datetime.fromisoformat(ts.replace("Z", "+00:00"))
        return t0 <= t < t1

    if not any(in_period(r) for r in order):
        return
    st.files[kind] += 1
    if kind == "epic":
        st.sessions_per_epic[epic].add((order[0]["ts"] or "", path.stem))

    # 道具の id -> 名前
    tool_names = {}
    tool_inputs = {}
    req_ts_of_tool = {}
    for r in order:
        for n, tid, inp in r["tools"]:
            tool_names[tid] = n
            tool_inputs[tid] = inp if isinstance(inp, dict) else {}
            req_ts_of_tool[tid] = r["ts"]
    ccc2_calls = []  # (row, tool, input, chars, sections, ts)

    # 行ごとの「入った物」を集める: (行, 区分, 文字数)
    items = []  # (row, category, chars, text_for_dup)
    triggers = {}  # row -> (trigger_kind, line_kinds, epics)
    compact_rows = set()
    for i, d in enumerate(rows):
        t = d.get("type")
        if t == "system" and d.get("subtype") == "compact_boundary":
            compact_rows.add(i)
            continue
        if t == "attachment":
            a = d.get("attachment") or {}
            at = a.get("type")
            if at == "queued_command":
                txt = str(a.get("prompt") or "")
                k, lines = classify_input(txt, role)
                triggers[i] = (k, lines, [int(x) for x in EPIC_REF.findall(txt)])
                items.append((i, "入力:" + k, len(txt), None))
            else:
                items.append((i, "添付:" + str(at), len(json.dumps(a, ensure_ascii=False)), None))
            continue
        if t != "user":
            continue
        m = d.get("message") or {}
        c = m.get("content")
        if d.get("isCompactSummary"):
            items.append((i, "圧縮の要約", len(text_of(c)), None))
            continue
        if isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "tool_result" for b in c):
            for b in c:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    tid = b.get("tool_use_id")
                    name = tool_names.get(tid, "?")
                    txt = text_of(b.get("content"))
                    if name.startswith(CCC2):
                        secs = epic_get_sections(txt) if name.endswith("epic_get") else None
                        ccc2_calls.append((i, name[len(CCC2):], tool_inputs.get(tid, {}), len(txt), secs, req_ts_of_tool.get(tid)))
                    items.append((i, "結果:" + tool_category(name), len(txt), txt if name.startswith(CCC2) else None))
            continue
        txt = text_of(c)
        if d.get("isMeta"):
            items.append((i, "メタ", len(txt), None))
            continue
        k, lines = classify_input(txt, role)
        triggers[i] = (k, lines, [int(x) for x in EPIC_REF.findall(txt)])
        items.append((i, "入力:" + k, len(txt), txt if txt.startswith("[ccc]") or "<pasted_content" in txt else None))

    # 区間（圧縮で切る）ごとの最後の要求の番号
    seg_of_req = []
    seg = 0
    cb = sorted(compact_rows)
    j = 0
    for r in order:
        while j < len(cb) and cb[j] < r["first"]:
            seg += 1
            j += 1
        seg_of_req.append(seg)
    seg_last = {}
    for idx, s in enumerate(seg_of_req):
        seg_last[s] = idx

    # ccc2 の結果の重なり（H3）
    for (row, cat, chars, txt) in items:
        if txt and cat.startswith("結果:"):
            ratio, n = shingle_dup_ratio(txt)
            g = st.ccc2_results[(role, cat[3:])]
            g["calls"] += 1
            g["chars"] += chars
            g["max"] = max(g["max"], chars)
            g["dup_weighted"] += ratio * chars
        elif txt and cat.startswith("入力:"):
            g = st.ccc2_results[(role, cat)]
            g["calls"] += 1
            g["chars"] += chars
            g["max"] = max(g["max"], chars)
            ratio, n = shingle_dup_ratio(txt)
            g["dup_weighted"] += ratio * chars

    # きっかけの割り当て
    trig_rows = sorted(triggers)
    cur = ("起動", [], [])
    tp = 0
    req_trigger = []
    for r in order:
        while tp < len(trig_rows) and trig_rows[tp] < r["first"]:
            cur = triggers[trig_rows[tp]]
            tp += 1
        req_trigger.append((cur, trig_rows[tp - 1] if tp else -1))

    # ccc2 の道具の呼び出しの記録（H1・H2 用。中身は持たない）
    for (row, name, inp, chars, secs, ts) in ccc2_calls:
        if not ts or not (t0 <= dt.datetime.fromisoformat(ts.replace("Z", "+00:00")) < t1):
            continue
        prev = [x for x in trig_rows if x < row]
        tk = triggers[prev[-1]] if prev else ("起動", [], [])
        ep = inp.get("epic_id", inp.get("epic"))
        st.calls.append(dict(role=role, kind=kind, session=path.stem[:8], row=row, ts=ts, tool=name,
                             epic=ep if isinstance(ep, int) else (int(ep) if isinstance(ep, str) and ep.isdigit() else epic),
                             view=inp.get("view"), chars=chars, trigger=tk[0], trigger_lines=tk[1], trigger_row=prev[-1] if prev else -1,
                             trigger_refs=tk[2], sections=dict(secs) if secs else None))

    # 要求ごとに費用・見方 1〜3
    prev_ctx = None
    prev_out = 0
    prev_seg = None
    prev_first = -1
    started_work = False
    item_ptr = 0
    items_sorted = sorted(items, key=lambda x: x[0])
    turn_acc = {}
    orient_done_session = False
    for idx, r in enumerate(order):
        u = r["usage"]
        parts, toks = cost_parts(u, r["model"])
        ctx = toks["input"] + toks["w5"] + toks["w1h"] + toks["read"]
        s = seg_of_req[idx]
        later = seg_last[s] - idx  # この要求の後、同じ区間で続く要求の数
        # この要求までに入った物
        new_items = []
        while item_ptr < len(items_sorted) and items_sorted[item_ptr][0] < r["first"]:
            if items_sorted[item_ptr][0] > prev_first:
                new_items.append(items_sorted[item_ptr])
            item_ptr += 1
        live = in_period(r)
        p = price_of(r["model"])
        if live:
            add(st.total[kind], parts, toks)
            add(st.by_model[(kind, r["model"])], parts, toks)
            if epic is not None:
                add(st.per_epic[(epic, kind)], parts, toks)
            add(st.per_project[(proj or "-", kind)], parts, toks)
            st.requests_ctx[kind].append(ctx)
        # --- 見方 3: 文脈の中身 ---
        writes = toks["w5"] + toks["w1h"]
        wprice = ((toks["w5"] * p["w5"] + toks["w1h"] * p["w1h"]) / writes) if writes else p["w5"]
        if prev_ctx is None or s != prev_seg or ctx < prev_ctx * 0.5:
            base_cat = "起動時の文脈" if prev_ctx is None else "圧縮後の文脈"
            if live:
                c = st.content[(kind, base_cat)]
                c["tokens"] += ctx
                c["usd"] += ctx * wprice / 1e6 + ctx * p["read"] * later / 1e6
                if base_cat == "圧縮後の文脈":
                    st.compactions[kind] += 1
        else:
            delta = max(ctx - prev_ctx, 0)
            rewrite = max(writes - delta, 0)
            if live and rewrite > 2000:
                c = st.content[(kind, "キャッシュの書き直し")]
                c["tokens"] += rewrite
                c["usd"] += rewrite * wprice / 1e6
                c["count"] += 1
                (tk_, _l, _r), _tr = req_trigger[idx]
                g = st.rewrites[(kind, tk_)]
                g["count"] += 1
                g["tokens"] += rewrite
                g["usd"] += rewrite * wprice / 1e6
                if idx > 0 and order[idx - 1]["ts"] and r["ts"]:
                    gap = (dt.datetime.fromisoformat(r["ts"].replace("Z", "+00:00")) - dt.datetime.fromisoformat(order[idx - 1]["ts"].replace("Z", "+00:00"))).total_seconds() / 60
                    b = ("4 時間以上" if gap >= 240 else "2〜4 時間" if gap >= 120 else "60〜120 分") if gap >= 60 else ("5〜60 分" if gap >= 5 else "5 分未満")
                    st.rewrites[(kind, "間:" + b)]["count"] += 1
                    st.rewrites[(kind, "間:" + b)]["usd"] += rewrite * wprice / 1e6
                # 書き直しの前の間（分）
            own = min(prev_out, delta)
            rest = delta - own
            if live:
                c = st.content[(kind, "自分の出力（文・道具の呼び出し・思考）")]
                c["tokens"] += own
                c["usd"] += own * min(wprice, p["w5"]) / 1e6 + own * p["read"] * later / 1e6
            tot_chars = sum(x[2] for x in new_items) or 0
            if live and rest > 0:
                if tot_chars == 0:
                    cats = [("不明", 1)]
                else:
                    cats = [(x[1], x[2] / tot_chars) for x in new_items]
                for cat, share in cats:
                    tk = rest * share
                    c = st.content[(kind, cat)]
                    c["tokens"] += tk
                    c["usd"] += tk * p["w5"] / 1e6 + tk * p["read"] * later / 1e6
                    c["read_tokens"] += tk * later
        prev_ctx, prev_out, prev_seg, prev_first = ctx, toks["output"], s, r["last"]
        if not live:
            continue
        # --- 見方 1: きっかけ ---
        (tk, lines, refs), trow = req_trigger[idx]
        key = (kind, tk)
        add(st.trigger[key], parts, toks)
        if lines:
            for ln in lines:
                add(st.trigger[(kind, "知らせ:" + ln)], parts, toks, 1.0 / len(lines))
        ta = turn_acc.setdefault(trow, dict(kind=tk, lines=lines, refs=set(refs), usd=0.0, requests=0, tools=collections.Counter()))
        ta["usd"] += sum(parts.values())
        ta["requests"] += 1
        for n, _, inp in r["tools"]:
            ta["tools"][tool_category(n)] += 1
            for kk in ("epic_id", "epic"):
                v = inp.get(kk) if isinstance(inp, dict) else None
                if isinstance(v, int):
                    ta["refs"].add(v)
                elif isinstance(v, str) and v.isdigit():
                    ta["refs"].add(int(v))
        # [ccc] の入力の直後の 1 要求（Epic の側で答え・指示を読む費用）
        if role == "epic" and trow >= 0 and ta["requests"] == 1:
            add(st.epic_input_first[(kind, tk)], parts, toks)
        # --- 見方 2: 呼んだ道具 ---
        names = [tool_category(n) for n, _, _ in r["tools"]]
        if names and all(n in MGMT_TOOLS for n in names):
            add(st.mgmt_only[(kind, "管理の道具だけの応答")], parts, toks)
        elif names and any(n in MGMT_TOOLS for n in names):
            add(st.mgmt_only[(kind, "管理の道具と作業の道具を同じ応答で")], parts, toks)
        if not names:
            add(st.purpose[(kind, "（文の返事・道具なし）")], parts, toks)
        else:
            for n in names:
                add(st.purpose[(kind, n)], parts, toks, 1.0 / len(names))
        # 起動の後、作業の道具を初めて呼ぶまで（Epic Agent の読み込み）
        if kind == "epic" and not started_work:
            if names and all(n in ("ToolSearch",) or (n in CCC2_ORIENT) for n in names):
                c = st.epic_orientation[(epic, path.stem)]
                add(c, parts, toks)
            elif names:
                started_work = True
    # Main のきっかけごとの記録
    if role == "main":
        for trow, ta in turn_acc.items():
            ta["refs"] = sorted(ta["refs"])
            ta["tools"] = dict(ta["tools"])
            ta["session"] = path.stem[:8]
            ta["sub"] = kind == "main_sub"
            st.main_turns.append(ta)


MGMT_TOOLS = {"task_update", "report_progress", "epic_handoff", "task_add", "artifact_add", "my_epic"}
CCC2_ORIENT = {"my_epic", "task_add", "task_update", "epic_handoff", "report_progress"}


def base_breakdown(path, role):
    """起動時の system と道具の定義の大きさ（文字）。ccc2 が足した部分を分ける。"""
    for l in open(path, encoding="utf-8"):
        if '"api-request-shape"' not in l:
            continue
        d = json.loads(l)
        sh = d.get("shape") or {}
        sys_txt = "".join(b.get("text", "") for b in sh.get("system", []))
        i = sys_txt.find("# あなたの役割")
        cc_part = sys_txt[:i] if i >= 0 else sys_txt
        ccc2_part = sys_txt[i:] if i >= 0 else ""
        tools = sh.get("tools", [])
        return {
            "system_claude_code_chars": len(cc_part),
            "system_ccc2_chars": len(ccc2_part),
            "builtin_tools_chars": sum(len(json.dumps(t, ensure_ascii=False)) for t in tools if not t.get("name", "").startswith("mcp__")),
            "mcp_tools_chars": sum(len(json.dumps(t, ensure_ascii=False)) for t in tools if t.get("name", "").startswith("mcp__")),
            "n_tools": len(tools),
        }
    return None


def orientation_summary(st):
    """起動の後の読み込み（my_epic・ToolSearch・Task の登録など、作業の道具を呼ぶ前）を、最初の起動と起動し直しに分ける。"""
    first = {e: min(v)[1] for e, v in st.sessions_per_epic.items() if v}
    out = collections.defaultdict(collections.Counter)
    for (e, stem), c in st.epic_orientation.items():
        k = "first" if first.get(e) == stem else "restart"
        out[k].update(c)
        out[k]["sessions"] += 1
    restarts = sum(max(len(v) - 1, 0) for v in st.sessions_per_epic.values())
    return {"first": dict(out["first"]), "restart": dict(out["restart"]), "restart_sessions": restarts, "epics": len(st.sessions_per_epic)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--projects", default=os.path.expanduser("~/.ccc2/accounts/max_plan/claude/projects"))
    ap.add_argument("--start", default="2026-11-24")
    ap.add_argument("--end", default="2026-12-08")
    ap.add_argument("--out", default=".shared/cost-analysis/analysis.json")
    a = ap.parse_args()
    t0 = dt.datetime.fromisoformat(a.start).replace(tzinfo=JST)
    t1 = dt.datetime.fromisoformat(a.end).replace(tzinfo=JST)
    projects = pathlib.Path(a.projects)
    st = Stats()
    files = sorted(projects.rglob("*.jsonl"))
    bases = collections.defaultdict(list)
    for n, f in enumerate(files):
        if f.stat().st_mtime < t0.timestamp():
            continue
        kind, epic, proj = session_kind(f, projects)
        if kind == "other":
            st.files["other(数えない)"] += 1
            continue
        analyze_file(f, kind, epic, st, t0, t1, proj)
        if kind in ("main", "epic"):
            b = base_breakdown(f, kind)
            if b:
                bases[kind].append(b)
        if n % 200 == 0:
            print(f"{n}/{len(files)}", file=sys.stderr)

    def ser(acc):
        out = []
        for k, v in acc.items():
            row = {"key": list(k) if isinstance(k, tuple) else k}
            row.update({kk: round(vv, 6) if isinstance(vv, float) else vv for kk, vv in v.items()})
            out.append(row)
        return out

    # Main の費用を Epic に割り当てる（きっかけごとに、参照した Epic に等分。参照なしは「共通」）
    share = collections.Counter()
    for ta in st.main_turns:
        if ta["refs"]:
            for e in ta["refs"]:
                share[e] += ta["usd"] / len(ta["refs"])
        else:
            share["共通"] += ta["usd"]
    ctx_stats = {}
    for k, v in st.requests_ctx.items():
        v = sorted(v)
        ctx_stats[k] = dict(n=len(v), mean=sum(v) / len(v), p50=v[len(v) // 2], p90=v[int(len(v) * 0.9)], max=v[-1])
    base_avg = {}
    for k, v in bases.items():
        base_avg[k] = {kk: sum(x[kk] for x in v) / len(v) for kk in v[0]}
        base_avg[k]["sessions"] = len(v)
    out = {
        "period": [a.start, a.end],
        "prices_per_mtok": PRICES,
        "files": dict(st.files),
        "total": ser(st.total),
        "by_model": ser(st.by_model),
        "trigger": ser(st.trigger),
        "purpose": ser(st.purpose),
        "content": ser(st.content),
        "per_epic": ser(st.per_epic),
        "epic_input_first": ser(st.epic_input_first),
        "epic_orientation": orientation_summary(st),
        "ccc2_results": ser(st.ccc2_results),
        "compactions": dict(st.compactions),
        "rewrites": ser(st.rewrites),
        "mgmt_only": ser(st.mgmt_only),
        "per_project": ser(st.per_project),
        "ccc2_calls": st.calls,
        "context_size": ctx_stats,
        "base_chars": base_avg,
        "sessions_per_epic": {str(k): len(v) for k, v in st.sessions_per_epic.items()},
        "main_share_by_epic": {str(k): round(v, 4) for k, v in share.items()},
        "main_turns": [
            {k: (round(v, 6) if isinstance(v, float) else v) for k, v in ta.items()} for ta in st.main_turns
        ],
    }
    pathlib.Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    pathlib.Path(a.out).write_text(json.dumps(out, ensure_ascii=False, indent=1), encoding="utf-8")
    print("->", a.out, file=sys.stderr)


if __name__ == "__main__":
    main()
