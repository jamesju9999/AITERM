//! Agent 資料庫技能的唯讀判定（見 `2026-10-19-agent-db-skill-design.md`）。
//!
//! 寧可錯擋：被擋的唯讀查詢只會讓 Agent 收到錯誤訊息改寫，錯放一句寫入的代價大得多。

/// 唯讀查詢可以用的開頭關鍵字。
const READ_STARTS: &[&str] = &["SELECT", "WITH", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "VALUES", "TABLE"];

/// 出現在任何位置都不算唯讀的關鍵字（寫入、DDL、權限、程序呼叫、連線狀態變更）。
/// `INTO` 擋 `SELECT … INTO new_table`。
const WRITE_WORDS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "MERGE", "UPSERT", "REPLACE", "DROP", "ALTER", "CREATE", "TRUNCATE", "RENAME",
    "GRANT", "REVOKE", "EXEC", "EXECUTE", "CALL", "DO", "COPY", "LOAD", "ATTACH", "DETACH", "VACUUM", "REINDEX",
    "LOCK", "SET", "PRAGMA", "INTO", "COMMIT", "ROLLBACK", "BEGIN", "SAVEPOINT", "ANALYZE", "CLUSTER", "REFRESH",
    "IMPORT", "UNLOAD", "OPTIMIZE", "PREPARE", "DEALLOCATE", "LISTEN", "NOTIFY", "DISCARD", "RESET", "USE",
    // SQL Server：能讀遠端資料來源／本機檔案、或長時間占用鎖的唯讀外觀語法。
    "OPENROWSET", "OPENQUERY", "OPENDATASOURCE", "WAITFOR", "DBCC", "SHUTDOWN", "RECONFIGURE", "UPDLOCK", "XLOCK",
    "TABLOCKX", "HOLDLOCK",
];

/// 去掉註解，字串常值與引號識別字換成空白（裡面的字不算關鍵字）。
/// 註解或字串沒有結束就回 `None`：判斷不了，當成不是唯讀。
fn strip(sql: &str) -> Option<String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '-' && next == Some('-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            if i >= chars.len() {
                return None;
            }
            i += 2;
            out.push(' ');
        } else if c == '\'' || c == '"' || c == '`' {
            // 兩個連續的引號是跳脫，字串還沒結束。
            i += 1;
            loop {
                match chars.get(i) {
                    None => return None,
                    Some(&q) if q == c && chars.get(i + 1) == Some(&c) => i += 2,
                    Some(&q) if q == c => {
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                }
            }
            out.push(' ');
        } else if c == '$' {
            // PostgreSQL 的 $tag$ … $tag$ 字串。
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if chars.get(j) == Some(&'$') {
                let tag: String = chars[i..=j].iter().collect();
                let rest: String = chars[j + 1..].iter().collect();
                match rest.find(&tag) {
                    Some(end) => i = j + 1 + rest[..end].chars().count() + tag.chars().count(),
                    None => return None,
                }
                out.push(' ');
            } else {
                out.push(c);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    Some(out)
}

/// 這句 SQL 是不是唯讀查詢。
pub fn is_read_only(sql: &str) -> bool {
    let Some(body) = strip(sql) else { return false };
    // 只能有一個敘述：第一個 `;` 之後只能剩空白（或更多 `;`）。
    let mut parts = body.splitn(2, ';');
    let first = parts.next().unwrap_or("");
    if parts.next().is_some_and(|rest| rest.chars().any(|c| !c.is_whitespace() && c != ';')) {
        return false;
    }
    let words: Vec<String> = first
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    match words.first() {
        Some(w) if READ_STARTS.contains(&w.as_str()) => !words.iter().any(|w| WRITE_WORDS.contains(&w.as_str())),
        _ => false,
    }
}

/// 一句 SQL 的風險類別（桌面版資料庫寫入管控用）。
/// 順序即嚴重度：`Read` < `Write` < `Destructive`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SqlClass {
    /// 唯讀查詢。
    Read,
    /// 一般寫入：INSERT、有 WHERE 的 UPDATE／DELETE、CREATE 等。
    Write,
    /// 破壞性或判斷不了：DROP／TRUNCATE／ALTER／權限、沒有 WHERE 的 UPDATE／DELETE、
    /// 多語句、程序呼叫、不認得的開頭、註解或字串沒結束。
    Destructive,
}

/// 這些字出現在任何位置都是破壞性。
const DESTRUCTIVE_ANYWHERE: &[&str] = &["DROP", "TRUNCATE", "ALTER", "GRANT", "REVOKE", "OPENROWSET", "OPENQUERY", "OPENDATASOURCE"];
/// 這些字當開頭是破壞性（程序呼叫，看不出做什麼）。
const DESTRUCTIVE_STARTS: &[&str] = &["EXEC", "EXECUTE", "CALL", "DO"];
/// 當開頭算一般寫入的字。
const WRITE_STARTS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "MERGE", "UPSERT", "REPLACE", "CREATE", "COPY", "LOAD", "IMPORT", "RENAME", "SET",
    "USE", "BEGIN", "COMMIT", "ROLLBACK", "SAVEPOINT", "PRAGMA", "VACUUM", "REINDEX", "ANALYZE", "REFRESH", "LOCK",
    "ATTACH", "DETACH", "OPTIMIZE", "CLUSTER", "PREPARE", "DEALLOCATE", "DISCARD", "RESET", "LISTEN", "NOTIFY",
];

