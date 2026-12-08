"""analyze.py の出力（analysis.json）から、報告（docs/ccc2-cost-analysis.md）に載せる数を出す。

使い方: python3 -I scripts/cost-analysis/summarize.py [.shared/cost-analysis/analysis.json] > .shared/cost-analysis/summary.txt
"""

import collections
import json
import statistics
import sys

A = json.load(open(sys.argv[1] if len(sys.argv) > 1 else ".shared/cost-analysis/analysis.json", encoding="utf-8"))


def rows(sec, kind):
    return {r["key"][1]: r for r in A[sec] if r["key"][0] == kind}


def usd(sec, kind, key, f="usd"):
    return rows(sec, kind).get(key, {}).get(f, 0.0)


TOT = {r["key"]: r for r in A["total"]}
T = {k: TOT.get(k, {}).get("usd", 0.0) for k in ("main", "main_sub", "epic", "epic_sub")}
MAIN = T["main"] + T["main_sub"]
ALL = sum(T.values())
EPIC_ONLY = T["epic"]


def p(*a):
    print(*a)


def pct(a, b):
    return f"{100 * a / b:.1f}%" if b else "-"


p("# 全体（定価に直した USD）")
for k, v in T.items():
    r = TOT.get(k, {})
    p(f"{k:9s} ${v:8.2f} 要求 {int(r.get('requests', 0)):6d}  read {r.get('tok_read', 0) / 1e6:7.1f}M  write {(r.get('tok_w5', 0) + r.get('tok_w1h', 0)) / 1e6:6.1f}M  out {r.get('tok_output', 0) / 1e6:5.1f}M  "
      f"[read ${r.get('usd_read', 0):.1f} write ${r.get('usd_write', 0):.1f} out ${r.get('usd_output', 0):.1f}]")
p(f"合計 ${ALL:.2f}  Main の割合 {pct(MAIN, ALL)}  （サブエージェントを除くと {pct(MAIN, MAIN + EPIC_ONLY)}）")
p("Project ごと:", {f"{r['key'][0]}/{r['key'][1]}": round(r["usd"], 1) for r in A["per_project"]})
p("文脈の大きさ:", {k: dict(mean=int(v["mean"]), p50=v["p50"], p90=v["p90"]) for k, v in A["context_size"].items()})
p("起動時の system と道具（文字）:", A["base_chars"])
p("圧縮:", A["compactions"])
n_epics = len({r["key"][0] for r in A["per_epic"] if r["key"][1] == "epic"})
p("期間に動いた Epic:", n_epics)

# ---- Main の内訳 ----
p("\n# Main: きっかけ（何に応えて使ったか）")
tr = rows("trigger", "main")
line_counts = collections.Counter()
turn_counts = collections.Counter()
for t in A["main_turns"]:
    if t.get("sub"):
        continue
    turn_counts[t["kind"]] += 1
    for ln in t["lines"]:
        line_counts[ln] += 1
for k, r in sorted(tr.items(), key=lambda x: -x[1]["usd"]):
    if k.startswith("知らせ:"):
        n = line_counts[k[4:]]
        p(f"  {k:28s} ${r['usd']:7.2f}  行 {n:4d}  1 行あたり ${r['usd'] / n if n else 0:.3f}  要求 {r['requests']:.0f}")
    else:
        n = turn_counts[k]
        p(f"  {k:28s} ${r['usd']:7.2f}  {pct(r['usd'], T['main'])}  回 {n:4d}  1 回あたり ${r['usd'] / n if n else 0:.3f}  要求 {r['requests']:.0f}")

p("\n# Main: 呼んだ道具（その応答の費用）")
pu = rows("purpose", "main")
CCC2_MGMT = {"epic_create", "epic_get", "epic_close", "epic_instruct", "answer", "criterion_add", "board_overview", "epic_update",
             "epic_retry", "task_add", "review_resolve", "stack_status", "feature_list", "project_focus", "project_list",
             "thread_post", "memo", "note", "worktree_cleanup", "project_cleanup", "bundle_propose", "pr_status", "pr_create",
             "pr_refresh", "mcp_status", "epic_cancel", "change_drop", "merge_approve", "feature_create", "criterion_waive"}
