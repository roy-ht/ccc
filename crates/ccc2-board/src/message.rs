//! やり取りと送信待ち。

use super::*;

impl Board {
    pub fn add_message(&self, m: &NewMessage) -> Result<Message> {
        self.conn.execute(
            "INSERT INTO messages (epic_id, kind, author, body, reference, notify_main, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                m.epic_id,
                m.kind.as_str(),
                m.author,
                m.body,
                m.reference,
                if m.notify_main { 1 } else { 0 },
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
                "SELECT {} FROM messages WHERE notify_main = 1 ORDER BY id",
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
        self.conn.execute(
            "INSERT INTO outbox (target, text, created_at) VALUES (?1, ?2, ?3)",
            params![target, text, now_ms()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 宛先ごとに、まだ送れていないもの（古い順）。
    pub fn pending_outbox(&self) -> Result<Vec<OutboxItem>> {
        query_list(
            &self.conn,
            "SELECT id, target, text, attempts, last_error, created_at FROM outbox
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
                })
            },
        )
    }

    pub fn outbox_sent(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET sent_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        Ok(())
    }

    pub fn outbox_failed(&self, id: i64, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
            params![id, error],
        )?;
        Ok(())
    }

    /// 宛先が無くなった（Epic が終わった）ものは捨てる。
    pub fn outbox_drop_target(&self, target: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET dropped = 1 WHERE target = ?1 AND sent_at IS NULL",
            [target],
        )?)
    }
}
