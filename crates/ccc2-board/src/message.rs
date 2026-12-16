//! やり取りと送信待ち。

use super::*;

impl Board {
    pub fn add_message(&self, m: &NewMessage) -> Result<Message> {
        self.insert_message(m, if m.notify_main { NOTIFY_PENDING } else { 0 })
    }

    /// 答えの要らない知らせ（マージの結果・PR の変化・worktree の見回りなど）を書く。`m.notify_main` なら
    /// Main session には「添えて渡す」印で残し、すぐには起こさない（次の入力に添えるか、溜まりすぎたら渡す。
    /// crates/ccc2/src/orchestrator/notify.rs）。
    pub fn add_quiet_message(&self, m: &NewMessage) -> Result<Message> {
        self.insert_message(m, if m.notify_main { NOTIFY_QUIET } else { 0 })
    }

    fn insert_message(&self, m: &NewMessage, notify: i64) -> Result<Message> {
        self.conn.execute(
            "INSERT INTO messages (epic_id, kind, author, body, reference, notify_main, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                m.epic_id,
                m.kind.as_str(),
                m.author,
                m.body,
                m.reference,
                notify,
                now_ms()
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        if let Some(t) = m.epic_id {
            self.conn.execute(
                "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
                params![t, now_ms()],
            )?;
        }
        self.get_message(id)
    }

    pub fn get_message(&self, id: i64) -> Result<Message> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM messages WHERE id = ?1", Message::COLUMNS),
            [id],
            Message::from_row,
            || format!("message #{id}"),
        )
    }

    pub fn messages_for_epic(&self, epic_id: i64) -> Result<Vec<Message>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM messages WHERE epic_id = ?1 ORDER BY id",
                Message::COLUMNS
            ),
            [epic_id],
            Message::from_row,
        )
    }

    /// 参照（`epic:3` など）に紐づく質問と回答。
    pub fn messages_for_reference(&self, reference: &str) -> Result<Vec<Message>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM messages WHERE reference = ?1
                OR reference IN (SELECT 'msg:' || id FROM messages WHERE reference = ?1)
             ORDER BY id",
                Message::COLUMNS
            ),
            [reference],
            Message::from_row,
        )
    }

    /// Epic Agent が確認・質問で止まった記録（参照が `prompt:<Epic>`。[`prompt_reference`]）のうち、
    /// `since`（ミリ秒）より後のもの（番号の順）。Main の会話の欄に出す（docs/ccc2-notifications.md）。
    pub fn prompt_messages_since(&self, since: i64) -> Result<Vec<Message>> {
        // 参照の索引を使うため、前方一致は範囲で書く（':' の次の文字は ';'）
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM messages
                 WHERE reference >= 'prompt:' AND reference < 'prompt;' AND created_at >= ?1
                 ORDER BY id",
                Message::COLUMNS
            ),
            [since],
            Message::from_row,
        )
    }

    pub fn recent_messages(&self, limit: i64) -> Result<Vec<Message>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM messages ORDER BY id DESC LIMIT ?1",
                Message::COLUMNS
            ),
            [limit],
            Message::from_row,
        )
    }

    /// `after` より後のやり取り（番号の順、`limit` 件まで）。人間への通知が前回の続きから読む。
    pub fn messages_after(&self, after: i64, limit: i64) -> Result<Vec<Message>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM messages WHERE id > ?1 ORDER BY id LIMIT ?2",
                Message::COLUMNS
            ),
            params![after, limit],
            Message::from_row,
        )
    }

    /// いちばん新しいやり取りの番号（無ければ 0）。
    pub fn last_message_id(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |r| {
                r.get(0)
            })?)
    }

    /// Main session にまだ知らせていないもの。
    pub fn pending_main_notifications(&self) -> Result<Vec<Message>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM messages WHERE notify_main IN (1, 3) ORDER BY id",
                Message::COLUMNS
            ),
            [],
            Message::from_row,
        )
    }

    pub fn mark_main_notified(&self, ids: &[i64]) -> Result<()> {
        let tx = self.tx()?;
        for id in ids {
            tx.execute("UPDATE messages SET notify_main = 2 WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- 送信待ち --------------------------------------------------------

    pub fn enqueue(&self, target: &str, text: &str) -> Result<i64> {
        self.enqueue_as(target, text, false)
    }

    /// 人間が入力欄から送った入力を送信待ちに入れる。Main session 宛なら、Main が答え終わるまで送らない
    /// （送る前なら取り消して入力欄に戻せる。docs/ccc2-correct-input.md）。
    pub fn enqueue_human(&self, target: &str, text: &str) -> Result<i64> {
        self.enqueue_as(target, text, true)
    }

    /// 送信待ちに入れる。宛先が終わった Epic（完了・失敗・中止）の Epic Agent なら、届く見込みが無いので入れず、
    /// その Epic のやり取りに記録だけ残して 0 を返す（docs/ccc2-finished-epic-input.md）。
    /// 人間や Main session が送るところ（画面・epic_instruct）は、先に終わっているかを確かめて送った側に返す。
    fn enqueue_as(&self, target: &str, text: &str, human: bool) -> Result<i64> {
        if let Some(e) = self.finished_epic_of(target)? {
            self.add_message(&NewMessage {
                epic_id: Some(e.id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body: format!(
                    "Epic #{} は{}のため、Epic Agent（{target}）への入力を送信待ちに入れませんでした: 「{}」",
                    e.id,
                    e.state.label(),
                    crate::text::flatten(text, 80)
                ),
                reference: None,
                notify_main: false,
            })?;
            return Ok(0);
        }
        self.conn.execute(
            "INSERT INTO outbox (target, text, created_at, human) VALUES (?1, ?2, ?3, ?4)",
            params![target, text, now_ms(), human],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 宛先ごとに、まだ送れていないもの（古い順）。
    pub fn pending_outbox(&self) -> Result<Vec<OutboxItem>> {
        query_list(
            &self.conn,
            "SELECT id, target, text, attempts, last_error, created_at, human, urgent, late_noticed_at
             FROM outbox
             WHERE sent_at IS NULL AND dropped = 0 ORDER BY id",
            [],
            |r| {
                Ok(OutboxItem {
                    id: r.get(0)?,
                    target: r.get(1)?,
                    text: r.get(2)?,
                    attempts: r.get(3)?,
                    last_error: r.get(4)?,
                    created_at: r.get(5)?,
                    human: r.get(6)?,
                    urgent: r.get(7)?,
                    late_noticed_at: r.get(8)?,
                })
            },
        )
    }

    /// 送る直前に 1 件を押さえる（送った印を先に付ける）。押さえたら true。
    /// 取り消し・直しと同時になったときは、先に印を付けた側が勝つ（どちらも 1 回の UPDATE なので割り込まれない）。
    /// 送れなかったら `outbox_unclaim` で戻す。
    pub fn outbox_claim(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET sent_at = ?2 WHERE id = ?1 AND sent_at IS NULL AND dropped = 0",
            params![id, now_ms()],
        )? == 1)
    }

    /// 押さえたが送れなかった 1 件を、送信待ちに戻す。
    pub fn outbox_unclaim(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE outbox SET sent_at = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn outbox_sent(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET sent_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        Ok(())
    }

    /// 送信待ちに入れた 1 件が宛先に届いたか（送れた）。まだ送れていない・取り消した・無いものは false。
    pub fn outbox_delivered(&self, id: i64) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE id = ?1 AND sent_at IS NOT NULL",
            [id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn outbox_failed(&self, id: i64, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
            params![id, error],
        )?;
        Ok(())
    }

    /// まだ送っていない 1 件に「届いていません」と知らせた印を付ける。印を付けたら true
    /// （すでに印がある・送った・取り消した・無いものは false）。印は送信待ちの行にあるので、
    /// 送った・取り消した・捨てた行は送信待ちから外れ、印も一緒に効かなくなる。
    pub fn outbox_late_noticed(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET late_noticed_at = ?2
             WHERE id = ?1 AND sent_at IS NULL AND dropped = 0 AND late_noticed_at IS NULL",
            params![id, now_ms()],
        )? == 1)
    }

    /// まだ送っていない 1 件を取り消す（人間が画面で取り消した・直したとき）。取り消したらその中身、
    /// 送った後（送っている最中を含む）・無いものなら None。
    pub fn outbox_cancel(&self, id: i64) -> Result<Option<OutboxItem>> {
        let Some(item) = self.pending_outbox()?.into_iter().find(|i| i.id == id) else {
            return Ok(None);
        };
        // 読んだ後に送られたかもしれないので、まだ送っていないことを UPDATE の条件で確かめる
        let n = self.conn.execute(
            "UPDATE outbox SET dropped = 1 WHERE id = ?1 AND sent_at IS NULL AND dropped = 0",
            [id],
        )?;
        Ok((n == 1).then_some(item))
    }

    /// まだ送っていない 1 件を「今すぐ渡す」にする（Main が作業中でも送る）。印を付けたら true。
    pub fn outbox_urgent(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET urgent = 1 WHERE id = ?1 AND sent_at IS NULL AND dropped = 0",
            [id],
        )? == 1)
    }

    // ---- 止めた宛先（送信待ちの保留） ------------------------------------

    /// 人間がエージェントを止めた（Esc）。解くまで、その宛先への送信待ちを送らない
    /// （Main session なら Task Board からの知らせも）。すでに止めていれば時刻はそのまま。
    pub fn hold_agent(&self, agent: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
            params![format!("{HELD_PREFIX}{agent}"), now_ms().to_string()],
        )?;
        Ok(())
    }

    /// 止めた状態を解く。止めていたなら true。
    pub fn release_agent(&self, agent: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "DELETE FROM meta WHERE key = ?1",
            [format!("{HELD_PREFIX}{agent}")],
        )? > 0)
    }

    /// 止めている宛先と、止めた時刻。
    pub fn held_agents(&self) -> Result<std::collections::HashMap<String, i64>> {
        Ok(self
            .list_meta(HELD_PREFIX)?
            .into_iter()
            .filter_map(|(k, v)| Some((k.strip_prefix(HELD_PREFIX)?.to_string(), v.parse().ok()?)))
            .collect())
    }

    /// 宛先が無くなった（Epic が終わった）ものは捨てる。
    pub fn outbox_drop_target(&self, target: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET dropped = 1 WHERE target = ?1 AND sent_at IS NULL",
            [target],
        )?)
    }

    /// 宛先が Epic Agent で、その Epic が終わっている（完了・失敗・中止）なら、その Epic。
    fn finished_epic_of(&self, target: &str) -> Result<Option<Epic>> {
        let Some(id) = epic_id_of_target(target) else {
            return Ok(None);
        };
        match self.get_epic(id) {
            Ok(e) if e.state.is_finished() => Ok(Some(e)),
            Ok(_) | Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 届く見込みの無い送信待ち（宛先の Epic が終わっている・もう無い）を捨て、Epic ごとに記録を残す。
    /// 捨てた件数を返す。ccc2 の起動のときと、Epic の見張りの巡回ごとに呼ぶ
    /// （開き直し・やり直しで待機に戻った Epic は終わっていないので、その入力は残る）。
    pub fn outbox_drop_finished(&self) -> Result<usize> {
        let mut by_epic: std::collections::BTreeMap<i64, (Option<Epic>, Vec<String>)> =
            Default::default();
        for item in self.pending_outbox()? {
            let Some(id) = epic_id_of_target(&item.target) else {
                continue;
            };
            let epic = match self.get_epic(id) {
                Ok(e) if e.state.is_finished() => Some(e),
                Ok(_) => continue,
                Err(Error::NotFound(_)) => None,
                Err(e) => return Err(e),
            };
            let n = self.conn.execute(
                "UPDATE outbox SET dropped = 1 WHERE id = ?1 AND sent_at IS NULL AND dropped = 0",
                [item.id],
            )?;
            if n == 1 {
                let entry = by_epic.entry(id).or_insert_with(|| (epic, Vec::new()));
                entry.1.push(crate::text::flatten(&item.text, 60));
            }
        }
        let mut total = 0;
        for (id, (epic, texts)) in by_epic {
            total += texts.len();
            let Some(e) = epic else {
                continue; // Epic がもう無いので、記録を書く場所が無い
            };
            let list = texts
                .iter()
                .map(|t| format!("「{t}」"))
                .collect::<Vec<_>>()
                .join("");
            self.add_message(&NewMessage {
                epic_id: Some(id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body: format!(
                    "Epic #{id} は{}のため、Epic Agent に届けられない送信待ちの入力 {} 件を捨てました: {list}",
                    e.state.label(),
                    texts.len()
                ),
                reference: None,
                notify_main: false,
            })?;
        }
        Ok(total)
    }
}

/// 送信待ちの宛先が Epic Agent（`epic-<ID>`）なら、その Epic の番号。
fn epic_id_of_target(target: &str) -> Option<i64> {
    target.strip_prefix("epic-").and_then(|n| n.parse().ok())
}

/// 止めた宛先を記録する meta のキーの先頭。
const HELD_PREFIX: &str = "held:";
