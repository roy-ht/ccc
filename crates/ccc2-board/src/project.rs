//! Project と Main session の今の対象。

use super::*;

const FOCUS_KEY: &str = "main_focus";

/// 空白を除き、空のものを捨てて JSON の配列にする。
fn json_list(v: &[String]) -> String {
    let v: Vec<&str> = v
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    serde_json::to_string(&v).unwrap()
}

/// 追加の指示の上限（文字数）。毎回の起動で役割の説明に入るので、長すぎるものは断る
pub const INSTRUCTIONS_MAX_CHARS: usize = 20_000;

/// 追加の指示を保存する形にする（前後の空白を除く）。
fn instructions_text(s: &str) -> &str {
    s.trim()
}

/// Project のディレクトリからの相対パスとして使えないなら、その理由。
/// `..` で外を指すのはよい（リポジトリの外のデータの置き場など）。
fn bad_relative(p: &str) -> Option<&'static str> {
    let p = p.trim();
    if p.is_empty() {
        return None; // 保存するときに捨てる
    }
    if p.starts_with('/') || p.starts_with('~') {
        return Some("Project のディレクトリからの相対パスで書いてください");
    }
    if p.split('/').all(|c| c.is_empty() || c == "." || c == "..") {
        return Some("ディレクトリそのものや、その上だけは指定できません");
    }
    if p.split('/').any(|c| c == ".git") {
        return Some(".git は指定できません");
    }
    None
}

/// ディレクトリの書き方をそろえる（前後の空白と、末尾の / を除く。/ だけはそのまま）。
fn dir_key(dir: &str) -> &str {
    let d = dir.trim();
    let t = d.trim_end_matches('/');
    if t.is_empty() { d } else { t }
}

/// ローカルの Project のディレクトリの場所を確かめる（画面と project_create で共通。リモートは確かめない）。
/// 無い・ディレクトリでない・`.` や `..` を含む・ルートやホームそのもの・ccc2 の保存場所（`ccc2_root`）の
/// 中なら、その理由を返す。
pub fn check_local_dir(
    p: &NewProject,
    home: Option<&Path>,
    ccc2_root: Option<&Path>,
) -> Result<()> {
    check_dir_place(p, home, ccc2_root, true)
}

/// `check_local_dir` と同じだが、まだ無いディレクトリも通す（作る前に場所だけ確かめる。
/// 無いときは、すぐ上のディレクトリがあることを求める）。
pub fn check_local_dir_place(
    p: &NewProject,
    home: Option<&Path>,
    ccc2_root: Option<&Path>,
) -> Result<()> {
    check_dir_place(p, home, ccc2_root, false)
}

fn check_dir_place(
    p: &NewProject,
    home: Option<&Path>,
    ccc2_root: Option<&Path>,
    must_exist: bool,
) -> Result<()> {
    if p.host.is_some() {
        return Ok(());
    }
    let dir = p.dir.trim();
    let path = Path::new(dir);
    if !path.is_absolute() {
        return Err(Error::Invalid(
            "ディレクトリは絶対パスで指定してください（リモートは ~ から始めてもよい）".into(),
        ));
    }
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        return Err(Error::Invalid(format!(
            "ディレクトリに . や .. は使えません: {dir}"
        )));
    }
    if path.exists() && !path.is_dir() {
        return Err(Error::Invalid(format!(
            "ディレクトリではありません（ファイルです）: {dir}"
        )));
    }
    let canon = |q: &Path| q.canonicalize().unwrap_or_else(|_| q.to_path_buf());
    let real = if path.is_dir() {
        canon(path)
    } else if must_exist {
        return Err(Error::Invalid(format!("ディレクトリがありません: {dir}")));
    } else {
        match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) if parent.is_dir() => canon(parent).join(name),
            _ => {
                return Err(Error::Invalid(format!(
                    "作るディレクトリのすぐ上のディレクトリがありません: {dir}"
                )));
            }
        }
    };
    if real.parent().is_none() || home.is_some_and(|h| canon(h) == real) {
        return Err(Error::Invalid(format!(
            "ルートやホームのディレクトリそのものは Project にできません: {dir}"
        )));
    }
    if let Some(r) = ccc2_root
        && real.starts_with(canon(r))
    {
        return Err(Error::Invalid(format!(
            "ccc2 の保存場所（{}）の中は Project にできません: {dir}",
            r.display()
        )));
    }
    Ok(())
}

