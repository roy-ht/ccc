//! リポジトリ（host・owner・名前）と、remote・PR の URL の読み取り（1 章「見る先を絞る」）。

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl Repo {
    /// `owner/name` の形から（host は別に渡す）。
    pub fn parse_slug(host: &str, slug: &str) -> Option<Repo> {
        let (o, n) = slug.trim().trim_matches('/').split_once('/')?;
        let n = n.trim_end_matches(".git");
        (valid_part(o) && valid_part(n)).then(|| Repo {
            host: host.to_ascii_lowercase(),
            owner: o.to_string(),
            name: n.to_string(),
        })
    }

    /// git の remote の URL から（https・`git@host:o/r.git`・`ssh://git@host/o/r.git`）。
    pub fn from_remote(url: &str) -> Option<Repo> {
        let url = url.trim();
        let (host, path) = if let Some(rest) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .or_else(|| url.strip_prefix("ssh://"))
            .or_else(|| url.strip_prefix("git://"))
        {
            let (auth_host, path) = rest.split_once('/')?;
            let host = auth_host.rsplit('@').next()?;
            let host = host.split(':').next()?;
            (host, path)
        } else {
            // scp の形: [user@]host:owner/name.git
            let (left, path) = url.split_once(':')?;
            if left.contains('/') {
                return None;
            }
            (left.rsplit('@').next()?, path)
        };
        if host.is_empty() {
            return None;
        }
        Repo::parse_slug(host, path)
    }

    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// REST の API の根（github.com なら api.github.com、GHES なら https://<host>/api/v3）。
    pub fn api_base(&self) -> String {
        api_base(&self.host)
    }

    /// GraphQL の URL。
    pub fn graphql_url(&self) -> String {
        if self.host == "github.com" {
            "https://api.github.com/graphql".into()
        } else {
            format!("https://{}/api/graphql", self.host)
        }
    }

    /// REST のリポジトリの URL（`…/repos/o/r`）。
    pub fn rest(&self, tail: &str) -> String {
        format!(
            "{}/repos/{}/{}{}",
            self.api_base(),
            self.owner,
            self.name,
            tail
        )
    }

    /// PR の画面の URL。
    pub fn pr_url(&self, number: i64) -> String {
        format!(
            "https://{}/{}/{}/pull/{number}",
            self.host, self.owner, self.name
        )
    }

    /// git で push するときの https の URL（資格情報は入れない）。
    pub fn https_url(&self) -> String {
        format!("https://{}/{}/{}.git", self.host, self.owner, self.name)
    }
}

pub fn api_base(host: &str) -> String {
    if host == "github.com" {
        "https://api.github.com".into()
    } else {
        format!("https://{host}/api/v3")
    }
}

/// PR の URL（`https://host/o/r/pull/19`）から、リポジトリと番号を読む。
pub fn parse_pr_url(url: &str) -> Option<(Repo, i64)> {
    let rest = url.trim().strip_prefix("https://")?;
    let mut it = rest.split('/');
    let host = it.next()?;
    let owner = it.next()?;
    let name = it.next()?;
    if it.next()? != "pull" {
        return None;
    }
    let n = it.next()?.split(['#', '?']).next()?.parse::<i64>().ok()?;
    let repo = Repo::parse_slug(host, &format!("{owner}/{name}"))?;
    Some((repo, n))
}

fn valid_part(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
