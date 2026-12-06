//! Local SQLite storage. Schema is identical to the React Native app's `tbl_notes`.
//! DB lives at `~/.mynote/MyNote_v2.db` (a fresh file; migrate old data via JSON import).

use std::path::PathBuf;

use rusqlite::{params, Connection};

use crate::crypto;
use crate::models::{BackupRow, ExportFile, ExportNote, NoteItem};

pub const APP_FOLDER: &str = ".mynote";
pub const DB_FILE: &str = "MyNote_v2.db";

/// Result of an insert attempt (mirrors the RN return codes 00 / 10 / 99).
pub enum InsertOutcome {
    Inserted,
    TagExists,
    Failed,
}

/// Directory where the app keeps its data (`~/.mynote`).
pub fn app_dir() -> PathBuf {
    let mut dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.push(APP_FOLDER);
    dir
}

/// Full path to the SQLite database file.
pub fn db_path() -> PathBuf {
    let mut p = app_dir();
    p.push(DB_FILE);
    p
}

/// Open (creating the folder if needed) and ensure the schema exists.
pub fn open() -> rusqlite::Result<Connection> {
    let dir = app_dir();
    let _ = std::fs::create_dir_all(&dir);
    let conn = Connection::open(db_path())?;
    create_table(&conn)?;
    Ok(conn)
}

pub fn create_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS tbl_notes(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            note_group VARCHAR(255),
            note_tag VARCHAR(255),
            updt VARCHAR(64),
            note_text VARCHAR(10240000),
            delete_key VARCHAR(255)
        )",
        [],
    )?;
    Ok(())
}

/// Timestamp in the RN app's `moment` format: `YYYY-MM-DDTHH:mm:ss.SSS`.
pub fn now_string() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string()
}

/// Insert a note (`note_text` should already be encrypted). Rejects duplicate
/// `(group, tag, delete_key)` like the RN app.
pub fn insert_note(
    conn: &Connection,
    note_group: &str,
    note_tag: &str,
    encrypted_text: &str,
    delete_key: &str,
) -> rusqlite::Result<InsertOutcome> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tbl_notes WHERE note_group = ?1 AND note_tag = ?2 AND delete_key = ?3",
        params![note_group, note_tag, delete_key],
        |r| r.get(0),
    )?;

    if exists > 0 {
        return Ok(InsertOutcome::TagExists);
    }

    let affected = conn.execute(
        "INSERT INTO tbl_notes (note_group, note_tag, updt, note_text, delete_key) VALUES (?1,?2,?3,?4,?5)",
        params![note_group, note_tag, now_string(), encrypted_text, delete_key],
    )?;

    Ok(if affected > 0 {
        InsertOutcome::Inserted
    } else {
        InsertOutcome::Failed
    })
}