enum Tok {
    Word(String),
    Open,
    Close,
}

fn tokens(segment: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<Tok>| {
        if !word.is_empty() {
            out.push(Tok::Word(word.to_ascii_uppercase()));
            word.clear();
        }
    };
    for c in segment.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            match c {
                '(' => out.push(Tok::Open),
                ')' => out.push(Tok::Close),
                _ => {}
            }
        }
    }
    flush(&mut word, &mut out);
    out
}

/// 有沒有「沒有 WHERE 的 UPDATE／DELETE」。WHERE 要跟動詞在同一層括號。
/// `ON DELETE CASCADE`、`ON DUPLICATE KEY UPDATE`、`DO UPDATE`、`FOR UPDATE` 不是動詞。
fn has_unfiltered_dml(toks: &[Tok]) -> bool {
    let mut depth: i32 = 0;
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Open => depth += 1,
            Tok::Close => depth -= 1,
            Tok::Word(w) if w == "DELETE" || w == "UPDATE" => {
                let prev = if i > 0 { if let Tok::Word(p) = &toks[i - 1] { p.as_str() } else { "" } } else { "" };
                if matches!(prev, "ON" | "KEY" | "DO" | "FOR") {
                    continue;
                }
                let mut d = depth;
                let mut found = false;
                for t2 in &toks[i + 1..] {
                    match t2 {
                        Tok::Open => d += 1,
                        Tok::Close => {
                            d -= 1;
                            if d < depth {
                                break;
                            }
                        }
                        Tok::Word(x) if x == "WHERE" && d == depth => {
                            found = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if !found {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 把一句 SQL 分成讀取／一般寫入／破壞性。判斷不了就往高風險放。
pub fn classify(sql: &str) -> SqlClass {
    if is_read_only(sql) {
        return SqlClass::Read;
    }
    let Some(body) = strip(sql) else { return SqlClass::Destructive };
    let segments: Vec<&str> = body.split(';').filter(|s| !s.trim().is_empty()).collect();
    match segments.len() {
        0 => return SqlClass::Read, // 空白或只有註解：不會執行任何東西
        1 => {}
        _ => return SqlClass::Destructive,
    }
    let toks = tokens(segments[0]);
    let words: Vec<&str> = toks
        .iter()
        .filter_map(|t| if let Tok::Word(w) = t { Some(w.as_str()) } else { None })
        .collect();
    let first = words.first().copied().unwrap_or("");
    if DESTRUCTIVE_STARTS.contains(&first) || words.iter().any(|w| DESTRUCTIVE_ANYWHERE.contains(w)) {
        return SqlClass::Destructive;
    }
    if has_unfiltered_dml(&toks) {
        return SqlClass::Destructive;
    }
    if WRITE_STARTS.contains(&first) || READ_STARTS.contains(&first) {
        // 讀取開頭但被判成非唯讀（SELECT … INTO、FOR UPDATE、帶寫入的 WITH）一律算一般寫入。
        return SqlClass::Write;
    }
    SqlClass::Destructive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_reads_that_reach_outside_the_database_are_not_read_only_and_are_destructive() {
        for sql in [
            "SELECT * FROM OPENROWSET('SQLNCLI', 'Server=x;Trusted_Connection=yes;', 'SELECT 1')",
            "SELECT * FROM OPENROWSET(BULK 'C:\\secrets.txt', SINGLE_CLOB) AS t",
            "SELECT * FROM OPENQUERY(linked, 'SELECT 1')",
            "SELECT * FROM OPENDATASOURCE('SQLNCLI','Data Source=x').db.dbo.t",
            "SELECT * FROM t WITH (UPDLOCK, HOLDLOCK)",
            "WAITFOR DELAY '00:10:00'",
            "DBCC CHECKDB",
        ] {
            assert!(!is_read_only(sql), "{sql}");
        }
        for sql in ["SELECT * FROM OPENROWSET('SQLNCLI', 'x', 'SELECT 1')", "SELECT * FROM OPENQUERY(linked, 'SELECT 1')", "WAITFOR DELAY '00:10:00'", "DBCC CHECKDB"] {
            assert_eq!(classify(sql), SqlClass::Destructive, "{sql}：能碰外部資料來源或拖住伺服器，「分級」不能直接放行");
        }
        // 一般 T-SQL 讀取照常放行。
        for sql in ["SELECT TOP 10 * FROM dbo.Orders ORDER BY Id DESC", "SELECT [Name], N'中文' AS x FROM dbo.t WITH (NOLOCK)", "WITH c AS (SELECT 1 AS n) SELECT * FROM c"] {
            assert!(is_read_only(sql), "{sql}");
        }
    }

    #[test]
    fn classify_covers_the_three_classes() {
        use SqlClass::*;
        let cases: &[(&str, SqlClass)] = &[
            ("SELECT * FROM t", Read),
            ("  with x as (select 1) select * from x;", Read),
            ("SELECT 'DROP TABLE x'", Read),
            ("/* DROP */ SELECT 1", Read),
            ("", Read),
            ("-- 只有註解", Read),
            ("INSERT INTO t VALUES (1)", Write),
            ("UPDATE t SET a = 1 WHERE id = 2", Write),
            ("DELETE FROM t WHERE id = 2", Write),
            ("CREATE TABLE t (a int)", Write),
            ("CREATE TABLE c (id int REFERENCES p(id) ON DELETE CASCADE)", Write),
            ("INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 2", Write),
            ("INSERT INTO t VALUES (1) ON CONFLICT (id) DO UPDATE SET a = 2", Write),
            ("SELECT * FROM t FOR UPDATE", Write),
            ("SELECT * INTO backup FROM t", Write),
            ("UPDATE t SET a = (SELECT x FROM u WHERE id = 1) WHERE id = 2", Write),
            ("SET search_path = x", Write),
            ("BEGIN", Write),
            ("DROP TABLE t", Destructive),
            ("truncate t", Destructive),
            ("ALTER TABLE t ADD c int", Destructive),
            ("GRANT ALL ON t TO u", Destructive),
            ("DELETE FROM t", Destructive),
            ("UPDATE t SET a = 1", Destructive),
            ("UPDATE t SET a = (SELECT x FROM u WHERE id = 1)", Destructive),
            ("DELETE FROM t WHERE id IN (SELECT id FROM u); DROP TABLE t", Destructive),
            ("SELECT 1; SELECT 2", Destructive),
            ("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", Destructive),
            ("EXPLAIN ANALYZE DELETE FROM t", Destructive),
            ("MERGE INTO t USING s ON 1=1 WHEN MATCHED THEN DELETE", Destructive),
            ("EXEC sp_who", Destructive),
            ("CALL do_things()", Destructive),
            ("DO $$ BEGIN PERFORM 1; END $$", Destructive),
            ("SELECT 1 /* 沒關的註解; DELETE FROM t", Destructive),
            ("SELECT 'unterminated", Destructive),
            ("FROBNICATE t", Destructive),
        ];
        for (sql, want) in cases {
            assert_eq!(classify(sql), *want, "{sql}");
        }
    }

    #[test]
    fn classes_are_ordered_by_severity() {
        assert!(SqlClass::Read < SqlClass::Write && SqlClass::Write < SqlClass::Destructive);
    }

    #[test]
    fn plain_reads_pass() {
        for sql in [
            "SELECT * FROM orders",
            "  select id, name from users where id = 1;",
            "WITH t AS (SELECT 1 AS x) SELECT x FROM t",
            "SHOW TABLES",
            "DESCRIBE orders",
            "EXPLAIN SELECT * FROM orders",
            "SELECT 'DELETE FROM x' AS note",
            "SELECT \"update\" FROM t",
            "SELECT 1 -- DROP TABLE x\n",
            "SELECT /* INSERT */ 1",
            "SELECT $$ DROP TABLE x $$",
            "SELECT 'it''s; DELETE' FROM t",
            "SELECT updated_at, created_by FROM t",
        ] {
            assert!(is_read_only(sql), "應該是唯讀：{sql}");
        }
    }

    #[test]
    fn writes_ddl_and_tricks_are_blocked() {
        for sql in [
            "INSERT INTO t VALUES (1)",
            "update t set a = 1",
            "DELETE FROM t",
            "DROP TABLE t",
            "CREATE TABLE t (a int)",
            "TRUNCATE t",
            "SELECT 1; DELETE FROM t",
            "SELECT * INTO backup FROM t",
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
            "EXPLAIN ANALYZE DELETE FROM t",
            "EXEC sp_who",
            "CALL do_things()",
            "PRAGMA journal_mode = DELETE",
            "SET search_path = x",
            "",
            "   ",
            "-- 只有註解",
            "SELECT 1 /* 沒關的註解; DELETE FROM t",
            "SELECT 'unterminated",
            "SELECT $a$ DROP",
            "MERGE INTO t USING s ON 1=1 WHEN MATCHED THEN DELETE",
        ] {
            assert!(!is_read_only(sql), "應該擋下：{sql}");
        }
    }

    #[test]
    fn a_trailing_semicolon_is_fine() {
        assert!(is_read_only("SELECT 1;"));
        assert!(is_read_only("SELECT 1; ;  \n"));
    }
}