groups = collections.Counter()
for k, r in pu.items():
    if k == "form" or k == "form_withdraw":
        g = "フォーム"
    elif k in CCC2_MGMT or (k.islower() and "_" in k and k not in ("ToolSearch",)):
        g = "ccc2 の道具（Epic の管理など）"
    elif k == "ToolSearch":
        g = "ToolSearch（道具の定義の読み込み）"
    elif k.startswith("（文の返事"):
        g = "人間への返事（文だけの応答）"
    else:
        g = "そのほかの道具（Bash・Read など）"
    groups[g] += r["usd"]
for g, v in groups.most_common():
    p(f"  {g:34s} ${v:7.2f}  {pct(v, T['main'])}")
for k, r in sorted(pu.items(), key=lambda x: -x[1]["usd"])[:25]:
    p(f"    {k:24s} ${r['usd']:6.2f}  呼び出し {r['requests']:.0f}  1 回あたり ${r['usd'] / r['requests']:.3f}")

p("\n# Main: 文脈の中身（読み直し・書き込みの費用）＋出力")
co = rows("content", "main")
tot_c = 0
for k, r in sorted(co.items(), key=lambda x: -x[1]["usd"])[:22]:
    tot_c += r["usd"]
    p(f"  {k:34s} ${r['usd']:7.2f}  {r.get('tokens', 0) / 1e3:8.0f}k tok  回 {int(r.get('count', 0))}")
p(f"  （出力の費用）                     ${TOT['main']['usd_output']:7.2f}")
p(f"  中身の合計 ${sum(r['usd'] for r in co.values()):.2f} + 出力 ${TOT['main']['usd_output']:.2f}  / 実際 ${T['main']:.2f}")

p("\n# キャッシュの書き直し（差より大きい書き込み）")
for r in sorted(A["rewrites"], key=lambda r: (r["key"][0], -r["usd"])):
    p(f"  {r['key'][0]:9s} {r['key'][1]:20s} 回 {int(r['count']):3d}  ${r['usd']:.2f}")

# ---- Epic の側 ----
p("\n# Epic Agent: 呼んだ道具（その応答の費用）")
pe = rows("purpose", "epic")
for k, r in sorted(pe.items(), key=lambda x: -x[1]["usd"])[:30]:
    p(f"  {k:24s} ${r['usd']:7.2f}  呼び出し {r['requests']:.0f}  1 回あたり ${r['usd'] / r['requests']:.3f}")
p("\n# Epic Agent: きっかけ（[ccc] の入力の後）と、その直後の 1 要求")
te = rows("trigger", "epic")
fe = rows("epic_input_first", "epic")
for k, r in sorted(te.items(), key=lambda x: -x[1]["usd"]):
    f = fe.get(k, {})
    n = f.get("requests", 0)
    p(f"  {k:22s} 全体 ${r['usd']:7.2f}  直後の 1 要求: 回 {n:4.0f} ${f.get('usd', 0):6.2f}  1 回 ${f.get('usd', 0) / n if n else 0:.3f}")
p("\n# Epic Agent: 文脈の中身")
ce = rows("content", "epic")
for k, r in sorted(ce.items(), key=lambda x: -x[1]["usd"])[:30]:
    p(f"  {k:34s} ${r['usd']:7.2f}  {r.get('tokens', 0) / 1e3:8.0f}k tok")
p("起動の後の読み込み:", A["epic_orientation"])

# ---- ccc2 が Epic の側に足した分の見積もり ----
p("\n# Epic の側で ccc2 が足した分（見積もり）")
ep_tot = TOT["epic"]
req_e = ep_tot["requests"]
# 役割の説明（system の ccc2 の部分）: 文字 × 0.71 トークン/文字（H4 で測った日本語の比）
role_tok = A["base_chars"]["epic"]["system_ccc2_chars"] * 0.71
base_writes = A["base_chars"]["epic"]["sessions"] + A["compactions"].get("epic", 0) + sum(
    r["count"] for r in A["rewrites"] if r["key"][0] == "epic" and r["key"][1].startswith("間:"))
role_usd = role_tok * req_e * 0.20 / 1e6 + role_tok * base_writes * 8.0 / 1e6
MGMT_ALWAYS = ["task_update", "report_progress", "epic_handoff", "task_add", "my_epic", "artifact_add", "change_checkpoint"]
MGMT_NEEDED = ["ask", "report_done", "review_request", "report_failed", "pr_comment_draft", "pr_reply_draft", "pr_drafts", "pr_threads", "pr_reviews", "pr_draft_withdraw"]
mg_a = sum(pe.get(k, {}).get("usd", 0) for k in MGMT_ALWAYS)
mg_n = sum(pe.get(k, {}).get("usd", 0) for k in MGMT_NEEDED)
ts_e = pe.get("ToolSearch", {}).get("usd", 0)
res_a = sum(ce.get(k, {}).get("usd", 0) for k in ["結果:my_epic", "結果:task_update", "結果:task_add", "結果:epic_handoff", "結果:report_progress", "結果:artifact_add"])
res_n = sum(r["usd"] for k, r in ce.items() if k.startswith("入力:") and k[3:] in ("Main からの指示", "相談への答え", "Task・完了条件の追加", "レビューの結果", "起動の入力")) + sum(
    ce.get(k, {}).get("usd", 0) for k in ["結果:report_done", "結果:ask", "結果:review_request", "結果:ToolSearch"])