impl Board {
    fn check_project(p: &NewProject) -> Result<()> {
        let name = p.name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(Error::Invalid(
                "Project の名前は 1〜40 文字にしてください".into(),
            ));
        }
        if name.chars().any(|c| c.is_whitespace() || c == '#') {
            return Err(Error::Invalid(
                "Project の名前に空白と # は使えません（「<名前>の #11」のように呼ぶため）".into(),
            ));
        }
        if let Some(h) = &p.host
            && (h.trim().is_empty() || h.chars().any(char::is_whitespace))
        {
            return Err(Error::Invalid("接続先に空白は使えません".into()));
        }
        let dir = p.dir.trim();
        let ok = dir.starts_with('/') || (p.host.is_some() && dir.starts_with("~"));
        if !ok {
            return Err(Error::Invalid(
                "ディレクトリは絶対パスで指定してください（リモートは ~ から始めてもよい）".into(),
            ));
        }
        for (what, list) in [
            ("共有するディレクトリ", &p.shared),
            ("複製するファイル", &p.copied),
        ] {
            for e in list {
                if let Some(why) = bad_relative(e) {
                    return Err(Error::Invalid(format!(
                        "{what}「{e}」は使えません（{why}）"
                    )));
                }
            }
        }
        let n = p.instructions.trim().chars().count();
        if n > INSTRUCTIONS_MAX_CHARS {
            return Err(Error::Invalid(format!(
                "追加の指示は {INSTRUCTIONS_MAX_CHARS} 文字までにしてください（今は {n} 文字）"
            )));
        }
        for e in p.cleanup.iter().filter(|e| !e.trim().is_empty()) {
            if let Some(why) = bad_cleanup_pattern(e) {
                return Err(Error::Invalid(format!(
                    "片付けで消してよいもの「{e}」は使えません（{why}）"
                )));
            }
        }
        Ok(())
    }

    fn name_taken(&self, name: &str, except: Option<i64>) -> Result<bool> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM projects WHERE name = ?1 COLLATE NOCASE",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.is_some_and(|id| Some(id) != except))
    }

    /// 同じ場所（接続先とディレクトリ）の Project があれば、その名前。
    fn dir_taken(&self, p: &NewProject) -> Result<Option<String>> {
        let host = p.host.as_deref().map(str::trim);
        let key = dir_key(&p.dir);
        Ok(self
            .list_projects()?
            .into_iter()
            .find(|q| q.host.as_deref() == host && dir_key(&q.dir) == key)
            .map(|q| q.name))
    }

    /// 作る前の検査（名前・ディレクトリの書き方と、既にある Project との重なり）。作らない。
    /// ディレクトリがあるかは見ない（ローカルの場所は check_local_dir で見る）。
    pub fn check_new_project(&self, p: &NewProject) -> Result<()> {
        Self::check_project(p)?;
        let name = p.name.trim();
        if self.name_taken(name, None)? {
            return Err(Error::Invalid(format!("Project「{name}」は既にあります")));
        }
        if let Some(other) = self.dir_taken(p)? {
            return Err(Error::Invalid(format!(
                "そのディレクトリは Project「{other}」が使っています: {}",
                p.dir.trim()
            )));
        }
        Ok(())
    }

    /// 人間が画面で作る。
    pub fn create_project(&self, p: &NewProject) -> Result<Project> {
        self.create_project_by(p, PROJECT_BY_HUMAN)
    }

    /// 作る（`created_by`: PROJECT_BY_HUMAN / PROJECT_BY_MAIN）。画面と project_create で同じ検査と既定値を通す。
    pub fn create_project_by(&self, p: &NewProject, created_by: &str) -> Result<Project> {
        self.check_new_project(p)?;
        let name = p.name.trim();
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))?;
        let color = PROJECT_COLORS[n as usize % PROJECT_COLORS.len()];
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO projects (name, host, dir, color, created_at, updated_at, shared, copied, cleanup, instructions, created_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                name,
                p.host.as_deref().map(str::trim),
                p.dir.trim(),
                color as i64,
                now,
                json_list(&p.shared),
                json_list(&p.copied),
                json_list(&p.cleanup),
                instructions_text(&p.instructions),
                created_by
            ],
        )?;
        self.get_project(self.conn.last_insert_rowid())
    }

    pub fn update_project(&self, id: i64, p: &NewProject) -> Result<Project> {
        Self::check_project(p)?;
        self.get_project(id)?;
        let name = p.name.trim();
        if self.name_taken(name, Some(id))? {
            return Err(Error::Invalid(format!("Project「{name}」は既にあります")));
        }
        self.conn.execute(
            "UPDATE projects SET name = ?2, host = ?3, dir = ?4, updated_at = ?5, shared = ?6, copied = ?7,
             cleanup = ?8, instructions = ?9 WHERE id = ?1",
            params![
                id,
                name,
                p.host.as_deref().map(str::trim),
                p.dir.trim(),
                now_ms(),
                json_list(&p.shared),
                json_list(&p.copied),
                json_list(&p.cleanup),
                instructions_text(&p.instructions)
            ],
        )?;
        self.get_project(id)
    }

    /// 取り込み済みの Epic のブランチと worktree の自動の片付けを、この Project で切る（`off`）か入れるか。
    pub fn set_project_auto_cleanup_off(&self, id: i64, off: bool) -> Result<()> {
        self.get_project(id)?;
        self.conn.execute(
            "UPDATE projects SET auto_cleanup_off = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, off as i64, now_ms()],
        )?;
        Ok(())
    }

    /// 止まっている間のキャッシュを保つ入力を、この Project の Epic Agent に送らない（`off`）か送るか。
    pub fn set_project_keepalive_off(&self, id: i64, off: bool) -> Result<()> {
        self.get_project(id)?;
        self.conn.execute(
            "UPDATE projects SET keepalive_off = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, off as i64, now_ms()],
        )?;
        Ok(())
    }

    /// 状態の通知（macOS・Slack）の文に、この Project の Epic の題名を入れない（`off`）か入れるか。
    pub fn set_project_notify_title_off(&self, id: i64, off: bool) -> Result<()> {
        self.get_project(id)?;
        self.conn.execute(
            "UPDATE projects SET notify_title_off = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, off as i64, now_ms()],
        )?;
        Ok(())
    }

    /// 「片付けで消してよいもの」にパターンを足す。足したら true（すでにあれば false）。
    pub fn add_project_cleanup(&self, id: i64, pattern: &str) -> Result<bool> {
        let p = self.get_project(id)?;
        let pattern = cleanup::normalize_cleanup_pattern(pattern);
        if let Some(why) = bad_cleanup_pattern(&pattern) {
            return Err(Error::Invalid(format!(
                "片付けで消してよいもの「{pattern}」は使えません（{why}）"
            )));
        }
        if p.cleanup.contains(&pattern) {
            return Ok(false);
        }
        let mut list = p.cleanup;
        list.push(pattern);
        self.set_project_cleanup(id, &list)?;
        Ok(true)
    }

    /// 「片付けで消してよいもの」からパターンを除く。除いたら true（無ければ false）。
    pub fn remove_project_cleanup(&self, id: i64, pattern: &str) -> Result<bool> {
        let p = self.get_project(id)?;
        let pattern = cleanup::normalize_cleanup_pattern(pattern);
        let list: Vec<String> = p
            .cleanup
            .iter()
            .filter(|e| **e != pattern)
            .cloned()
            .collect();
        if list.len() == p.cleanup.len() {
            return Ok(false);
        }
        self.set_project_cleanup(id, &list)?;
        Ok(true)
    }

    fn set_project_cleanup(&self, id: i64, list: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE projects SET cleanup = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, json_list(list), now_ms()],
        )?;
        Ok(())
    }

    /// 消す。終わっていない Epic があれば消さない。終わった Epic は Project なしになる。
    pub fn delete_project(&self, id: i64) -> Result<()> {
        let p = self.get_project(id)?;
        let active = self
            .list_epics()?
            .iter()
            .filter(|t| t.project_id == Some(id) && !t.state.is_finished())
            .count();
        if active > 0 {
            return Err(Error::Invalid(format!(
                "Project「{}」には終わっていない Epic が {active} 件あります",
                p.name
            )));
        }
        let tx = self.tx()?;
        tx.execute(
            "UPDATE epics SET project_id = NULL WHERE project_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        tx.commit()?;
        if self.main_focus()?.is_some_and(|(f, _)| f.id == id) {
            self.set_meta(FOCUS_KEY, "")?;
        }
        Ok(())
    }

    pub fn get_project(&self, id: i64) -> Result<Project> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM projects WHERE id = ?1", Project::COLUMNS),
            [id],
            Project::from_row,
            || format!("project #{id}"),
        )
    }

    /// 名前で探す（大文字・小文字は区別しない）。
    pub fn find_project(&self, name: &str) -> Result<Project> {
        query_one(
            &self.conn,
            &format!(
                "SELECT {} FROM projects WHERE name = ?1 COLLATE NOCASE",
                Project::COLUMNS
            ),
            [name.trim()],
            Project::from_row,
            || format!("Project「{}」", name.trim()),
        )
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM projects ORDER BY id", Project::COLUMNS),
            [],
            Project::from_row,
        )
    }

    /// Main session が今どの Project について動いているか（宣言した、または触った Project）。
    pub fn set_main_focus(&self, project_id: i64) -> Result<()> {
        self.get_project(project_id)?;
        self.set_meta(FOCUS_KEY, &format!("{project_id} {}", now_ms()))
    }

    /// Main session の今の対象と、それが決まった時刻。
    pub fn main_focus(&self) -> Result<Option<(Project, i64)>> {
        let Some(v) = self.get_meta(FOCUS_KEY)? else {
            return Ok(None);
        };
        let mut it = v.split_whitespace();
        let (Some(id), Some(at)) = (
            it.next().and_then(|s| s.parse::<i64>().ok()),
            it.next().and_then(|s| s.parse::<i64>().ok()),
        ) else {
            return Ok(None);
        };
        Ok(self.get_project(id).ok().map(|p| (p, at)))
    }
}
