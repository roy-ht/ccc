"""H2: board.db の欄が、期間の中でどれだけ書かれたか（件数・空でない件数・平均の長さ）を数える。中身は出さない。

使い方: python3 -I scripts/cost-analysis/board_fields.py [board.db] [開始 JST 日付] [終わり JST 日付]
  既定: ~/.ccc2/accounts/max_plan/board.db 2026-11-24 2026-12-08（読むだけで開く）
"""

import datetime as dt
import os
import sqlite3
import sys

db = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~/.ccc2/accounts/max_plan/board.db")
JST = dt.timezone(dt.timedelta(hours=9))
t0 = int(dt.datetime.fromisoformat(sys.argv[2] if len(sys.argv) > 2 else "2026-11-24").replace(tzinfo=JST).timestamp() * 1000)
t1 = int(dt.datetime.fromisoformat(sys.argv[3] if len(sys.argv) > 3 else "2026-12-08").replace(tzinfo=JST).timestamp() * 1000)
con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)

TABLES = {
    "epics": "created_at",
    "tasks": "created_at",
    "criteria": "updated_at",
    "artifacts": "created_at",
    "reviews": "created_at",
    "forms": "created_at",
}
EMPTY = ("", "{}", "[]", "0")
for tbl, tcol in TABLES.items():
    cols = [r[1] for r in con.execute(f"pragma table_info({tbl})")]
    n = con.execute(f"select count(*) from {tbl} where {tcol} >= ? and {tcol} < ?", (t0, t1)).fetchone()[0]
    print(f"## {tbl}（期間の行 {n}）")
    for c in cols:
        q = f"select count(*), avg(length({c})) from {tbl} where {tcol} >= ? and {tcol} < ? and {c} is not null and cast({c} as text) not in ('', '{{}}', '[]')"
        k, avg = con.execute(q, (t0, t1)).fetchone()
        print(f"  {c:20s} 空でない {k:5d}  平均 {avg or 0:7.1f} 文字")
print("## messages（種類ごと）")
for kind, k, avg, mx, nm in con.execute(
        "select kind, count(*), avg(length(body)), max(length(body)), sum(notify_main) from messages where created_at >= ? and created_at < ? group by kind order by 2 desc", (t0, t1)):
    print(f"  {kind:12s} {k:5d} 件  平均 {avg:6.0f} 文字  最大 {mx:5d}  Main に知らせた {nm}")
print("## tasks の handoff の欄")
for f in ("done", "next", "notes", "open"):
    k, avg = con.execute(f"select count(*), avg(length(json_extract(handoff, '$.{f}'))) from tasks where created_at >= ? and created_at < ? and json_extract(handoff, '$.{f}') is not null and json_extract(handoff, '$.{f}') != ''", (t0, t1)).fetchone()
    print(f"  {f:6s} {k:5d}  平均 {avg or 0:6.0f} 文字")
print("## 閉じた Epic の数と、Task の状態")
print("  ", con.execute("select state, count(*) from epics where created_at >= ? and created_at < ? group by state", (t0, t1)).fetchall())
print("  ", con.execute("select state, count(*) from tasks where created_at >= ? and created_at < ? group by state", (t0, t1)).fetchall())
