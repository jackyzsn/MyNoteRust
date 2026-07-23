//! Data structures mirroring the React Native app's `@types/mynote.d.ts` and the
//! JSON shapes used for file export/import and cloud backup.

use serde::{Deserialize, Serialize};

/// A row summary as shown in Browse / Search lists.
#[derive(Debug, Clone)]
pub struct NoteItem {
    pub id: i64,
    pub note_tag: String,
    pub updt: String,
}

/// One note inside an exported / imported JSON file (`noteList` entries).
/// Field names match the RN app exactly (camelCase).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportNote {
    #[serde(default)]
    pub id: i64,
    #[serde(rename = "noteTag")]
    pub note_tag: String,
    #[serde(rename = "updateTime", default)]
    pub update_time: String,
    #[serde(rename = "noteText")]
    pub note_text: String,
}

/// Top-level structure of an export/import file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportFile {
    #[serde(rename = "noteGroup", default)]
    pub note_group: String,
    #[serde(rename = "noteList")]
    pub note_list: Vec<ExportNote>,
}

/// A full note row as serialized into a cloud backup `content` payload.
/// Field names match the RN app's `syncToMongo` / `restoreToDBMongo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRow {
    #[serde(default)]
    pub id: i64,
    pub note_tag: String,
    pub updt: String,
    pub note_content: String,
    pub note_group: String,
    pub delete_key: String,
}

/// A backup entry returned by `GET /api/notes/`.
#[derive(Debug, Clone, Deserialize)]
pub struct BackupMeta {
    pub uuid: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub updt: String,
}

/// Response body of `GET /api/notes/{uuid}`.
#[derive(Debug, Clone, Deserialize)]
pub struct BackupContent {
    pub content: String,
}
