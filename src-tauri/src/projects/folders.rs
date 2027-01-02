//! 本機專案的兩個資料夾：看板資料（卡片、附件、派工用的工作資料夾）與程式碼。
//!
//! 以前只有看板資料夾，建立時由使用者選位置，程式碼要到 Agent 協作再選一次，常有人選錯。
//! 新建的專案只選程式碼資料夾，看板資料放在 AITerm 自己的位置；舊專案維持原樣，不搬動。
use std::path::{Path, PathBuf};

use sqlx::{sqlite::SqliteConnectOptions, SqlitePool};

use super::{find_aitprj, naming, read_meta, write_meta, ProjectError, ProjectHandle, ProjectMeta, ProjectRegistry};
use crate::tasks::repo_check;

/// AITerm 保管看板資料的位置。刻意不用系統的應用程式資料區：派工時會在這裡開工作資料夾跑
/// 建置與測試，macOS 那個路徑含空白、有些工具也會略過隱藏資料夾，都會出問題。
pub fn managed_root() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("AITerm").join("projects")
}

fn io(e: impl std::fmt::Display) -> ProjectError {
    ProjectError::Io(e.to_string())
}

/// 使用者選的程式碼資料夾能不能用。不要求是 git：要用到 git 的地方自己會檢查並提供初始化。
pub fn check_code_dir(dir: &str) -> Result<(), String> {
    let p = Path::new(dir);
    if !p.is_absolute() {
        return Err(format!("程式碼資料夾必須是完整路徑：{dir}"));
    }
    if !p.is_dir() {
        return Err(format!("找不到程式碼資料夾：{dir}"));
    }
    // 舊專案有人把看板資料夾直接當程式庫用，那種照樣可以選。
    if repo_check::is_board_folder(p) && !p.join(".git").exists() {
        return Err("這是 AITerm 的看板專案資料夾，不是程式碼。請選放程式碼的資料夾。".into());
    }
    Ok(())
}

/// 這個專案的程式碼資料夾：團隊用的優先，其次是記住的；都沒有就是還沒選。
pub async fn code_dir(pool: &SqlitePool) -> Result<Option<String>, sqlx::Error> {
    crate::tasks::formations::repo_path(pool).await
}

