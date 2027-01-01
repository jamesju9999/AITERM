//! 測試組、測試帳號與登入。測試帳號不是 server 成員，只能進測試網頁。
use super::{begin, invalid, new_id, now, required, Actor, Error, Result};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

pub const LINK_TTL: i64 = 24 * 3600;
/// 這麼久沒使用就要重新登入。
pub const IDLE: i64 = 30 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    Lead,
    Tester,
}

impl TeamRole {
    fn as_str(self) -> &'static str {
        if self == TeamRole::Lead { "lead" } else { "tester" }
    }
    fn parse(s: &str) -> Self {
        if s == "lead" { TeamRole::Lead } else { TeamRole::Tester }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamMember {
    pub id: String,
    pub role: TeamRole,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Team {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub members: Vec<TeamMember>,
    #[serde(default)]
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Tester {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub disabled_at: Option<i64>,
    /// 還沒使用的登入連結什麼時候到期。
    pub link_expires_at: Option<i64>,
    /// 最近一次用連結登入的時間與來源：被別人先用掉時看得出來。
    pub login_at: Option<i64>,
    pub login_ip: Option<String>,
    pub last_seen: Option<i64>,
    /// 對應到訊息平台的哪個人員。
    pub person_id: Option<String>,
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn random_token() -> Result<String> {
    let mut raw = [0u8; 32];
    SystemRandom::new().fill(&mut raw).map_err(|_| Error::Invalid("無法產生安全的隨機值".into()))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

pub async fn testers(pool: &SqlitePool) -> Result<Vec<Tester>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.name, t.created_at, t.disabled_at, t.person_id,
            (SELECT MAX(expires_at) FROM tester_logins l WHERE l.tester_id = t.id AND l.used_at IS NULL AND l.expires_at > ?) AS link_expires_at,
            (SELECT MAX(used_at) FROM tester_logins l WHERE l.tester_id = t.id) AS login_at,
            (SELECT used_ip FROM tester_logins l WHERE l.tester_id = t.id AND used_at IS NOT NULL ORDER BY used_at DESC LIMIT 1) AS login_ip,
            (SELECT MAX(last_seen) FROM tester_sessions s WHERE s.tester_id = t.id) AS last_seen
         FROM testers t ORDER BY t.disabled_at IS NOT NULL, t.name, t.id",
    )
    .bind(now())
    .fetch_all(pool)
    .await?)
}

pub async fn add_tester(pool: &SqlitePool, name: &str) -> Result<String> {
    let name = required("名稱", name, 60)?;
    let id = new_id();
    sqlx::query("INSERT INTO testers(id, name, created_at) VALUES (?,?,?)").bind(&id).bind(name).bind(now()).execute(pool).await?;
    Ok(id)
}

/// 停用會立即登出，也讓還沒用的連結失效；手上沒測的項目變回未分派。
pub async fn set_disabled(pool: &SqlitePool, id: &str, disabled: bool) -> Result<()> {
    let mut tx = begin(pool).await?;
    let n = sqlx::query("UPDATE testers SET disabled_at = ? WHERE id = ?").bind(disabled.then(now)).bind(id).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return Err(Error::NotFound);
    }
    if disabled {
        sqlx::query("DELETE FROM tester_sessions WHERE tester_id = ?").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM tester_logins WHERE tester_id = ? AND used_at IS NULL").bind(id).execute(&mut *tx).await?;
    }
    free_items(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn logout_all(pool: &SqlitePool, id: &str) -> Result<()> {
    sqlx::query("DELETE FROM tester_sessions WHERE tester_id = ?").bind(id).execute(pool).await?;
    Ok(())
}

/// 產生一次性登入連結的密碼；之前沒用掉的失效。
pub async fn create_link(pool: &SqlitePool, id: &str) -> Result<(String, i64)> {
    let token = random_token()?;
    let expires = now() + LINK_TTL;
    let mut tx = begin(pool).await?;
    let ok: Option<i64> = sqlx::query_scalar("SELECT 1 FROM testers WHERE id = ? AND disabled_at IS NULL").bind(id).fetch_optional(&mut *tx).await?;
    if ok.is_none() {
        return invalid("這個帳號不存在或已停用");
    }
    sqlx::query("DELETE FROM tester_logins WHERE tester_id = ? AND used_at IS NULL").bind(id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO tester_logins(token_hash, tester_id, expires_at) VALUES (?,?,?)").bind(hash(&token)).bind(id).bind(expires).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((token, expires))
}

/// 連結是給誰的；只看、不使用。
pub async fn link_owner(pool: &SqlitePool, token: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT t.name FROM tester_logins l JOIN testers t ON t.id = l.tester_id WHERE l.token_hash = ? AND l.used_at IS NULL AND l.expires_at > ? AND t.disabled_at IS NULL")
        .bind(hash(token))
        .bind(now())
        .fetch_optional(pool)
        .await?)
}

/// 用連結換成登入；用過、過期、停用都回 `None`（不說明原因）。
pub async fn redeem(pool: &SqlitePool, token: &str, ip: &str) -> Result<Option<(Actor, String)>> {
    let session = random_token()?;
    let mut tx = begin(pool).await?;
    let who: Option<(String, String)> = sqlx::query_as("SELECT t.id, t.name FROM tester_logins l JOIN testers t ON t.id = l.tester_id WHERE l.token_hash = ? AND l.used_at IS NULL AND l.expires_at > ? AND t.disabled_at IS NULL")
        .bind(hash(token))
        .bind(now())
        .fetch_optional(&mut *tx)
        .await?;
    let Some((id, name)) = who else { return Ok(None) };
    sqlx::query("UPDATE tester_logins SET used_at = ?, used_ip = ? WHERE token_hash = ?").bind(now()).bind(ip).bind(hash(token)).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO tester_sessions(token_hash, tester_id, created_at, last_seen, ip) VALUES (?,?,?,?,?)").bind(hash(&session)).bind(&id).bind(now()).bind(now()).bind(ip).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM tester_sessions WHERE last_seen < ?").bind(now() - IDLE).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some((Actor { id, name }, session)))
}

pub async fn session(pool: &SqlitePool, token: &str) -> Result<Option<Actor>> {
    let h = hash(token);
    let row: Option<(String, String, i64)> = sqlx::query_as("SELECT t.id, t.name, s.last_seen FROM tester_sessions s JOIN testers t ON t.id = s.tester_id WHERE s.token_hash = ? AND s.last_seen > ? AND t.disabled_at IS NULL")
        .bind(&h)
        .bind(now() - IDLE)
        .fetch_optional(pool)
        .await?;
    let Some((id, name, seen)) = row else { return Ok(None) };
    // 一小時記一次就夠，不必每個請求都寫入。
    if now() - seen > 3600 {
        sqlx::query("UPDATE tester_sessions SET last_seen = ? WHERE token_hash = ?").bind(now()).bind(&h).execute(pool).await?;
    }
    Ok(Some(Actor { id, name }))
}

/// 這台裝置什麼時候登入的。
pub async fn session_since(pool: &SqlitePool, token: &str) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar("SELECT created_at FROM tester_sessions WHERE token_hash = ?").bind(hash(token)).fetch_optional(pool).await?)
}