restart = fe.get("再開・やり直し", {}).get("usd", 0)
p(f"  役割の説明（{role_tok:.0f} トークン × 要求 {req_e:.0f} 回の読み出し＋書き込み {base_writes:.0f} 回）: ${role_usd:.2f}")
p(f"  管理の道具の往復（直接の作業なら要らない: {', '.join(MGMT_ALWAYS)}）: ${mg_a:.2f}")
p(f"  報告・相談の往復（直接でも似たことをする: {', '.join(MGMT_NEEDED[:3])} など）: ${mg_n:.2f}")
p(f"  ToolSearch の往復（ccc2 以外の道具も含む）: ${ts_e:.2f}")
p(f"  ccc2 の道具の結果が文脈に残る分: ${res_a:.2f}  （[ccc] の入力・報告などの結果: ${res_n:.2f}）")
p(f"  起動し直しの直後の 1 要求: ${restart:.2f}")
lo = role_usd + mg_a + res_a
hi = role_usd + mg_a + mg_n + ts_e + res_a + res_n + restart
p(f"  => 下限 ${lo:.2f}  上限 ${hi:.2f}  （Epic Agent の費用 ${EPIC_ONLY:.2f} の {pct(lo, EPIC_ONLY)}〜{pct(hi, EPIC_ONLY)}）")

# ---- (a) と (b) ----
p("\n# (a) 直接 と (b) ccc2 を通す の比べ")
human_main = tr.get("人間の発言", {}).get("usd", 0)
main_lo = MAIN - human_main
main_hi = MAIN
for label, base in (("サブエージェントを含む", ALL), ("Epic Agent の本体だけ（サブエージェントを除く）", MAIN + EPIC_ONLY)):
    ov_lo = main_lo + lo
    ov_hi = main_hi + hi
    a_lo = base - ov_hi
    a_hi = base - ov_lo
    p(f"  [{label}] (b) ${base:.2f}  ccc2 の分 ${ov_lo:.2f}〜${ov_hi:.2f}  (a) の推定 ${a_lo:.2f}〜${a_hi:.2f}  オーバーヘッド {100 * ov_lo / a_hi:.1f}%〜{100 * ov_hi / a_lo:.1f}%")
p(f"  Main の数え方: 上限 = Main の全部 ${main_hi:.2f}、下限 = 人間の発言に応えた分 ${human_main:.2f} を除く ${main_lo:.2f}")

# ---- Main の費用の Epic への割り当て ----
sh = A["main_share_by_epic"]
common = sh.get("共通", 0)
ep = {k: v for k, v in sh.items() if k != "共通"}
vals = sorted(ep.values())
p(f"\n# Main の費用の割り当て: Epic {len(ep)} 件に ${sum(vals):.2f}（中央 ${statistics.median(vals):.2f}・平均 ${statistics.mean(vals):.2f}・最大 ${vals[-1]:.2f}）、どの Epic にも当たらない分 ${common:.2f}")
epic_cost = collections.Counter()
for r in A["per_epic"]:
    epic_cost[str(r["key"][0])] += r["usd"]
both = [(k, ep[k], epic_cost[k]) for k in ep if epic_cost.get(k)]
if both:
    ratio = sorted(m / e for _, m, e in both if e > 0)
    p(f"  Epic ごとの Main の費用 ÷ その Epic の費用（サブエージェント込み）: 中央 {statistics.median(ratio):.1%}  四分位 {ratio[len(ratio) // 4]:.1%}〜{ratio[3 * len(ratio) // 4]:.1%}  （Epic {len(both)} 件）")

