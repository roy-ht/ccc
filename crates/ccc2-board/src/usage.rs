//! 利用量（起動ごと・日ごと）。

use super::*;

impl Board {
    /// エージェントの起動を記録する（同じエージェントの前の起動は終わったことにする）。
    pub fn start_run(&self, agent: &str, epic_id: Option<i64>) -> Result<i64> {
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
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
    /// 起動ごとの合計と、その日の合計に足す。値が減っていたら claude が起動し直したとみなし、
    /// 今の値をそのまま増えた分とする。
    pub fn record_usage(&self, agent: &str, epic_id: Option<i64>, s: &UsageSample) -> Result<()> {
        let run = self.open_run(agent, epic_id)?;
        let (last_cost, last_ms): (f64, i64) = self.conn.query_row(
            "SELECT last_cost_usd, last_duration_ms FROM usage_runs WHERE id = ?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let d_cost = if s.cost_usd >= last_cost {
            s.cost_usd - last_cost
        } else {
            s.cost_usd
        };
        let d_ms = if s.duration_ms >= last_ms {
            s.duration_ms - last_ms
        } else {
            s.duration_ms
        };
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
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
                s.cost_usd,
                s.duration_ms,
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

    /// 応答 1 回分のトークン数を足す（API の中継から）。
    pub fn add_tokens(&self, agent: &str, epic_id: Option<i64>, t: Tokens) -> Result<()> {
        let run = self.open_run(agent, epic_id)?;
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE usage_runs SET input_tokens = input_tokens + ?2, output_tokens = output_tokens + ?3,
                    cache_read_tokens = cache_read_tokens + ?4, cache_write_tokens = cache_write_tokens + ?5,
                    updated_at = ?6
             WHERE id = ?1",
            params![run, t.input, t.output, t.cache_read, t.cache_write, now],
        )?;
        tx.execute(
            "INSERT INTO usage_daily (day, agent, epic_id, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens)
             VALUES (date(?1 / 1000, 'unixepoch', 'localtime'), ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(day, agent) DO UPDATE SET input_tokens = input_tokens + ?4,
                 output_tokens = output_tokens + ?5, cache_read_tokens = cache_read_tokens + ?6,
                 cache_write_tokens = cache_write_tokens + ?7",
            params![now, agent, epic_id, t.input, t.output, t.cache_read, t.cache_write],
        )?;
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
        query_list(&self.conn, "SELECT epic_id, SUM(cost_usd), SUM(duration_ms), SUM(input_tokens), SUM(output_tokens),
                    SUM(cache_read_tokens), SUM(cache_write_tokens), COUNT(*)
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
                    },
                    runs: r.get(7)?,
                },
            ))
        })
    }

    /// 日ごとの利用量（新しい日から `days` 日分）。
    pub fn usage_days(&self, days: i64) -> Result<Vec<UsageDay>> {
        query_list(
            &self.conn,
            "SELECT day, agent, epic_id, cost_usd, duration_ms, input_tokens, output_tokens,
                    cache_read_tokens, cache_write_tokens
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
                    },
                })
            },
        )
    }
}