pub async fn logout(pool: &SqlitePool, token: &str) -> Result<()> {
    sqlx::query("DELETE FROM tester_sessions WHERE token_hash = ?").bind(hash(token)).execute(pool).await?;
    Ok(())
}

// ---- 測試組 ----

pub async fn teams(pool: &SqlitePool) -> Result<Vec<Team>> {
    let mut out: Vec<Team> = sqlx::query_as::<_, (String, String)>("SELECT id, name FROM test_teams ORDER BY name, id").fetch_all(pool).await?.into_iter().map(|(id, name)| Team { id, name, members: vec![], projects: vec![] }).collect();
    for (team, id, role) in sqlx::query_as::<_, (String, String, String)>("SELECT m.team_id, m.tester_id, m.role FROM test_team_members m JOIN testers t ON t.id = m.tester_id ORDER BY m.role, t.name").fetch_all(pool).await? {
        if let Some(t) = out.iter_mut().find(|t| t.id == team) {
            t.members.push(TeamMember { id, role: TeamRole::parse(&role) });
        }
    }
    for (team, pid) in sqlx::query_as::<_, (String, String)>("SELECT team_id, project_id FROM test_team_projects").fetch_all(pool).await? {
        if let Some(t) = out.iter_mut().find(|t| t.id == team) {
            t.projects.push(pid);
        }
    }
    Ok(out)
}

