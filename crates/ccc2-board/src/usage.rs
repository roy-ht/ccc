//! 利用量（起動ごと・日ごと）。

use super::*;

impl Board {
    /// エージェントの起動を記録する（同じエージェントの前の起動は終わったことにする）。
    pub fn start_run(&self, agent: &str, epic_id: Option<i64>) -> Result<i64> {
        let now = now_ms();
        let tx = self.tx()?;
        tx.execute(
            "UPDATE usage_runs SET ended_at = ?2 WHERE agent = ?1 AND ended_at IS NULL",
            params![agent, now],
        )?;
        tx.execute(
            "INSERT INTO usage_runs (agent, epic_id, started_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            params![agent, epic_id, now],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// エージェントが止まった。
    pub fn end_run(&self, agent: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE usage_runs SET ended_at = ?2 WHERE agent = ?1 AND ended_at IS NULL",
            params![agent, now_ms()],
        )?;
        Ok(())
    }

    /// 今の起動の番号（無ければ作る。ccc2 を起動し直したときなど、起動を見ていないこともあるため）。
    fn open_run(&self, agent: &str, epic_id: Option<i64>) -> Result<i64> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM usage_runs WHERE agent = ?1 AND ended_at IS NULL ORDER BY id DESC LIMIT 1",
                [agent],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => Ok(id),
            None => self.start_run(agent, epic_id),
        }
    }

    /// statusLine の値（claude のプロセスごとの累計）を記録する。前に読んだ値からの増えた分を、
    /// 起動ごとの合計と、その日の合計に足す。料金は、中継がトークン数から数えた分（`add_tokens`）が
    /// あればそちらを使い、これは中継の無い起動のための予備（docs/ccc2-usage-cost.md）。
    ///
    /// - 1 回の起動の中では、累計は減らないものとして扱う（今までの最大からの増えた分だけ足す）。
    ///   会話の移り（continued-in）などで一時的に小さな値が来ても、元の値に戻ったときに二重に数えない
    /// - 起動し直して前の会話を再開すると、claude は前の会話の累計から数え始める。新しい起動の初めの値の
    ///   会話の ID が同じエージェントの前の起動と同じなら、その起動の最後の累計を起点にする
    pub fn record_usage(&self, agent: &str, epic_id: Option<i64>, s: &UsageSample) -> Result<()> {
        let run = self.open_run(agent, epic_id)?;
        let (mut last_cost, mut last_ms, fresh): (f64, i64, bool) = self.conn.query_row(
            "SELECT last_cost_usd, last_duration_ms, cost_usd = 0 AND duration_ms = 0 AND session_id IS NULL
             FROM usage_runs WHERE id = ?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if fresh && let Some(sid) = s.session_id.as_deref() {
            let resumed: Option<(f64, i64)> = self
                .conn
                .query_row(
                    "SELECT last_cost_usd, last_duration_ms FROM usage_runs
                     WHERE agent = ?1 AND session_id = ?2 AND id < ?3 ORDER BY id DESC LIMIT 1",
                    params![agent, sid, run],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((c, ms)) = resumed {
                last_cost = c;
                last_ms = ms;
            }
        }
        let d_cost = (s.cost_usd - last_cost).max(0.0);
        let d_ms = (s.duration_ms - last_ms).max(0);
        let now = now_ms();
        let tx = self.tx()?;
        tx.execute(
            "UPDATE usage_runs SET cost_usd = cost_usd + ?2, duration_ms = duration_ms + ?3,
                    last_cost_usd = ?4, last_duration_ms = ?5,
                    session_id = COALESCE(?6, session_id), model = COALESCE(?7, model),
                    context_max_pct = CASE WHEN ?8 IS NULL THEN context_max_pct
                                           ELSE MAX(COALESCE(context_max_pct, 0), ?8) END,
                    updated_at = ?9
             WHERE id = ?1",
            params![
                run,
                d_cost,
                d_ms,
                last_cost.max(s.cost_usd),
                last_ms.max(s.duration_ms),
                s.session_id,
                s.model,
                s.context_pct,
                now
            ],
        )?;
        if d_cost > 0.0 || d_ms > 0 {
            tx.execute(
                "INSERT INTO usage_daily (day, agent, epic_id, cost_usd, duration_ms)
                 VALUES (date(?1 / 1000, 'unixepoch', 'localtime'), ?2, ?3, ?4, ?5)
                 ON CONFLICT(day, agent) DO UPDATE SET cost_usd = cost_usd + ?4, duration_ms = duration_ms + ?5",
                params![now, agent, epic_id, d_cost, d_ms],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 応答 1 回分のトークン数と、それを単価で数えた料金（`price::cost_usd`）を足す（API の中継から）。
    pub fn add_tokens(&self, agent: &str, epic_id: Option<i64>, t: Tokens, usd: f64) -> Result<()> {
        let run = self.open_run(agent, epic_id)?;
        let now = now_ms();
        let tx = self.tx()?;
        tx.execute(
            "UPDATE usage_runs SET input_tokens = input_tokens + ?2, output_tokens = output_tokens + ?3,
                    cache_read_tokens = cache_read_tokens + ?4, cache_write_tokens = cache_write_tokens + ?5,
                    cache_write_1h_tokens = cache_write_1h_tokens + ?6,
                    api_cost_usd = COALESCE(api_cost_usd, 0) + ?7, updated_at = ?8
             WHERE id = ?1",
            params![run, t.input, t.output, t.cache_read, t.cache_write, t.cache_write_1h, usd, now],
        )?;
        tx.execute(
            "INSERT INTO usage_daily (day, agent, epic_id, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, cache_write_1h_tokens, api_cost_usd)
             VALUES (date(?1 / 1000, 'unixepoch', 'localtime'), ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(day, agent) DO UPDATE SET input_tokens = input_tokens + ?4,
                 output_tokens = output_tokens + ?5, cache_read_tokens = cache_read_tokens + ?6,
                 cache_write_tokens = cache_write_tokens + ?7, cache_write_1h_tokens = cache_write_1h_tokens + ?8,
                 api_cost_usd = COALESCE(api_cost_usd, 0) + ?9",
            params![now, agent, epic_id, t.input, t.output, t.cache_read, t.cache_write, t.cache_write_1h, usd],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// トークン数はあるのに料金を数えていない行（料金を数え始める前の記録・古い ccc2 が書いた行）を、
    /// トークン数 × 単価で埋める。モデルは起動の記録の表示名から（日ごとの行は、そのエージェントの
    /// 最後の起動のもの）。5 分と 1 時間の区別が無い記録は、すべて 5 分の書きとして数える。
    pub(crate) fn fill_api_costs(&self) -> Result<()> {
        let tokens = |r: &rusqlite::Row, at: usize| -> rusqlite::Result<Tokens> {
            Ok(Tokens {
                input: r.get(at)?,
                output: r.get(at + 1)?,
                cache_read: r.get(at + 2)?,
                cache_write: r.get(at + 3)?,
                cache_write_1h: r.get(at + 4)?,
            })
        };
        const COLS: &str = "input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens";
        const NEED: &str = "api_cost_usd IS NULL
             AND input_tokens + output_tokens + cache_read_tokens + cache_write_tokens > 0";
        let runs: Vec<(i64, String, Tokens)> = query_list(
            &self.conn,
            &format!("SELECT id, COALESCE(model, ''), {COLS} FROM usage_runs WHERE {NEED}"),
            [],
            |r| Ok((r.get(0)?, r.get(1)?, tokens(r, 2)?)),
        )?;
        let days: Vec<(String, String, String, Tokens)> = query_list(
            &self.conn,
            &format!(
                "SELECT day, agent, COALESCE((SELECT model FROM usage_runs u WHERE u.agent = d.agent
                        AND u.model IS NOT NULL ORDER BY u.id DESC LIMIT 1), ''), {COLS}
                 FROM usage_daily d WHERE {NEED}"
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, tokens(r, 3)?)),
        )?;
        if runs.is_empty() && days.is_empty() {
            return Ok(());
        }
        let tx = self.tx()?;
        for (id, model, t) in runs {
            tx.execute(
                "UPDATE usage_runs SET api_cost_usd = ?2 WHERE id = ?1 AND api_cost_usd IS NULL",
                params![id, price::cost_usd(&model, &t)],
            )?;
        }
        for (day, agent, model, t) in days {
            tx.execute(
                "UPDATE usage_daily SET api_cost_usd = ?3 WHERE day = ?1 AND agent = ?2 AND api_cost_usd IS NULL",
                params![day, agent, price::cost_usd(&model, &t)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Epic の起動ごとの利用量（古い順）。
    pub fn runs_for_epic(&self, epic_id: i64) -> Result<Vec<UsageRun>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM usage_runs WHERE epic_id = ?1 ORDER BY id",
                UsageRun::COLUMNS
            ),
            [epic_id],
            UsageRun::from_row,
        )
    }

    /// Epic ごとの利用量の合計（画面の一覧用）。
    pub fn usage_by_epic(&self) -> Result<std::collections::HashMap<i64, UsageTotal>> {
        query_list(&self.conn, "SELECT epic_id, SUM(COALESCE(api_cost_usd, cost_usd)), SUM(duration_ms), SUM(input_tokens),
                    SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_write_tokens),
                    SUM(cache_write_1h_tokens), COUNT(*)
             FROM usage_runs WHERE epic_id IS NOT NULL GROUP BY epic_id", [], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                UsageTotal {
                    cost_usd: r.get(1)?,
                    duration_ms: r.get(2)?,
                    tokens: Tokens {
                        input: r.get(3)?,
                        output: r.get(4)?,
                        cache_read: r.get(5)?,
                        cache_write: r.get(6)?,
                        cache_write_1h: r.get(7)?,
                    },
                    runs: r.get(8)?,
                },
            ))
        })
    }

    /// 日ごとの利用量（新しい日から `days` 日分）。
    pub fn usage_days(&self, days: i64) -> Result<Vec<UsageDay>> {
        query_list(
            &self.conn,
            "SELECT day, agent, epic_id, COALESCE(api_cost_usd, cost_usd), duration_ms, input_tokens,
                    output_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens
             FROM usage_daily
             WHERE day >= date(?1 / 1000, 'unixepoch', 'localtime', ?2)
             ORDER BY day DESC, agent",
            params![now_ms(), format!("-{} days", days.max(1) - 1)],
            |r| {
                Ok(UsageDay {
                    day: r.get(0)?,
                    agent: r.get(1)?,
                    epic_id: r.get(2)?,
                    cost_usd: r.get(3)?,
                    duration_ms: r.get(4)?,
                    tokens: Tokens {
                        input: r.get(5)?,
                        output: r.get(6)?,
                        cache_read: r.get(7)?,
                        cache_write: r.get(8)?,
                        cache_write_1h: r.get(9)?,
                    },
                })
            },
        )
    }
}