/// 設定程式碼資料夾。原本那個在這台電腦上不見了（搬走、或專案是從別台電腦帶來的）時，
/// 指著它的卡片一起改過來，不然每張都派不出去。有團隊時要走 `agents::relocate_repo`，分支也要處理。
pub async fn set_code_dir(pool: &SqlitePool, dir: &str) -> Result<(), String> {
    check_code_dir(dir)?;
    let old = repo_check::saved_project_repo(pool).await.map_err(|e| e.to_string())?;
    repo_check::save_project_repo(pool, dir).await.map_err(|e| e.to_string())?;
    if let Some(old) = old.filter(|o| !Path::new(o).is_dir()) {
        sqlx::query("UPDATE tasks SET project_dir = ? WHERE project_dir = ?").bind(dir).bind(old).execute(pool).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 看板資料是不是跟程式碼分開放（新建法）。讀不到專案檔就當舊的。
pub fn is_separate(folder: &Path) -> bool {
    find_aitprj(folder).and_then(|p| read_meta(&p)).is_ok_and(|m| m.separate_code)
}

/// 在這個專案裡做事要在哪個資料夾。舊專案是它自己的資料夾；新專案是程式碼資料夾。
pub async fn work_dir(h: &ProjectHandle) -> Result<PathBuf, String> {
    let dir = if is_separate(&h.path) {
        let d = code_dir(&h.pool).await.map_err(|e| e.to_string())?;
        PathBuf::from(d.ok_or_else(|| format!("「{}」還沒選程式碼資料夾，請到「設定 → 專案」設定", h.name))?)
    } else {
        h.path.clone()
    };
    if !dir.is_dir() {
        return Err(format!("這台電腦上找不到這個專案的資料夾：{}", dir.display()));
    }
    Ok(dir)
}

impl ProjectRegistry {
    /// 建立新專案：看板資料放在 `root` 底下，程式碼資料夾只記路徑、不動它。
    pub async fn create_managed(&self, root: &Path, name: &str, description: &str, code: &str) -> Result<ProjectHandle, ProjectError> {
        if name.trim().is_empty() {
            return Err(io("專案名稱不能是空的"));
        }
        if !code.is_empty() {
            check_code_dir(code).map_err(ProjectError::Io)?;
        }
        let mut meta = ProjectMeta::new(name, description);
        meta.separate_code = true;
        // 同名專案也不會撞在一起；名稱截短，免得 Windows 的路徑太長。
        let short: String = naming::safe_folder_name(name).chars().take(40).collect();
        let short = naming::safe_folder_name(&short);
        let folder = root.join(format!("{short}-{}", &meta.id[..8]));
        std::fs::create_dir_all(&folder).map_err(io)?;
        write_meta(&folder.join(format!("{short}.aitprj")), &meta)?;
        let handle = self.open_folder(&folder).await?;
        if !code.is_empty() {
            repo_check::save_project_repo(&handle.pool, code).await.map_err(|e| ProjectError::Db(e.to_string()))?;
        }
        Ok(handle)
    }
}

/// 把專案複製成一個可以帶到別台電腦的資料夾，回傳它的位置。程式碼不在裡面。
pub async fn export(h: &ProjectHandle, parent: &Path) -> Result<PathBuf, ProjectError> {
    let meta = read_meta(&find_aitprj(&h.path)?)?;
    let dest = parent.join(naming::safe_folder_name(&meta.name));
    if let (Ok(a), Ok(b)) = (parent.canonicalize(), h.path.canonicalize()) {
        if a.starts_with(&b) {
            return Err(io("不能匯出到專案自己的資料夾裡"));
        }
    }
    if dest.exists() {
        return Err(io(format!("已經有這個資料夾，請換個位置：{}", dest.display())));
    }
    std::fs::create_dir(&dest).map_err(io)?;
    let done = copy_project(h, &dest).await;
    if done.is_err() {
        // 剛剛才由這裡建立的，不留下看起來像成功的半套。
        let _ = std::fs::remove_dir_all(&dest);
    }
    done.map(|_| dest)
}

async fn copy_project(h: &ProjectHandle, dest: &Path) -> Result<(), ProjectError> {
    let db = |e: sqlx::Error| ProjectError::Db(e.to_string());
    // 直接複製使用中的資料庫檔可能拿到寫到一半的內容，所以請 SQLite 自己產生一份。
    sqlx::query("VACUUM INTO ?").bind(dest.join("tasks.db").to_string_lossy().into_owned()).execute(&h.pool).await.map_err(db)?;
    let copy = SqlitePool::connect_with(SqliteConnectOptions::new().filename(dest.join("tasks.db"))).await.map_err(db)?;
    let portable = make_portable(&copy, &h.path).await;
    copy.close().await;
    portable.map_err(db)?;
    let (from, to) = (h.path.clone(), dest.to_path_buf());
    tokio::task::spawn_blocking(move || copy_files(&from, &to, 0)).await.map_err(io)?.map_err(io)
}

/// 匯出的那份不能再指向原本的資料夾：附件與對話紀錄改成相對路徑，派工的工作資料夾沒帶走就清掉。
async fn make_portable(copy: &SqlitePool, from: &Path) -> Result<(), sqlx::Error> {
    let prefix = format!("{}{}", from.to_string_lossy(), std::path::MAIN_SEPARATOR);
    crate::tasks::store::rewrite_stored_paths(copy, &prefix, "").await?;
    if cfg!(windows) {
        // 相對路徑一律用 `/`（見 `tasks::to_stored_path`），帶到 macOS／Linux 才讀得到。
        for (table, col) in [("tasks", "transcript_path"), ("tasks", "session_path"), ("task_attachments", "stored_path")] {
            sqlx::query(&format!("UPDATE {table} SET {col} = REPLACE({col}, '\\', '/') WHERE {col} LIKE 'tasks\\%'")).execute(copy).await?;
        }
    }
    sqlx::query("UPDATE tasks SET worktree_path = NULL, worktree_branch = NULL").execute(copy).await?;
    sqlx::query("UPDATE agents SET worktree_path = NULL").execute(copy).await?;
    Ok(())
}

/// 派工用的 git 工作資料夾綁著這台電腦的程式庫，帶到別處沒有用又很大，不複製。
fn copy_files(from: &Path, to: &Path, depth: usize) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let kind = entry.file_type()?;
        if (depth == 0 && text.starts_with("tasks.db")) || (depth == 2 && (text == "worktree" || text == "reviews" || text == "claude-settings.json")) || kind.is_symlink() {
            continue;
        }
        let dest = to.join(&name);
        if kind.is_dir() {
            std::fs::create_dir_all(&dest)?;
            copy_files(&entry.path(), &dest, depth + 1)?;
        } else {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::store;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn a_managed_project_keeps_board_data_out_of_the_code_folder() {
        let (root, code) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let reg = ProjectRegistry::new();
        let a = reg.create_managed(root.path(), "訂單 a/b", "說明", &s(code.path())).await.unwrap();
        let b = reg.create_managed(root.path(), "訂單 a/b", "", &s(code.path())).await.unwrap();
        assert_ne!(a.path, b.path, "同名也各自獨立");
        assert!(a.path.starts_with(root.path()) && a.path.join("tasks.db").is_file());
        assert_eq!(std::fs::read_dir(code.path()).unwrap().count(), 0, "程式碼資料夾一個檔案都不能多");
        assert_eq!(code_dir(&a.pool).await.unwrap(), Some(s(code.path())));
        assert_eq!(work_dir(&a).await.unwrap(), code.path());
        assert_eq!(ProjectRegistry::new().open_folder(&a.path).await.unwrap().id, a.id, "重開認得");
    }

    #[tokio::test]
    async fn bad_code_folders_are_refused_before_anything_is_created() {
        let (root, board) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(board.path().join("x.aitprj"), "{}").unwrap();
        let reg = ProjectRegistry::new();
        for (dir, why) in [("relative".to_string(), "完整路徑"), (s(&root.path().join("none")), "找不到"), (s(board.path()), "看板專案資料夾")] {
            let e = reg.create_managed(root.path(), "x", "", &dir).await.unwrap_err().to_string();
            assert!(e.contains(why), "{e}");
        }
        assert!(reg.create_managed(root.path(), "  ", "", "").await.is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn repointing_a_missing_code_folder_takes_its_cards_along_but_a_mere_change_does_not() {
        let (root, a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let p = ProjectRegistry::new().create_managed(root.path(), "x", "", &s(a.path())).await.unwrap();
        let mine = store::create_task(&p.pool, "1", "", &s(a.path()), true, false).await.unwrap();
        let other = store::create_task(&p.pool, "2", "", "/other", true, false).await.unwrap();
        let dir = |id: String| { let pool = p.pool.clone(); async move { store::get_task(&pool, &id).await.unwrap().unwrap().project_dir } };
        set_code_dir(&p.pool, &s(b.path())).await.unwrap();
        assert_eq!(dir(mine.clone()).await, s(a.path()), "原本的資料夾還在：卡片照舊");

        set_code_dir(&p.pool, &s(a.path())).await.unwrap();
        a.close().unwrap();
        set_code_dir(&p.pool, &s(b.path())).await.unwrap();
        assert_eq!(dir(mine).await, s(b.path()), "資料夾不見了（從別台電腦帶來）：卡片要跟著改，不然派不出去");
        assert_eq!(dir(other).await, "/other");
    }

    #[test]
    fn an_old_project_folder_that_is_also_the_code_repo_stays_usable() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("x.aitprj"), "{}").unwrap();
        assert!(check_code_dir(&s(d.path())).is_err());
        std::fs::create_dir(d.path().join(".git")).unwrap();
        assert!(check_code_dir(&s(d.path())).is_ok());
    }

    #[tokio::test]
    async fn work_happens_in_the_old_projects_own_folder_and_needs_a_code_folder_in_new_ones() {
        let root = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let old = reg.create(root.path(), "舊的", "").await.unwrap();
        repo_check::save_project_repo(&old.pool, &s(code.path())).await.unwrap();
        assert_eq!(work_dir(&old).await.unwrap(), old.path, "舊專案的行為不變");

        let new = reg.create_managed(root.path(), "新的", "", "").await.unwrap();
        assert!(work_dir(&new).await.unwrap_err().contains("還沒選程式碼資料夾"));
        repo_check::save_project_repo(&new.pool, "/no/such/dir").await.unwrap();
        assert!(work_dir(&new).await.unwrap_err().contains("找不到"));
    }

    #[tokio::test]
    async fn an_export_opens_elsewhere_with_its_cards_and_files_but_not_the_worktrees() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let reg = ProjectRegistry::new();
        let p = reg.create_managed(root.path(), "帶走", "", "").await.unwrap();
        let id = store::create_task(&p.pool, "卡片", "", "/r", true, false).await.unwrap();
        let png = crate::tasks::task_dir(&p.path, &id).join("attachments").join("a.png");
        store::add_attachment(&p.pool, &id, "a.png", &png.to_string_lossy()).await.unwrap();
        sqlx::query("UPDATE tasks SET worktree_path = '/here/wt', worktree_branch = 'b'").execute(&p.pool).await.unwrap();
        for f in [format!("tasks/{id}/attachments/a.png"), format!("tasks/{id}/worktree/big.o"), format!("tasks/{id}/claude-settings.json"), "agents/a1/worktree/src/x.rs".into(), "reports/r.html".into(), "reports/2027/worktree".into()] {
            let f = p.path.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        }
        let dest = export(&p, out.path()).await.unwrap();
        assert!(dest.join(format!("tasks/{id}/attachments/a.png")).is_file() && dest.join("reports/r.html").is_file());
        assert!(!dest.join(format!("tasks/{id}/worktree")).exists() && !dest.join("agents/a1/worktree").exists());
        assert!(!dest.join(format!("tasks/{id}/claude-settings.json")).exists(), "只在這次執行有用的設定不帶走");
        let there = ProjectRegistry::new().open_folder(&dest).await.unwrap();
        assert_eq!((there.id.as_str(), store::list_tasks(&there.pool).await.unwrap()[0].title.as_str()), (p.id.as_str(), "卡片"));
        // 實機：附件記的是完整路徑，搬走後指回原本那台電腦，打不開。
        let att = store::list_attachments(&there.pool, &id).await.unwrap()[0].stored_path.clone();
        assert_eq!(att, format!("tasks/{id}/attachments/a.png"));
        assert!(crate::tasks::resolve_stored_path(&there.path, &att).is_file());
        assert_eq!(store::get_task(&there.pool, &id).await.unwrap().unwrap().worktree_path, None, "不能指到原本那份的工作資料夾");
        assert_eq!(store::list_attachments(&p.pool, &id).await.unwrap()[0].stored_path, png.to_string_lossy(), "原本的不動");

        let again = export(&p, out.path()).await.unwrap_err().to_string();
        assert!(again.contains("已經有這個資料夾"), "{again}");
        assert!(dest.join("tasks.db").is_file(), "不能動到先前匯出的");
        assert!(export(&p, &p.path.join("tasks")).await.is_err(), "不能匯出到自己裡面");
    }
}