/// 新增（`id` 空白）或整組取代。專案只能屬於一組，會從原本的組移過來。
pub async fn save_team(pool: &SqlitePool, team: &Team) -> Result<String> {
    let name = required("測試組名稱", &team.name, 60)?;
    if !team.projects.is_empty() && !team.members.iter().any(|m| m.role == TeamRole::Lead) {
        return invalid("有負責專案的測試組至少要有一位負責人");
    }
    let mut tx = begin(pool).await?;
    let id = if team.id.is_empty() {
        let id = new_id();
        sqlx::query("INSERT INTO test_teams(id, name) VALUES (?,?)").bind(&id).bind(&name).execute(&mut *tx).await?;
        id
    } else {
        if sqlx::query("UPDATE test_teams SET name = ? WHERE id = ?").bind(&name).bind(&team.id).execute(&mut *tx).await?.rows_affected() == 0 {
            return Err(Error::NotFound);
        }
        team.id.clone()
    };
    sqlx::query("DELETE FROM test_team_members WHERE team_id = ?").bind(&id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM test_team_projects WHERE team_id = ?").bind(&id).execute(&mut *tx).await?;
    for m in &team.members {
        let n = sqlx::query("INSERT OR REPLACE INTO test_team_members(team_id, tester_id, role) SELECT ?, id, ? FROM testers WHERE id = ?").bind(&id).bind(m.role.as_str()).bind(&m.id).execute(&mut *tx).await?.rows_affected();
        if n == 0 {
            return invalid("名單裡有不存在的測試帳號");
        }
    }
    for p in &team.projects {
        sqlx::query("INSERT OR REPLACE INTO test_team_projects(project_id, team_id) VALUES (?,?)").bind(p).bind(&id).execute(&mut *tx).await?;
    }
    free_items(&mut tx).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn remove_team(pool: &SqlitePool, id: &str) -> Result<()> {
    let mut tx = begin(pool).await?;
    for sql in ["DELETE FROM test_team_members WHERE team_id = ?", "DELETE FROM test_team_projects WHERE team_id = ?", "DELETE FROM test_teams WHERE id = ?"] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    free_items(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// 已經不在組裡或停用的人，手上沒測的項目變回未分派；已判定的保留。
pub(crate) async fn free_items(c: &mut sqlx::SqliteConnection) -> Result<()> {
    const GONE: &str = "result = 'pending' AND assignee_id IS NOT NULL AND round_id IN (SELECT id FROM test_rounds WHERE status IN ('preparing','testing'))
        AND NOT EXISTS (SELECT 1 FROM test_rounds r JOIN test_team_projects p ON p.project_id = r.project_id JOIN test_team_members m ON m.team_id = p.team_id JOIN testers t ON t.id = m.tester_id
            WHERE r.id = test_items.round_id AND m.tester_id = test_items.assignee_id AND t.disabled_at IS NULL)";
    sqlx::query(&format!("UPDATE test_rounds SET rev = rev + 1 WHERE id IN (SELECT round_id FROM test_items WHERE {GONE})")).execute(&mut *c).await?;
    sqlx::query(&format!("UPDATE test_items SET assignee_id = NULL, assignee = NULL, rev = rev + 1 WHERE {GONE}")).execute(c).await?;
    Ok(())
}

/// 這個人在這個專案的角色；不在負責的測試組裡就是 `None`。
pub async fn role(pool: &SqlitePool, pid: &str, tester: &str) -> Result<Option<TeamRole>> {
    Ok(sqlx::query_scalar::<_, String>("SELECT m.role FROM test_team_projects p JOIN test_team_members m ON m.team_id = p.team_id JOIN testers t ON t.id = m.tester_id WHERE p.project_id = ? AND m.tester_id = ? AND t.disabled_at IS NULL")
        .bind(pid)
        .bind(tester)
        .fetch_optional(pool)
        .await?
        .map(|r| TeamRole::parse(&r)))
}

pub async fn projects_of(pool: &SqlitePool, tester: &str) -> Result<Vec<(String, TeamRole)>> {
    Ok(sqlx::query_as::<_, (String, String)>("SELECT p.project_id, m.role FROM test_team_projects p JOIN test_team_members m ON m.team_id = p.team_id WHERE m.tester_id = ?")
        .bind(tester)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(p, r)| (p, TeamRole::parse(&r)))
        .collect())
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Colleague {
    pub id: String,
    pub name: String,
    pub role: String,
}

/// 這個專案可以分派的人。
pub async fn crew(pool: &SqlitePool, pid: &str) -> Result<Vec<Colleague>> {
    Ok(sqlx::query_as("SELECT t.id, t.name, m.role FROM test_team_projects p JOIN test_team_members m ON m.team_id = p.team_id JOIN testers t ON t.id = m.tester_id WHERE p.project_id = ? AND t.disabled_at IS NULL ORDER BY t.name")
        .bind(pid)
        .fetch_all(pool)
        .await?)
}

pub async fn team_name(pool: &SqlitePool, pid: &str) -> Result<String> {
    Ok(sqlx::query_scalar("SELECT t.name FROM test_team_projects p JOIN test_teams t ON t.id = p.team_id WHERE p.project_id = ?").bind(pid).fetch_optional(pool).await?.unwrap_or_default())
}