# ---- H1: epic_get ----
p("\n# H1: Main の epic_get")
calls = [c for c in A["ccc2_calls"] if c["kind"] == "main"]
eg = [c for c in calls if c["tool"] == "epic_get"]
p(f"  epic_get {len(eg)} 回  結果 {sum(c['chars'] for c in eg)} 文字  view: {collections.Counter(str(c['view']) for c in eg)}")
p(f"  きっかけ: {collections.Counter(c['trigger'] + ('/' + ','.join(sorted(set(c['trigger_lines']))) if c['trigger_lines'] else '') for c in eg).most_common(8)}")
seen = {}
dup_same_turn = 0
dup_no_new = 0
for c in sorted(eg, key=lambda c: (c["session"], c["row"])):
    key = (c["session"], c["epic"])
    if key in seen:
        prev = seen[key]
        if prev["trigger_row"] == c["trigger_row"]:
            dup_same_turn += 1
        elif c["trigger"] == "人間の発言":
            pass
        elif c["epic"] not in c["trigger_refs"]:
            dup_no_new += 1
    seen[key] = c
p(f"  同じ Epic を同じきっかけの中で 2 回以上: {dup_same_turn} 回  / 前に読んだ Epic を、その Epic の知らせの無いきっかけで読み直し: {dup_no_new} 回")
sec = collections.Counter()
for c in eg:
    for k, v in (c["sections"] or {}).items():
        sec[k] += v
tot = sum(sec.values())
p("  epic_get の節ごとの文字数:", [(k, v, f"{100 * v / tot:.0f}%") for k, v in sec.most_common()])
for tool in ("epic_instruct", "answer", "epic_close", "epic_create", "memo", "form", "board_overview", "stack_status"):
    cs = [c for c in calls if c["tool"] == tool]
    if cs:
        p(f"  {tool}: {len(cs)} 回  結果 平均 {sum(c['chars'] for c in cs) / len(cs):.0f} 文字  最大 {max(c['chars'] for c in cs)}")

# ---- H1: 答えの要らない知らせ ----
p("\n# H1: 知らせの行の種類と、行あたりの Main の費用")
for k in line_counts:
    r = tr.get("知らせ:" + k, {})
    n = line_counts[k]
    p(f"  {k:24s} 行 {n:4d}  ${r.get('usd', 0):6.2f}  1 行 ${r.get('usd', 0) / n:.3f}")
only_info = 0.0
INFO = {"取り込み（ccc2 の記録）", "マージの結果", "GitHub の知らせ", "worktree の片付け", "そのほかの知らせ"}
n_info = 0
for t in A["main_turns"]:
    if t["kind"] == "知らせ" and t["lines"] and all(x in INFO for x in t["lines"]):
        only_info += t["usd"]
        n_info += 1
p(f"  知らせのうち、答えの要らない行だけのもの: {n_info} 回 ${only_info:.2f}")
quiet = [t for t in A["main_turns"] if t["kind"] == "知らせ" and not t["tools"]]
p(f"  知らせに、道具を使わず文だけで応えたもの: {len(quiet)} 回 ${sum(t['usd'] for t in quiet):.2f}（1 回 ${sum(t['usd'] for t in quiet) / max(len(quiet), 1):.3f}）")
sess = collections.Counter(t["session"] for t in A["main_turns"] if not t.get("sub"))
ts_calls = sum(t["tools"].get("ToolSearch", 0) for t in A["main_turns"] if not t.get("sub"))
p(f"  Main の ToolSearch: {ts_calls} 回 / 会話 {len(sess)}（1 会話あたり {ts_calls / max(len(sess), 1):.1f} 回）")
mm = [c for c in calls if c["tool"] == "memo"]
p(f"  memo: {len(mm)} 回  結果の合計 {sum(c['chars'] for c in mm)} 文字")

# ---- H3: 長さと重なり ----
p("\n# H3: ccc2 の道具の結果・入力の長さと、同じ結果の中の重なり（12 文字の断片）")
for r in sorted(A["ccc2_results"], key=lambda r: -r["chars"])[:24]:
    role, k = r["key"]
    p(f"  {role:5s} {k:28s} 回 {r['calls']:5d}  平均 {r['chars'] / r['calls']:7.0f} 文字  最大 {r['max']:6d}  重なり {100 * r['dup_weighted'] / r['chars'] if r['chars'] else 0:4.1f}%")

p("\n# Epic Agent: 管理の道具（task_update・report_progress・epic_handoff・task_add・artifact_add・my_epic）を呼んだ応答")
for r in A["mgmt_only"]:
    if r["key"][0] == "epic":
        p(f"  {r['key'][1]:24s} 応答 {r['requests']:5.0f}  ${r['usd']:.2f}")
