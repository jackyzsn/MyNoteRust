# MyNote (Rust)

A desktop (egui/eframe) port of the React Native **MyNote** secure note / password
manager. Notes are AES-encrypted at rest with a passphrase, stored in a local SQLite
database, and can be exported/imported as JSON or backed up to / restored from a cloud
REST backend.

## Build & run

```sh
cargo run            # debug
cargo run --release  # optimized
cargo test           # crypto + interop tests
```

Data lives in `~/.mynote/`:

| File             | Purpose                                             |
|------------------|-----------------------------------------------------|
| `MyNote_v2.db`   | SQLite database (`tbl_notes`, same schema as the RN app) |
| `setting.json`   | `{ "mongodb": { "backupURL": "…" } }` — cloud backend URL |
| `accent.txt`     | last chosen accent color                            |

## Feature parity with the React Native app

| RN screen            | Status | Notes |
|----------------------|--------|-------|
| Home                 | ✅     | Note group + encryption key, accent color picker, language switch |
| NoteMain (menu)      | ✅     | Browse / New / Search / Import / Backup / Restore |
| New Note             | ✅     | Type or load content from a file, encrypt + insert, duplicate-tag check |
| Browse               | ✅     | List, multi-select delete / export-to-JSON |
| Note Detail          | ✅*    | Decrypt, view/edit toggle, in-note search **highlight**, save-on-exit prompt |
| Search               | ✅     | Decrypt-and-substring search across a group, delete / export |
| Import               | ✅     | Validate + bulk import an exported JSON file |
| Restore from Cloud   | ✅     | List backups, pick one (radio), wipe + reload local DB |
| Backup to Cloud      | ✅     | Uploads all rows to the REST backend |
| Session relock       | ✅     | Returns to Home after 15 min unfocused |
| i18n (EN / 中文)      | ✅     | Same locale files; switch on the Home screen |

\* *Detail in-note search highlights matches; it does not scroll-to / cycle through
matches the way the phone app does (a UI nicety, not a data feature).*

## Encryption compatibility

Crypto is **byte-compatible with the RN app's `react-native-crypto-js`**
(`CryptoJS.AES.encrypt(text, passphrase)`): OpenSSL "Salted__" framing, AES-256-CBC,
key + IV derived via `EVP_BytesToKey` (MD5, 1 iteration). The `delete_key` is
`sha256(passphrase)`. This means notes, exported files, and cloud backups created on
the phone decrypt here, and vice-versa. Verified by tests in `src/crypto.rs` against
real ciphertext produced by the phone's exact library.

## Cloud backend

Uses the same MongoDB REST endpoints as the RN app (`POST/GET /api/notes/`,
`GET /api/notes/{uuid}`). Change the URL in `~/.mynote/setting.json`.

## Fonts

On startup the app tries to load a CJK-capable system font (e.g. macOS
`Arial Unicode.ttf`) so Chinese renders. If none is found, English still works fully.
