use rusqlite::{Connection, Result, params};

pub fn init() -> Result<Connection, Box<dyn std::error::Error>> {
    let conn = rusqlite::Connection::open("memory.db")?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS episodes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at INTEGER NOT NULL,
            summary TEXT NOT NULL,
            search_keys TEXT NOT NULL,
            importance INTEGER NOT NULL
        )",
        (),
    )?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS core_state (
            section TEXT PRIMARY KEY,
            content TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        )",
        (),
    )?;

    conn.execute(
        "CREATE VIRTUAL TABLE IF NOT EXISTS episodes_fts USING fts5(
            summary,
            search_keys,
            content='episodes',
            content_rowid='id'
        )",
        (),
    )?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS day_buffer (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at INTEGER NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL
        )",
        (),
    )?;

    conn.execute_batch("PRAGMA journal_mode = WAL;")?;


    Ok(conn)
}

pub fn set_core_section(conn: &Connection, section: &str, content: &str) -> Result<()> {
    if content.trim().is_empty() {
        conn.execute("DELETE FROM core_state WHERE section = ?1", params![section])?;
        return Ok(());
    }
    conn.execute("INSERT INTO core_state (section, content, updated_at) VALUES (?1, ?2, unixepoch()) ON CONFLICT(section) DO UPDATE SET content = excluded.content, updated_at = unixepoch()", params![section, content])?;
    Ok(())
}

pub fn get_core_portrait(conn: &Connection) -> Result<String> {
    let mut all = conn.prepare("SELECT section, content FROM core_state")?;
    let rows = all.query_map([], |row| {
        let section: String = row.get(0)?;
        let content: String = row.get(1)?;
        Ok(format!("{}: {}", section, content))
    })?;

    let mut result = String::new();
    for row in rows {
        let text = row?;
        result.push_str(&text);
        result.push_str("\n\n");
    }
    Ok(result)
}


pub fn save_episode(conn: &Connection, summary: &str, search_keys: &str, importance: i64) -> Result<()> {
    conn.execute("INSERT INTO episodes (created_at, summary, search_keys, importance) VALUES (unixepoch(), ?1, ?2, ?3)", params![summary, search_keys, importance])?;
    let episode_id = conn.last_insert_rowid();
    conn.execute("INSERT INTO episodes_fts (rowid, summary, search_keys) VALUES (?1, ?2, ?3)", params![episode_id, summary, search_keys])?;
    Ok(())

}

pub fn search_episodes(conn: &Connection, query: &str, limit: usize) -> Result<Vec<String>> {
    let mut words: Vec<String> = Vec::new();
    for word in query.split_whitespace() {
        let clean_word: String = word
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        if clean_word.chars().count() >= 3 {
            words.push(clean_word);
        }
    }
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let fts_query = words.join(" OR ");

    let mut stmt = conn.prepare(
        "SELECT date(e.created_at, 'unixepoch', 'localtime'), e.summary
         FROM episodes_fts f
         JOIN episodes e ON e.id = f.rowid
         WHERE episodes_fts MATCH ?1
         ORDER BY f.rank
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![fts_query, limit as i64], |row| {
        let date: String = row.get(0)?;
        let summary: String = row.get(1)?;
        Ok(format!("[{}] {}", date, summary))
    })?;
    rows.collect()
}

pub fn get_recent_episodes(conn: &Connection, days_back: i64, limit: usize) -> Result<Vec<String>> {
    let offset = format!("-{} days", days_back.max(0));
    let mut stmt = conn.prepare(
        "SELECT date(created_at, 'unixepoch', 'localtime'), summary
         FROM episodes
         WHERE created_at >= unixepoch('now', 'localtime', 'start of day', ?1, 'utc')
         ORDER BY created_at DESC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![offset, limit as i64], |row| {
        let date: String = row.get(0)?;
        let summary: String = row.get(1)?;
        Ok(format!("[{}] {}", date, summary))
    })?;
    rows.collect()
}



pub fn append_day_message(conn: &Connection, role: &str, content: &str) -> Result<()> {
    conn.execute("INSERT INTO day_buffer (created_at, role, content) VALUES (unixepoch(), ?1, ?2)", params![role, content])?;
    Ok(())
}

pub fn get_day_messages(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut daym = conn.prepare("SELECT role, content FROM day_buffer ORDER BY id ASC")?;
    let rows = daym.query_map([], |row| {
        let t1: String = row.get(0)?;
        let t2: String = row.get(1)?;
        Ok((t1, t2))
    })?;

    rows.collect()
}

pub fn has_yesterday_messages(conn: &Connection) -> Result<bool> {
    let mut stmt = conn.prepare("SELECT 1 FROM day_buffer WHERE created_at < unixepoch('now', 'localtime', 'start of day', 'utc') LIMIT 1")?;
    stmt.exists([])
}

pub fn clear_day_buffer(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM day_buffer", ())?;
    Ok(())
}