/// All notes in a group whose `delete_key` matches (newest first).
pub fn retrieve_all(
    conn: &Connection,
    note_group: &str,
    delete_key: &str,
) -> rusqlite::Result<Vec<NoteItem>> {
    let mut stmt = conn.prepare(
        "SELECT id, note_tag, updt FROM tbl_notes WHERE note_group = ?1 AND delete_key = ?2 ORDER BY id DESC",
    )?;
    let rows = stmt.query_map(params![note_group, delete_key], |r| {
        Ok(NoteItem {
            id: r.get(0)?,
            note_tag: r.get(1)?,
            updt: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// Encrypted `note_text` for one row.
pub fn retrieve_detail(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT note_text FROM tbl_notes WHERE id = ?1")?;
    let mut rows = stmt.query(params![id])?;
    if let Some(row) = rows.next()? {
        Ok(Some(row.get(0)?))
    } else {
        Ok(None)
    }
}

/// Delete rows by id; returns number deleted.
pub fn delete_notes(conn: &Connection, ids: &[i64]) -> rusqlite::Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let placeholders = std::iter::repeat("?")
        .take(ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("DELETE FROM tbl_notes WHERE id IN ({placeholders})");
    let params: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|i| i as &dyn rusqlite::ToSql).collect();
    conn.execute(&sql, params.as_slice())
}

/// Update a note's (already encrypted) text and timestamp.
pub fn update_note(conn: &Connection, id: i64, encrypted_text: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE tbl_notes SET note_text = ?1, updt = ?2 WHERE id = ?3",
        params![encrypted_text, now_string(), id],
    )
}

/// Full-text search across a group: decrypt each note and substring-match (case-insensitive).
///
/// Like [`retrieve_all`], only notes saved with the current key (`delete_key`) are considered,
/// so the results are always notes that "Browse all notes" would list too.
pub fn search_all(
    conn: &Connection,
    note_group: &str,
    delete_key: &str,
    search_text: &str,
    key: &str,
) -> rusqlite::Result<Vec<NoteItem>> {
    let mut stmt = conn.prepare(
        "SELECT id, note_tag, updt, note_text FROM tbl_notes WHERE note_group = ?1 AND delete_key = ?2 ORDER BY id DESC",
    )?;
    let needle = search_text.trim().to_lowercase();
    let rows = stmt.query_map(params![note_group, delete_key], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (id, note_tag, updt, note_text) = row?;
        if let Some(plain) = crypto::decrypt(&note_text, key) {
            if plain.to_lowercase().contains(&needle) {
                out.push(NoteItem { id, note_tag, updt });
            }
        }
    }
    Ok(out)
}

/// Build an export payload for the given ids, decrypting each note.
pub fn export_notes(
    conn: &Connection,
    ids: &[i64],
    key: &str,
) -> rusqlite::Result<Option<ExportFile>> {
    if ids.is_empty() {
        return Ok(None);
    }
    let placeholders = std::iter::repeat("?")
        .take(ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT id, note_group, note_tag, updt, note_text FROM tbl_notes WHERE id IN ({placeholders})"
    );
    let mut stmt = conn.prepare(&sql)?;
    let params: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|i| i as &dyn rusqlite::ToSql).collect();

    let rows = stmt.query_map(params.as_slice(), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;

    let mut note_group = String::new();
    let mut note_list = Vec::new();
    for row in rows {
        let (id, group, tag, updt, text) = row?;
        if note_group.is_empty() {
            note_group = group;
        }
        // decrypt, falling back to the raw stored text (matches RN behavior)
        let note_text = crypto::decrypt(&text, key).unwrap_or(text);
        note_list.push(ExportNote {
            id,
            note_tag: tag,
            update_time: updt,
            note_text,
        });
    }

    if note_list.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ExportFile { note_group, note_list }))
    }
}

/// Bulk-import notes into a group, encrypting each.
pub fn import_notes(
    conn: &mut Connection,
    note_group: &str,
    notes: &[ExportNote],
    key: &str,
    delete_key: &str,
) -> rusqlite::Result<()> {
    let now = now_string();
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO tbl_notes (note_group, note_tag, updt, note_text, delete_key) VALUES (?1,?2,?3,?4,?5)",
        )?;
        for n in notes {
            let encrypted = crypto::encrypt(&n.note_text, key);
            stmt.execute(params![note_group, n.note_tag, now, encrypted, delete_key])?;
        }
    }
    tx.commit()
}

/// All rows serialized for a cloud backup (full table).
pub fn all_rows_for_backup(conn: &Connection) -> rusqlite::Result<Vec<BackupRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, note_group, note_tag, note_text, delete_key, updt FROM tbl_notes ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(BackupRow {
            id: r.get(0)?,
            note_group: r.get(1)?,
            note_tag: r.get(2)?,
            note_content: r.get(3)?,
            delete_key: r.get(4)?,
            updt: r.get(5)?,
        })
    })?;
    rows.collect()
}

/// Wipe the table and re-insert the given rows (cloud restore).
pub fn replace_all(conn: &mut Connection, rows: &[BackupRow]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM tbl_notes", [])?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO tbl_notes (note_group, note_tag, updt, note_text, delete_key) VALUES (?1,?2,?3,?4,?5)",
        )?;
        for row in rows {
            stmt.execute(params![
                row.note_group,
                row.note_tag,
                row.updt,
                row.note_content,
                row.delete_key
            ])?;
        }
    }
    tx.commit()
}

/// Validate an import file's contents (each note must have a non-empty tag and text).
pub fn file_is_valid(content: &str) -> bool {
    match serde_json::from_str::<ExportFile>(content) {
        Ok(file) => {
            !file.note_list.is_empty()
                && file
                    .note_list
                    .iter()
                    .all(|n| !n.note_tag.trim().is_empty() && !n.note_text.trim().is_empty())
        }
        Err(_) => false,
    }
}
