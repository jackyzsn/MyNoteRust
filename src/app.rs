//! The egui application: screen state machine, ported from the RN app's navigation stack.

use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

use egui::{Color32, RichText};
use rusqlite::Connection;

use crate::config::{self, Settings};
use crate::i18n::{self, I18n, Lang};
use crate::models::{BackupMeta, BackupRow, ExportFile, NoteItem};
use crate::{cloud, crypto, db};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Home,
    NoteMain,
    NewNote,
    Browse,
    Detail,
    Search,
    Import,
    Restore,
}

/// A background-network result delivered back to the UI thread.
enum NetMsg {
    BackupDone(Result<(), String>),
    Backups(Result<Vec<BackupMeta>, String>),
    RestoreRows(Result<Vec<BackupRow>, String>),
}

/// Modal confirmation dialogs.
enum Modal {
    ConfirmDelete { ids: Vec<i64>, from: Screen },
    ConfirmExport { ids: Vec<i64>, from: Screen },
    ConfirmRestore { uuid: String },
    ExitDetail,
}

/// A cursor position (or selection) to give the note editor once it is shown.
struct PendingCursor {
    /// Character (not byte) offsets.
    start: usize,
    end: usize,
    /// Centre it in the view (search hit) rather than scrolling only if needed (click).
    center: bool,
}

/// One occurrence of the search text inside a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextMatch {
    char_start: usize,
    char_end: usize,
    byte_start: usize,
    byte_end: usize,
}

struct Toast {
    text: String,
    error: bool,
    shown_at: Instant,
}

pub struct MyNoteApp {
    // --- config / session ---
    note_group: String,
    encryption_key: String,
    accent_hex: String,
    settings: Settings,
    i18n: I18n,

    conn: Connection,
    screen: Screen,

    // --- home ---
    show_key: bool,
    show_palette: bool,

    // --- new note ---
    new_tag: String,
    new_content: String,

    // --- browse / search shared list ---
    note_list: Vec<NoteItem>,
    checked: Vec<i64>,

    // --- search ---
    search_text: String,
    search_ran: bool,
    /// The text the listed results were found with (handed to the note when one is opened).
    search_last: String,

    // --- detail ---
    detail_id: i64,
    detail_tag: String,
    detail_backto: Screen,
    detail_content: String,
    detail_original: String,
    detail_decryptable: bool,
    detail_edit: bool,
    detail_search: String,
    /// Index of the current occurrence among the in-note search matches.
    detail_match: usize,
    /// Scroll the current occurrence to the middle of the view on the next frame.
    detail_jump: bool,
    /// The needle `detail_match` belongs to; a change restarts from the first occurrence.
    detail_needle: String,
    /// Cursor / selection to apply to the editor on the next frame.
    detail_pending_cursor: Option<PendingCursor>,
    /// Cursor / selection (character offsets) last seen in the focused editor; `None`
    /// until the editor has been focused in this edit session.
    detail_cursor: Option<(usize, usize)>,
    /// Where the read-only note text was last drawn (lets the tests aim clicks at it).
    #[cfg(test)]
    detail_view_rect: Option<egui::Rect>,

    // --- import ---
    import_path: String,
    import_name: String,
    import_valid: bool,

    // --- restore ---
    backups: Vec<BackupMeta>,
    selected_backup: Option<String>,

    // --- transient UI ---
    toast: Option<Toast>,
    modal: Option<Modal>,

    // --- background networking ---
    busy: bool,
    net_rx: Option<Receiver<NetMsg>>,

    // --- session timeout ---
    unfocused_at: Option<Instant>,
}

impl MyNoteApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::setup_fonts(&cc.egui_ctx);
        Self::setup_style(&cc.egui_ctx);

        let conn = db::open().expect("failed to open database");
        let settings = config::load_settings();
        let accent_hex = config::load_accent();
        let i18n = I18n::new(i18n::detect_lang());

        Self::with_parts(conn, settings, accent_hex, i18n)
    }

    /// Build the app state around an already-open database (also used by the tests).
    fn with_parts(conn: Connection, settings: Settings, accent_hex: String, i18n: I18n) -> Self {
        Self {
            note_group: String::new(),
            encryption_key: String::new(),
            accent_hex,
            settings,
            i18n,
            conn,
            screen: Screen::Home,
            show_key: false,
            show_palette: false,
            new_tag: String::new(),
            new_content: String::new(),
            note_list: Vec::new(),
            checked: Vec::new(),
            search_text: String::new(),
            search_ran: false,
            search_last: String::new(),
            detail_id: 0,
            detail_tag: String::new(),
            detail_backto: Screen::Browse,
            detail_content: String::new(),
            detail_original: String::new(),
            detail_decryptable: true,
            detail_edit: false,
            detail_search: String::new(),
            detail_match: 0,
            detail_jump: false,
            detail_needle: String::new(),
            detail_pending_cursor: None,
            detail_cursor: None,
            #[cfg(test)]
            detail_view_rect: None,
            import_path: String::new(),
            import_name: String::new(),
            import_valid: false,
            backups: Vec::new(),
            selected_backup: None,
            toast: None,
            modal: None,
            busy: false,
            net_rx: None,
            unfocused_at: None,
        }
    }

    /// Best-effort load of a CJK-capable system font so Chinese renders.
    fn setup_fonts(ctx: &egui::Context) {
        let candidates = [
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
            "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
        ];
        for path in candidates {
            if let Ok(bytes) = std::fs::read(path) {
                let mut fonts = egui::FontDefinitions::default();
                fonts.font_data.insert(
                    "cjk".to_owned(),
                    std::sync::Arc::new(egui::FontData::from_owned(bytes)),
                );
                fonts
                    .families
                    .entry(egui::FontFamily::Proportional)
                    .or_default()
                    .push("cjk".to_owned());
                fonts
                    .families
                    .entry(egui::FontFamily::Monospace)
                    .or_default()
                    .push("cjk".to_owned());
                ctx.set_fonts(fonts);
                break;
            }
        }
    }

    /// Light, high-contrast theme (matching the RN app's white background) with larger text.
    fn setup_style(ctx: &egui::Context) {
        use egui::{FontFamily::Proportional, FontId, TextStyle};

        // Force the light theme so the dark-gray note text reads on a white background.
        ctx.set_theme(egui::ThemePreference::Light);

        ctx.all_styles_mut(|style| {
            // Bigger, more readable type scale.
            style.text_styles = [
                (TextStyle::Heading, FontId::new(26.0, Proportional)),
                (TextStyle::Body, FontId::new(18.0, Proportional)),
                (TextStyle::Button, FontId::new(18.0, Proportional)),
                (TextStyle::Monospace, FontId::new(16.0, egui::FontFamily::Monospace)),
                (TextStyle::Small, FontId::new(14.0, Proportional)),
            ]
            .into();

            // White background to match the RN app.
            style.visuals.window_fill = Color32::WHITE;
            style.visuals.panel_fill = Color32::WHITE;

            // A little more breathing room around controls.
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 6.0);
            style.spacing.interact_size.y = 32.0;
        });
    }

    // ---- helpers ----

    fn accent(&self) -> Color32 {
        config::hex_color(&self.accent_hex)
    }

    fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    fn delete_key(&self) -> String {
        crypto::sha256_hex(&self.encryption_key)
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            shown_at: Instant::now(),
        });
    }

    fn goto(&mut self, screen: Screen) {
        self.screen = screen;
    }

    fn reload_browse(&mut self) {
        match db::retrieve_all(&self.conn, &self.note_group, &self.delete_key()) {
            Ok(list) => self.note_list = list,
            Err(e) => self.toast(format!("{e}"), true),
        }
        self.checked.clear();
    }

    fn toggle_check(&mut self, id: i64) {
        if let Some(pos) = self.checked.iter().position(|&x| x == id) {
            self.checked.remove(pos);
        } else {
            self.checked.push(id);
        }
    }

    /// Open a note. `initial_search` pre-fills the in-note search (used when the note is
    /// opened from "search in existing notes") so its matches show straight away.
    fn open_detail(&mut self, id: i64, tag: String, backto: Screen, initial_search: &str) {
        self.detail_id = id;
        self.detail_tag = tag;
        self.detail_backto = backto;
        self.detail_edit = false;
        self.detail_search = initial_search.trim().to_string();
        self.detail_needle = self.detail_search.to_lowercase();
        self.detail_match = 0;
        self.detail_jump = !self.detail_search.is_empty();
        self.detail_pending_cursor = None;
        self.detail_cursor = None;
        self.detail_decryptable = true;

        match db::retrieve_detail(&self.conn, id) {
            Ok(Some(encrypted)) => match crypto::decrypt(&encrypted, &self.encryption_key) {
                Some(plain) => {
                    self.detail_content = plain.clone();
                    self.detail_original = plain;
                    self.detail_decryptable = true;
                }
                None => {
                    self.detail_content = encrypted;
                    self.detail_original.clear();
                    self.detail_decryptable = false;
                    self.toast(self.t("note_not_decrypted"), true);
                }
            },
            Ok(None) => {
                self.toast(self.t("note_not_found"), true);
                self.goto(backto);
                return;
            }
            Err(e) => {
                self.toast(format!("{e}"), true);
                self.goto(backto);
                return;
            }
        }
        self.goto(Screen::Detail);
    }

    fn save_detail(&mut self, go_back: bool) {
        let encrypted = crypto::encrypt(&self.detail_content, &self.encryption_key);
        match db::update_note(&self.conn, self.detail_id, &encrypted) {
            Ok(n) if n > 0 => {
                self.detail_original = self.detail_content.clone();
                self.toast(self.t("note_update_success"), false);
                if go_back {
                    let back = self.detail_backto;
                    self.leave_detail_to(back);
                }
            }
            _ => self.toast(self.t("note_update_failed"), true),
        }
    }

    /// Run "search in existing notes" with the text currently in the search box.
    fn run_search_all(&mut self) {
        let query = self.search_text.trim().to_string();
        if query.is_empty() {
            return;
        }
        match db::search_all(
            &self.conn,
            &self.note_group,
            &self.delete_key(),
            &query,
            &self.encryption_key,
        ) {
            Ok(list) => self.note_list = list,
            Err(e) => {
                self.note_list.clear();
                self.toast(format!("{e}"), true);
            }
        }
        self.checked.clear();
        self.search_ran = true;
        self.search_last = query;
    }

    /// Move to the next occurrence of the in-note search, wrapping to the first after the last.
    fn next_detail_match(&mut self, matches: &[TextMatch]) {
        if matches.is_empty() {
            return;
        }
        let current = self.detail_match.min(matches.len() - 1);
        if self.detail_edit && self.detail_jump {
            // A new search typed while editing has not been shown yet: start at its first hit.
            self.detail_jump = false;
            self.detail_match = current;
        } else {
            self.detail_match = (current + 1) % matches.len();
        }
        self.goto_detail_match(matches);
    }

    /// Bring the current occurrence into view (and select it when editing).
    fn goto_detail_match(&mut self, matches: &[TextMatch]) {
        let Some(m) = matches.get(self.detail_match) else { return };
        if self.detail_edit {
            self.detail_pending_cursor = Some(PendingCursor {
                start: m.char_start,
                end: m.char_end,
                center: true,
            });
        } else {
            self.detail_jump = true;
        }
    }

    /// Edit mode: put a new random password at the cursor (replacing any selected text)
    /// and copy it to the clipboard.
    fn insert_password(&mut self, ctx: &egui::Context) {
        let password = crate::password::generate();
        let char_count = self.detail_content.chars().count();
        // No cursor yet (editor never focused): add at the end of the note.
        let (a, b) = self.detail_cursor.unwrap_or((char_count, char_count));
        let (start, end) = (a.min(b).min(char_count), a.max(b).min(char_count));
        let byte_at = |chars: usize| {
            self.detail_content
                .char_indices()
                .nth(chars)
                .map_or(self.detail_content.len(), |(i, _)| i)
        };
        let (byte_start, byte_end) = (byte_at(start), byte_at(end));
        self.detail_content.replace_range(byte_start..byte_end, &password);

        let after = start + password.chars().count();
        self.detail_cursor = Some((after, after));
        self.detail_pending_cursor = Some(PendingCursor {
            start: after,
            end: after,
            center: false,
        });
        ctx.copy_text(password);
        self.toast(self.t("password_generated"), false);
    }

    fn leave_detail_to(&mut self, back: Screen) {
        self.goto(back);
        if back == Screen::Browse {
            self.reload_browse();
        }
    }

    // ---- background network ----

    fn spawn_backup(&mut self) {
        let rows = match db::all_rows_for_backup(&self.conn) {
            Ok(r) => r,
            Err(e) => {
                self.toast(format!("{e}"), true);
                return;
            }
        };
        let base = self.settings.mongodb.backup_url.clone();
        let (tx, rx): (Sender<NetMsg>, Receiver<NetMsg>) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(NetMsg::BackupDone(cloud::backup(&base, &rows)));
        });
        self.net_rx = Some(rx);
        self.busy = true;
    }

    fn spawn_list_backups(&mut self) {
        let base = self.settings.mongodb.backup_url.clone();
        let (tx, rx): (Sender<NetMsg>, Receiver<NetMsg>) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(NetMsg::Backups(cloud::list_backups(&base)));
        });
        self.net_rx = Some(rx);
        self.busy = true;
    }

    fn spawn_restore(&mut self, uuid: String) {
        let base = self.settings.mongodb.backup_url.clone();
        let (tx, rx): (Sender<NetMsg>, Receiver<NetMsg>) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(NetMsg::RestoreRows(cloud::get_backup(&base, &uuid)));
        });
        self.net_rx = Some(rx);
        self.busy = true;
    }

    fn poll_network(&mut self) {
        let Some(rx) = &self.net_rx else { return };
        let msg = match rx.try_recv() {
            Ok(m) => m,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.busy = false;
                self.net_rx = None;
                return;
            }
        };
        self.busy = false;
        self.net_rx = None;

        match msg {
            NetMsg::BackupDone(Ok(())) => self.toast(self.t("sync_success"), false),
            NetMsg::BackupDone(Err(e)) => {
                self.toast(format!("{}: {e}", self.t("sync_failed")), true)
            }
            NetMsg::Backups(Ok(list)) => {
                self.selected_backup = list.first().map(|b| b.uuid.clone());
                self.backups = list;
            }
            NetMsg::Backups(Err(e)) => {
                self.toast(format!("{}: {e}", self.t("retrieve_failed")), true)
            }
            NetMsg::RestoreRows(Ok(rows)) => match db::replace_all(&mut self.conn, &rows) {
                Ok(()) => {
                    self.toast(self.t("restore_success"), false);
                    self.goto(Screen::NoteMain);
                }
                Err(e) => self.toast(format!("{}: {e}", self.t("restore_failed")), true),
            },
            NetMsg::RestoreRows(Err(e)) => {
                self.toast(format!("{}: {e}", self.t("restore_failed")), true)
            }
        }
    }

    // ---- actions from modal ----

    fn do_delete(&mut self, ids: &[i64], from: Screen) {
        match db::delete_notes(&self.conn, ids) {
            Ok(n) if n > 0 => {
                self.note_list.retain(|item| !ids.contains(&item.id));
                self.checked.clear();
                self.toast(self.t("note_delete_success"), false);
                if from == Screen::Browse {
                    self.goto(Screen::NoteMain);
                }
            }
            _ => self.toast(self.t("note_delete_failed"), true),
        }
    }

    fn do_export(&mut self, ids: &[i64], from: Screen) {
        let data = match db::export_notes(&self.conn, ids, &self.encryption_key) {
            Ok(Some(d)) => d,
            Ok(None) => {
                self.toast(self.t("nothing_export"), true);
                return;
            }
            Err(e) => {
                self.toast(format!("{e}"), true);
                return;
            }
        };
        let default_name = format!(
            "MyNotes_{}.json",
            chrono::Local::now().format("%Y-%m-%dT%H%M%S")
        );
        let picked = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .save_file();
        let Some(path) = picked else { return };

        match serde_json::to_string_pretty(&data)
            .map_err(|e| e.to_string())
            .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
        {
            Ok(()) => {
                self.toast(
                    format!("{} {}", self.t("export_success"), path.display()),
                    false,
                );
                self.checked.clear();
                if from == Screen::Browse {
                    self.goto(Screen::NoteMain);
                }
            }
            Err(e) => self.toast(format!("{}: {e}", self.t("export_failed")), true),
        }
    }
}

impl eframe::App for MyNoteApp {
    // egui 0.35 moved the root callback from `update(ctx, ..)` to `ui(ui, ..)`;
    // panels now attach to a `Ui`. We derive a `Context` handle for the non-panel bits.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Exit the process immediately on a close request. On macOS (especially Touch Bar
        // Macs) the winit/AppKit event-loop teardown throws an NSException while removing a
        // Touch Bar KVO observer, which objc2 turns into a fatal SIGILL — crashing the app on
        // window close. Bailing out here skips that teardown entirely. All DB writes are
        // already committed, so there is nothing to flush.
        if ctx.input(|i| i.viewport().close_requested()) {
            std::process::exit(0);
        }

        self.handle_session_timeout(&ctx);
        self.poll_network();
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        self.render_toast(ui);
        self.render_modal(&ctx);

        match self.screen {
            Screen::Home => self.render_home(ui),
            Screen::NoteMain => self.render_note_main(ui),
            Screen::NewNote => self.render_new_note(ui),
            Screen::Browse => self.render_browse(ui),
            Screen::Detail => self.render_detail(ui),
            Screen::Search => self.render_search(ui),
            Screen::Import => self.render_import(ui),
            Screen::Restore => self.render_restore(ui),
        }
    }
}

impl MyNoteApp {
    fn handle_session_timeout(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        if focused {
            if let Some(since) = self.unfocused_at.take() {
                if since.elapsed().as_secs() > config::SESSION_TIMEOUT_SECS
                    && self.screen != Screen::Home
                {
                    // relock
                    self.encryption_key.clear();
                    self.new_content.clear();
                    self.detail_content.clear();
                    self.note_list.clear();
                    self.checked.clear();
                    self.goto(Screen::Home);
                }
            }
        } else if self.unfocused_at.is_none() {
            self.unfocused_at = Some(Instant::now());
        }
    }

    fn render_toast(&mut self, ui: &mut egui::Ui) {
        let Some(toast) = &self.toast else { return };
        if toast.shown_at.elapsed().as_secs_f32() > 3.0 {
            self.toast = None;
            return;
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        let bg = if toast.error {
            config::hex_color(config::FAIL_BG)
        } else {
            self.accent()
        };
        let text = toast.text.clone();
        egui::Panel::top("toast")
            .frame(egui::Frame::NONE.fill(bg).inner_margin(egui::Margin::same(8)))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(self.t("message")).color(Color32::WHITE).strong());
                    ui.label(RichText::new(text).color(Color32::WHITE));
                });
            });
    }

    fn render_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.modal.take() else { return };
        let accent = self.accent();
        let mut still_open = true;

        match &modal {
            Modal::ConfirmDelete { ids, from } => {
                let (ids, from) = (ids.clone(), *from);
                egui::Window::new(self.t("confirm"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(self.t("q_delete_note"));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(self.t("cancel")).clicked() {
                                still_open = false;
                            }
                            if ui
                                .add(egui::Button::new(RichText::new(self.t("ok")).color(Color32::WHITE)).fill(accent))
                                .clicked()
                            {
                                self.do_delete(&ids, from);
                                still_open = false;
                            }
                        });
                    });
            }
            Modal::ConfirmExport { ids, from } => {
                let (ids, from) = (ids.clone(), *from);
                egui::Window::new(self.t("confirm"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(self.t("q_export_note"));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(self.t("cancel")).clicked() {
                                still_open = false;
                            }
                            if ui
                                .add(egui::Button::new(RichText::new(self.t("ok")).color(Color32::WHITE)).fill(accent))
                                .clicked()
                            {
                                self.do_export(&ids, from);
                                still_open = false;
                            }
                        });
                    });
            }
            Modal::ConfirmRestore { uuid } => {
                let uuid = uuid.clone();
                egui::Window::new(self.t("confirm"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(self.t("q_restore_from_cloud"));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(self.t("cancel")).clicked() {
                                still_open = false;
                            }
                            if ui
                                .add(egui::Button::new(RichText::new(self.t("ok")).color(Color32::WHITE)).fill(accent))
                                .clicked()
                            {
                                self.spawn_restore(uuid.clone());
                                still_open = false;
                            }
                        });
                    });
            }
            Modal::ExitDetail => {
                egui::Window::new(self.t("confirm_exit_title"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(self.t("confirm_exit_body"));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(self.t("not_save")).clicked() {
                                self.detail_content = self.detail_original.clone();
                                let back = self.detail_backto;
                                self.leave_detail_to(back);
                                still_open = false;
                            }
                            if ui
                                .add(egui::Button::new(RichText::new(self.t("save")).color(Color32::WHITE)).fill(accent))
                                .clicked()
                            {
                                self.save_detail(true);
                                still_open = false;
                            }
                        });
                    });
            }
        }

        if still_open {
            self.modal = Some(modal);
        }
    }

    /// A full-width accent action button used in bottom bars.
    fn action_button(&self, ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
        let accent = self.accent();
        let fill = if enabled {
            accent
        } else {
            accent.linear_multiply(0.4)
        };
        ui.add_enabled(
            enabled,
            egui::Button::new(RichText::new(label).color(Color32::WHITE))
                .fill(fill)
                .min_size(egui::vec2(ui.available_width(), 40.0)),
        )
    }

    // ================= SCREENS =================

    fn render_home(&mut self, ui: &mut egui::Ui) {
        // bottom bar: version + palette/settings
        egui::Panel::bottom("home_bottom").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(format!("v{}", config::VERSION));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("lang")
                        .selected_text(self.i18n.lang.label())
                        .show_ui(ui, |ui| {
                            let mut lang = self.i18n.lang;
                            ui.selectable_value(&mut lang, Lang::En, "English");
                            ui.selectable_value(&mut lang, Lang::ZhCn, "中文");
                            if lang != self.i18n.lang {
                                self.i18n = I18n::new(lang);
                            }
                        });
                    if ui.button("🎨").clicked() {
                        self.show_palette = !self.show_palette;
                    }
                    if self.show_palette {
                        for hex in config::ACCENT_COLORS.iter().rev() {
                            let color = config::hex_color(hex);
                            if ui
                                .add(egui::Button::new("  ").fill(color).min_size(egui::vec2(24.0, 24.0)))
                                .clicked()
                            {
                                self.accent_hex = hex.to_string();
                                self.show_palette = false;
                            }
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(24.0);
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(20, 0))
                .show(ui, |ui| {
                    ui.label(self.t("note_group"));
                    ui.add(egui::TextEdit::singleline(&mut self.note_group).desired_width(f32::INFINITY));
                    ui.add_space(12.0);

                    ui.label(self.t("encryption_key"));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.encryption_key)
                                .password(!self.show_key)
                                .desired_width(ui.available_width() - 40.0),
                        );
                        if ui.button(if self.show_key { "🙈" } else { "👁" }).clicked() {
                            self.show_key = !self.show_key;
                        }
                    });

                    ui.add_space(32.0);
                    let can_next = !self.note_group.trim().is_empty()
                        && !self.encryption_key.is_empty();
                    if self.action_button(ui, &self.t("next"), can_next).clicked() {
                        config::save_accent(&self.accent_hex);
                        self.goto(Screen::NoteMain);
                    }
                });
        });
    }

    fn render_note_main(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("nm_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.heading(self.t("note_main"));
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(20, 12))
                .show(ui, |ui| {
                    let items: [(&str, Screen); 6] = [
                        ("browse_all_notes", Screen::Browse),
                        ("add_new_note", Screen::NewNote),
                        ("search_note", Screen::Search),
                        ("import_note_file", Screen::Import),
                        ("sync_to_cloud", Screen::NoteMain), // handled specially below
                        ("restore_from_cloud", Screen::Restore),
                    ];
                    for (i, (key, target)) in items.iter().enumerate() {
                        let label = self.t(key);
                        if self.action_button(ui, &label, !self.busy).clicked() {
                            match i {
                                0 => {
                                    self.reload_browse();
                                    self.goto(Screen::Browse);
                                }
                                1 => {
                                    self.new_tag.clear();
                                    self.new_content.clear();
                                    self.goto(Screen::NewNote);
                                }
                                2 => {
                                    self.note_list.clear();
                                    self.checked.clear();
                                    self.search_text.clear();
                                    self.search_ran = false;
                                    self.search_last.clear();
                                    self.goto(Screen::Search);
                                }
                                3 => {
                                    self.import_path.clear();
                                    self.import_name.clear();
                                    self.import_valid = false;
                                    self.goto(Screen::Import);
                                }
                                4 => self.spawn_backup(),
                                5 => {
                                    self.backups.clear();
                                    self.selected_backup = None;
                                    self.spawn_list_backups();
                                    self.goto(Screen::Restore);
                                }
                                _ => unreachable!(),
                            }
                            let _ = target;
                        }
                        if i < items.len() - 1 {
                            ui.add_space(10.0);
                        }
                    }
                    if self.busy {
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new());
                            ui.label("…");
                        });
                    }
                });
        });
    }

    fn render_new_note(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("new_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.heading(self.t("new_note"));
            ui.add_space(4.0);
        });

        let accent = self.accent();
        egui::Panel::bottom("new_bottom")
            .frame(egui::Frame::NONE.fill(accent).inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    let can_save = !self.new_tag.trim().is_empty();
                    cols[0].vertical_centered(|ui| {
                        if ui
                            .add_enabled(can_save, egui::Button::new(RichText::new(format!("💾 {}", self.t("save"))).color(Color32::WHITE)).fill(accent))
                            .clicked()
                        {
                            let encrypted = crypto::encrypt(&self.new_content, &self.encryption_key);
                            let dk = self.delete_key();
                            match db::insert_note(&self.conn, &self.note_group, &self.new_tag, &encrypted, &dk) {
                                Ok(db::InsertOutcome::Inserted) => {
                                    self.toast(self.t("note_save_success"), false);
                                    self.goto(Screen::NoteMain);
                                }
                                Ok(db::InsertOutcome::TagExists) => {
                                    self.toast(self.t("note_tag_exist"), true)
                                }
                                _ => self.toast(self.t("note_save_failed"), true),
                            }
                        }
                    });
                    cols[1].vertical_centered(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new(format!("✖ {}", self.t("cancel"))).color(Color32::WHITE)).fill(accent))
                            .clicked()
                        {
                            self.goto(Screen::NoteMain);
                        }
                    });
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(16, 8))
                .show(ui, |ui| {
                    let tag_hint = self.t("note_tag");
                    let file_hint = self.t("import_file");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_tag)
                                .hint_text(tag_hint)
                                .desired_width(ui.available_width() - 40.0),
                        );
                        if ui.button("📄").on_hover_text(file_hint).clicked() {
                            if let Some(path) = rfd::FileDialog::new().pick_file() {
                                match std::fs::read_to_string(&path) {
                                    Ok(text) => self.new_content = text,
                                    Err(e) => self.toast(format!("{e}"), true),
                                }
                            }
                        }
                    });
                    ui.add_space(8.0);
                    let area_hint = self.t("note_area");
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.new_content)
                                .hint_text(area_hint)
                                .desired_width(f32::INFINITY)
                                .desired_rows(20),
                        );
                    });
                });
        });
    }

    fn render_note_list_screen(&mut self, ui: &mut egui::Ui, from: Screen) {
        // shared list body used by Browse
        egui::CentralPanel::default().show(ui, |ui| {
            if from == Screen::Search && self.search_ran && self.note_list.is_empty() {
                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(self.t("search_not_found"))
                            .color(config::hex_color(config::MINOR_TEXT)),
                    );
                });
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                let items: Vec<NoteItem> = self.note_list.clone();
                for item in items {
                    ui.horizontal(|ui| {
                        let mut checked = self.checked.contains(&item.id);
                        if ui.checkbox(&mut checked, "").changed() {
                            self.toggle_check(item.id);
                        }
                        let btn = ui.add(
                            egui::Button::new(format!("{}\n{}", item.note_tag, item.updt))
                                .fill(Color32::TRANSPARENT)
                                .min_size(egui::vec2(ui.available_width() - 10.0, 0.0)),
                        );
                        if btn.clicked() {
                            // From the search screen, carry the searched text into the note.
                            let initial_search = if from == Screen::Search {
                                self.search_last.clone()
                            } else {
                                String::new()
                            };
                            self.open_detail(item.id, item.note_tag.clone(), from, &initial_search);
                        }
                    });
                    ui.separator();
                }
            });
        });
    }

    fn render_browse(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("browse_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.heading(self.t("browse_note"));
            ui.add_space(4.0);
        });

        let accent = self.accent();
        egui::Panel::bottom("browse_bottom")
            .frame(egui::Frame::NONE.fill(accent).inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                let has_sel = !self.checked.is_empty();
                ui.columns(3, |cols| {
                    cols[0].vertical_centered(|ui| {
                        if ui.add_enabled(has_sel, egui::Button::new(RichText::new(format!("🗑 {}", self.t("delete"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.modal = Some(Modal::ConfirmDelete { ids: self.checked.clone(), from: Screen::Browse });
                        }
                    });
                    cols[1].vertical_centered(|ui| {
                        if ui.add_enabled(has_sel, egui::Button::new(RichText::new(format!("⬆ {}", self.t("export"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.modal = Some(Modal::ConfirmExport { ids: self.checked.clone(), from: Screen::Browse });
                        }
                    });
                    cols[2].vertical_centered(|ui| {
                        if ui.add(egui::Button::new(RichText::new(format!("✖ {}", self.t("cancel"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.goto(Screen::NoteMain);
                        }
                    });
                });
            });

        self.render_note_list_screen(ui, Screen::Browse);
    }

    fn render_search(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("search_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("⬅").clicked() {
                    self.goto(Screen::NoteMain);
                }
                ui.heading(self.t("search_in_notes"));
            });
            let search_hint = self.t("search_text");
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.search_text)
                        .hint_text(search_hint)
                        .desired_width(ui.available_width() - 44.0),
                );
                let submitted =
                    edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can = !self.search_text.trim().is_empty();
                if ui.add_enabled(can, egui::Button::new("🔍")).clicked() || (submitted && can) {
                    self.run_search_all();
                }
            });
            ui.add_space(4.0);
        });

        let accent = self.accent();
        egui::Panel::bottom("search_bottom")
            .frame(egui::Frame::NONE.fill(accent).inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                let has_sel = !self.checked.is_empty();
                ui.columns(3, |cols| {
                    cols[0].vertical_centered(|ui| {
                        if ui.add_enabled(has_sel, egui::Button::new(RichText::new(format!("🗑 {}", self.t("delete"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.modal = Some(Modal::ConfirmDelete { ids: self.checked.clone(), from: Screen::Search });
                        }
                    });
                    cols[1].vertical_centered(|ui| {
                        if ui.add_enabled(has_sel, egui::Button::new(RichText::new(format!("⬆ {}", self.t("export"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.modal = Some(Modal::ConfirmExport { ids: self.checked.clone(), from: Screen::Search });
                        }
                    });
                    cols[2].vertical_centered(|ui| {
                        if ui.add(egui::Button::new(RichText::new(format!("✖ {}", self.t("cancel"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.goto(Screen::NoteMain);
                        }
                    });
                });
            });

        self.render_note_list_screen(ui, Screen::Search);
    }

    fn render_detail(&mut self, ui: &mut egui::Ui) {
        let accent = self.accent();
        let tag_display = if self.detail_tag.chars().count() > 20 {
            let s: String = self.detail_tag.chars().collect::<Vec<_>>()[..12].iter().collect();
            format!("{s}…")
        } else {
            self.detail_tag.clone()
        };

        // In-note search: recomputed every frame so it follows edits to the note and the query.
        let needle = self.detail_search.trim().to_lowercase();
        if needle != self.detail_needle {
            self.detail_needle = needle.clone();
            self.detail_match = 0;
            self.detail_jump = !needle.is_empty();
        }
        let matches = find_matches(&self.detail_content, &needle);
        if !matches.is_empty() {
            self.detail_match = self.detail_match.min(matches.len() - 1);
        }

        let search_hint = self.t("search_text");
        egui::Panel::top("detail_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("⬅").clicked() {
                    if self.detail_content != self.detail_original {
                        self.modal = Some(Modal::ExitDetail);
                    } else {
                        let back = self.detail_backto;
                        self.leave_detail_to(back);
                    }
                }
                ui.heading(tag_display);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let icon = if self.detail_edit { "🔒" } else { "✏" };
                    if ui.button(icon).on_hover_text(self.t("save")).clicked() {
                        if self.detail_edit && self.detail_content != self.detail_original {
                            self.modal = Some(Modal::ExitDetail);
                        } else if self.detail_decryptable {
                            self.detail_edit = !self.detail_edit;
                        }
                    }
                    if self.detail_edit
                        && ui.button("🔑").on_hover_text(self.t("generate_password")).clicked()
                    {
                        self.insert_password(ui.ctx());
                    }
                    let search_box = ui.add(
                        egui::TextEdit::singleline(&mut self.detail_search)
                            .hint_text(search_hint)
                            .desired_width(140.0),
                    );
                    // Enter in the search box jumps to the next occurrence.
                    if search_box.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.next_detail_match(&matches);
                    }
                });
            });
            // Search status: "current / total" plus a Next button, or "no results".
            // (Kept inside a horizontal row: a bare right-to-left layout here would claim
            // all the remaining height and push the note off the screen.)
            if !needle.is_empty() {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let minor = config::hex_color(config::MINOR_TEXT);
                        if matches.is_empty() {
                            ui.label(RichText::new(self.t("search_not_found")).color(minor));
                        } else {
                            let next = egui::Button::new(
                                RichText::new(format!("{} ⬇", self.t("search_next")))
                                    .color(Color32::WHITE),
                            )
                            .fill(accent);
                            if ui.add(next).clicked() {
                                self.next_detail_match(&matches);
                            }
                            ui.label(
                                RichText::new(format!(
                                    "{} / {}",
                                    self.detail_match + 1,
                                    matches.len()
                                ))
                                .color(minor),
                            );
                        }
                    });
                });
            }
            ui.add_space(4.0);
        });

        egui::Panel::bottom("detail_bottom")
            .frame(egui::Frame::NONE.fill(accent).inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    let can_save = self.detail_edit && self.detail_decryptable && !self.detail_content.trim().is_empty();
                    cols[0].vertical_centered(|ui| {
                        if ui.add_enabled(can_save, egui::Button::new(RichText::new(format!("💾 {}", self.t("save"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.save_detail(true);
                        }
                    });
                    cols[1].vertical_centered(|ui| {
                        if ui.add(egui::Button::new(RichText::new(format!("✖ {}", self.t("cancel"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            if self.detail_content != self.detail_original {
                                self.modal = Some(Modal::ExitDetail);
                            } else {
                                let back = self.detail_backto;
                                self.leave_detail_to(back);
                            }
                        }
                    });
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    let viewport_height = ui.available_height();
                    // The same scroll area serves both modes, so switching keeps the position.
                    egui::ScrollArea::vertical()
                        .id_salt("detail_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.detail_edit {
                                self.render_detail_editor(ui);
                            } else {
                                self.detail_cursor = None;
                                self.render_detail_view(ui, &matches, viewport_height);
                            }
                        });
                });
        });
    }

    /// Edit mode: the note in a text editor. Applies any pending cursor / selection
    /// (from a click in view mode or a search hit) and scrolls it into view.
    fn render_detail_editor(&mut self, ui: &mut egui::Ui) {
        use egui::text::{CCursor, CCursorRange};

        let id = egui::Id::new("detail_editor");
        let pending = self.detail_pending_cursor.take();
        if let Some(p) = &pending {
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(p.start),
                CCursor::new(p.end),
            )));
            state.store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
        }

        let output = egui::TextEdit::multiline(&mut self.detail_content)
            .id(id)
            .desired_width(f32::INFINITY)
            .desired_rows(24)
            .show(ui);

        // Only reported while the editor has focus, so the position survives a click
        // on the generate-password button.
        if let Some(range) = output.cursor_range {
            self.detail_cursor = Some((range.primary.index.0, range.secondary.index.0));
        }

        if let Some(p) = pending {
            let cursor = output
                .galley
                .pos_from_cursor(CCursor::new(p.start))
                .translate(output.galley_pos.to_vec2());
            let align = if p.center { Some(egui::Align::Center) } else { None };
            ui.scroll_to_rect(cursor.expand2(egui::vec2(0.0, 4.0)), align);
        }
    }

    /// View mode: the note as read-only text with search hits highlighted. Clicking the
    /// text switches to edit mode with the cursor exactly at the clicked character.
    fn render_detail_view(&mut self, ui: &mut egui::Ui, matches: &[TextMatch], viewport_height: f32) {
        use egui::text::CCursor;

        let mut job = highlight_job(&self.detail_content, matches, self.detail_match, self.accent());
        job.wrap.max_width = ui.available_width();
        let galley = ui.painter().layout_job(job);

        // Fill at least the visible area so a click below a short note still counts.
        let size = egui::vec2(
            ui.available_width(),
            galley.size().y.max(viewport_height - 4.0),
        );
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        #[cfg(test)]
        {
            self.detail_view_rect = Some(rect);
        }
        ui.painter()
            .galley(rect.min, galley.clone(), config::hex_color(config::MAJOR_TEXT));

        if self.detail_jump {
            self.detail_jump = false;
            if let Some(m) = matches.get(self.detail_match) {
                let hit = galley
                    .pos_from_cursor(CCursor::new(m.char_start))
                    .translate(rect.min.to_vec2());
                ui.scroll_to_rect(hit, Some(egui::Align::Center));
            }
        }

        let response = if self.detail_decryptable {
            response.on_hover_cursor(egui::CursorIcon::Text)
        } else {
            response
        };
        if response.clicked() && self.detail_decryptable {
            if let Some(pos) = response.interact_pointer_pos() {
                let at = galley.cursor_from_pos(pos - rect.min).index.0;
                self.detail_edit = true;
                self.detail_pending_cursor = Some(PendingCursor {
                    start: at,
                    end: at,
                    center: false,
                });
            }
        }
    }

    fn render_import(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("import_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("⬅").clicked() {
                    self.goto(Screen::NoteMain);
                }
                ui.heading(self.t("import_note"));
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.label(self.t("import_file"));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.import_name)
                                .desired_width(ui.available_width() - 40.0)
                                .interactive(false),
                        );
                        if ui.button("📂").clicked() {
                            if let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() {
                                match std::fs::read_to_string(&path) {
                                    Ok(content) => {
                                        if db::file_is_valid(&content) {
                                            self.import_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                                            self.import_path = path.to_string_lossy().to_string();
                                            self.import_valid = true;
                                        } else {
                                            self.import_name.clear();
                                            self.import_path.clear();
                                            self.import_valid = false;
                                            self.toast(self.t("file_invalid"), true);
                                        }
                                    }
                                    Err(e) => self.toast(format!("{e}"), true),
                                }
                            }
                        }
                    });
                    ui.add_space(24.0);
                    if self.action_button(ui, &self.t("import"), self.import_valid).clicked() {
                        self.run_import();
                    }
                });
        });
    }

    fn run_import(&mut self) {
        let content = match std::fs::read_to_string(&self.import_path) {
            Ok(c) => c,
            Err(e) => {
                self.toast(format!("{e}"), true);
                return;
            }
        };
        let file: ExportFile = match serde_json::from_str(&content) {
            Ok(f) => f,
            Err(_) => {
                self.toast(self.t("import_failed"), true);
                return;
            }
        };
        let dk = self.delete_key();
        let group = self.note_group.clone();
        let key = self.encryption_key.clone();
        match db::import_notes(&mut self.conn, &group, &file.note_list, &key, &dk) {
            Ok(()) => {
                self.toast(format!("{} {}", self.t("import_success"), self.import_name), false);
                self.goto(Screen::NoteMain);
            }
            Err(e) => self.toast(format!("{}: {e}", self.t("import_failed")), true),
        }
    }

    fn render_restore(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("restore_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("⬅").clicked() {
                    self.goto(Screen::NoteMain);
                }
                ui.heading(self.t("restore_cloud"));
                if self.busy {
                    ui.add(egui::Spinner::new());
                }
            });
            ui.add_space(4.0);
        });

        let accent = self.accent();
        egui::Panel::bottom("restore_bottom")
            .frame(egui::Frame::NONE.fill(accent).inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    let can = self.selected_backup.is_some() && !self.busy;
                    cols[0].vertical_centered(|ui| {
                        if ui.add_enabled(can, egui::Button::new(RichText::new(format!("♻ {}", self.t("restore"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            if let Some(uuid) = self.selected_backup.clone() {
                                self.modal = Some(Modal::ConfirmRestore { uuid });
                            }
                        }
                    });
                    cols[1].vertical_centered(|ui| {
                        if ui.add(egui::Button::new(RichText::new(format!("✖ {}", self.t("cancel"))).color(Color32::WHITE)).fill(accent)).clicked() {
                            self.goto(Screen::NoteMain);
                        }
                    });
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let backups = self.backups.clone();
                for b in backups {
                    ui.horizontal(|ui| {
                        let selected = self.selected_backup.as_deref() == Some(b.uuid.as_str());
                        if ui.radio(selected, "").clicked() {
                            self.selected_backup = Some(b.uuid.clone());
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&b.device).color(config::hex_color(config::MAJOR_TEXT)));
                            ui.label(RichText::new(&b.updt).color(config::hex_color(config::MINOR_TEXT)));
                        });
                    });
                    ui.separator();
                }
            });
        });
    }
}

/// Find every non-overlapping, case-insensitive occurrence of `needle` (already lowercased)
/// in `text`. Offsets are reported both in characters (for cursors) and bytes (for slicing).
fn find_matches(text: &str, needle: &str) -> Vec<TextMatch> {
    // Compare character by character so the offsets always refer to the original text,
    // even for characters whose lowercase form has a different byte length.
    fn fold(c: char) -> char {
        c.to_lowercase().next().unwrap_or(c)
    }
    let needle: Vec<char> = needle.chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let hay: Vec<(usize, char)> = text.char_indices().map(|(b, c)| (b, fold(c))).collect();
    let byte_at = |char_idx: usize| hay.get(char_idx).map_or(text.len(), |&(b, _)| b);

    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()].iter().map(|&(_, c)| c).eq(needle.iter().copied()) {
            let end = i + needle.len();
            out.push(TextMatch {
                char_start: i,
                char_end: end,
                byte_start: byte_at(i),
                byte_end: byte_at(end),
            });
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Build the `LayoutJob` for a note with its search `matches` highlighted. The `current`
/// occurrence gets the solid accent colour; the others a fainter tint of it.
fn highlight_job(
    text: &str,
    matches: &[TextMatch],
    current: usize,
    accent: Color32,
) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let major = config::hex_color(config::MAJOR_TEXT);
    let font_id = egui::FontId::proportional(18.0);
    let plain = TextFormat { font_id: font_id.clone(), color: major, ..Default::default() };

    let mut job = LayoutJob::default();
    let mut start = 0usize;
    for (i, m) in matches.iter().enumerate() {
        if m.byte_start > start {
            job.append(&text[start..m.byte_start], 0.0, plain.clone());
        }
        let format = if i == current {
            TextFormat {
                font_id: font_id.clone(),
                color: Color32::WHITE,
                background: accent,
                ..Default::default()
            }
        } else {
            TextFormat {
                font_id: font_id.clone(),
                color: major,
                background: accent.linear_multiply(0.35),
                ..Default::default()
            }
        };
        job.append(&text[m.byte_start..m.byte_end], 0.0, format);
        start = m.byte_end;
    }
    if start < text.len() {
        job.append(&text[start..], 0.0, plain);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str, needle: &str) -> Vec<(usize, usize)> {
        find_matches(text, needle).iter().map(|m| (m.char_start, m.char_end)).collect()
    }

    const NOTE: &str = "first line\nsecond line has apple\nthird APPLE line";

    /// An app over an in-memory database holding one note, logged in and showing that note.
    fn app_showing_note(initial_search: &str) -> MyNoteApp {
        let conn = Connection::open_in_memory().unwrap();
        db::create_table(&conn).unwrap();
        let mut app = MyNoteApp::with_parts(
            conn,
            Settings::default(),
            "#6FCF97".to_string(),
            I18n::new(Lang::En),
        );
        app.note_group = "g".into();
        app.encryption_key = "k".into();
        let dk = app.delete_key();
        db::insert_note(&app.conn, "g", "fruit", &crypto::encrypt(NOTE, "k"), &dk).unwrap();
        db::insert_note(&app.conn, "g", "other", &crypto::encrypt("nothing here", "k"), &dk).unwrap();
        // A note in the same group saved under a different key must never show up.
        db::insert_note(
            &app.conn,
            "g",
            "foreign",
            &crypto::encrypt("apple under another key", "zzz"),
            &crypto::sha256_hex("zzz"),
        )
        .unwrap();

        app.search_text = " apple ".into();
        app.run_search_all();
        assert_eq!(app.note_list.len(), 1);
        assert_eq!(app.note_list[0].note_tag, "fruit");
        assert_eq!(app.search_last, "apple");

        let id = app.note_list[0].id;
        app.open_detail(id, "fruit".into(), Screen::Search, initial_search);
        assert_eq!(app.screen, Screen::Detail);
        app
    }

    fn frame(ctx: &egui::Context, app: &mut MyNoteApp, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(460.0, 780.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| app.render_detail(ui));
    }

    /// Click at `offset` from the top-left of the note text; returns the editor cursor index.
    fn click_and_get_cursor(offset: egui::Vec2) -> usize {
        let ctx = egui::Context::default();
        let mut app = app_showing_note("");
        frame(&ctx, &mut app, vec![]);
        let pos = app.detail_view_rect.expect("note text was drawn").min + offset;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pos), button(true)]);
        assert!(!app.detail_edit);
        frame(&ctx, &mut app, vec![button(false)]);
        assert!(app.detail_edit, "a click on the note switches to edit mode");
        frame(&ctx, &mut app, vec![]);

        let id = egui::Id::new("detail_editor");
        assert!(ctx.memory(|m| m.has_focus(id)), "the editor is focused, ready for input");
        let state = egui::TextEdit::load_state(&ctx, id).expect("editor state");
        let range = state.cursor.char_range().expect("cursor set");
        assert_eq!(range.primary.index, range.secondary.index);
        range.primary.index.0
    }

    fn editor_cursor(ctx: &egui::Context) -> (usize, usize) {
        let state = egui::TextEdit::load_state(ctx, egui::Id::new("detail_editor")).expect("editor state");
        let range = state.cursor.char_range().expect("cursor set");
        (range.primary.index.0, range.secondary.index.0)
    }

    #[test]
    fn generated_password_goes_to_the_cursor_and_the_clipboard() {
        let ctx = egui::Context::default();
        let mut app = app_showing_note("");
        app.detail_edit = true;
        // Cursor between "first" and " line".
        app.detail_pending_cursor = Some(PendingCursor { start: 5, end: 5, center: false });
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        assert_eq!(app.detail_cursor, Some((5, 5)));

        let input = egui::RawInput::default();
        let output = ctx.run_ui(input, |ui| app.insert_password(ui.ctx()));
        let copied: Vec<&String> = output
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(copied.len(), 1, "the password is copied to the clipboard");
        let password = copied[0].clone();
        assert_eq!(password.chars().count(), 12);
        assert_eq!(app.detail_content, NOTE.replacen("first", &format!("first{password}"), 1));

        frame(&ctx, &mut app, vec![]);
        assert_eq!(editor_cursor(&ctx), (17, 17), "the cursor sits right after the password");
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("detail_editor"))));
    }

    #[test]
    fn generated_password_replaces_the_selection_after_multibyte_text() {
        let ctx = egui::Context::default();
        let mut app = app_showing_note("");
        app.detail_content = "世界 old end".into();
        app.detail_edit = true;
        app.detail_pending_cursor = Some(PendingCursor { start: 6, end: 3, center: false });
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        app.insert_password(&ctx);
        assert!(app.detail_content.starts_with("世界 "));
        assert!(app.detail_content.ends_with(" end"));
        assert_eq!(app.detail_content.chars().count(), 3 + 12 + 4);
        assert_eq!(app.detail_cursor, Some((15, 15)));
    }

    #[test]
    fn generated_password_is_appended_when_the_editor_was_never_focused() {
        let ctx = egui::Context::default();
        let mut app = app_showing_note("");
        app.detail_edit = true;
        frame(&ctx, &mut app, vec![]);
        assert_eq!(app.detail_cursor, None);
        app.insert_password(&ctx);
        assert!(app.detail_content.starts_with(NOTE));
        assert_eq!(app.detail_content.chars().count(), NOTE.chars().count() + 12);
    }

    #[test]
    fn click_in_view_mode_places_cursor_at_clicked_character() {
        // Top-left corner: start of the note.
        assert_eq!(click_and_get_cursor(egui::vec2(0.5, 3.0)), 0);
        // Far right of the first row: end of "first line".
        assert_eq!(click_and_get_cursor(egui::vec2(400.0, 3.0)), "first line".len());
        // Blank space well below the text: end of the note.
        assert_eq!(click_and_get_cursor(egui::vec2(50.0, 500.0)), NOTE.chars().count());
    }

    #[test]
    fn click_lands_between_the_right_characters() {
        // Aim at the gap just before "line" on the first row, using the real glyph layout.
        let ctx = egui::Context::default();
        let mut app = app_showing_note("");
        frame(&ctx, &mut app, vec![]);
        let job = highlight_job(NOTE, &[], 0, app.accent());
        let galley = ctx.fonts_mut(|f| f.layout_job(job));
        let x = galley.pos_from_cursor(egui::text::CCursor::new(6usize)).min.x;
        assert_eq!(click_and_get_cursor(egui::vec2(x + 0.5, 3.0)), 6);
    }

    #[test]
    fn note_opened_from_search_shows_the_search_and_next_wraps() {
        let ctx = egui::Context::default();
        let mut app = app_showing_note("apple");
        assert_eq!(app.detail_search, "apple");
        assert!(app.detail_jump);
        frame(&ctx, &mut app, vec![]);
        assert!(!app.detail_jump, "the first hit was scrolled to");
        // Panels settle their size over a couple of frames.
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        // The search status row must stay one line tall and leave the screen to the note.
        let note_area = app.detail_view_rect.expect("note text was drawn");
        assert!(note_area.min.y < 160.0, "note starts at y={}", note_area.min.y);
        assert!(note_area.height() > 500.0, "note area is {} tall", note_area.height());

        let matches = find_matches(&app.detail_content, "apple");
        assert_eq!(matches.len(), 2);
        assert_eq!(app.detail_match, 0);
        app.next_detail_match(&matches);
        assert_eq!(app.detail_match, 1);
        assert!(app.detail_jump);
        app.next_detail_match(&matches);
        assert_eq!(app.detail_match, 0, "after the last hit, Next starts over");
    }

    #[test]
    fn search_row_stays_one_line_tall() {
        // Type a search into a note that is already on screen (the row appears mid-session),
        // in view mode and in edit mode, with and without hits.
        for (edit, query) in [(false, "apple"), (false, "zzz"), (true, "apple"), (true, "zzz")] {
            let ctx = egui::Context::default();
            // Use the app's real spacing: the row once grew a little every frame with it.
            MyNoteApp::setup_style(&ctx);
            let mut app = app_showing_note("");
            for _ in 0..3 {
                frame(&ctx, &mut app, vec![]);
            }
            let before = app.detail_view_rect.expect("note text was drawn").min.y;
            app.detail_search = query.into();
            for _ in 0..30 {
                frame(&ctx, &mut app, vec![]);
            }
            let after = app.detail_view_rect.expect("note text was drawn").min.y;
            assert!(
                after - before < 50.0,
                "search row for {query:?} grew the header by {} px",
                after - before
            );

            // The same must hold while editing: measure where the editor ends up.
            app.detail_edit = edit;
            if edit {
                for _ in 0..4 {
                    frame(&ctx, &mut app, vec![]);
                }
                let top = ctx
                    .read_response(egui::Id::new("detail_editor"))
                    .expect("editor was drawn")
                    .rect
                    .min
                    .y;
                assert!(top < 200.0, "editor for {query:?} starts at y={top}");
            }
        }
    }

    #[test]
    fn finds_all_occurrences_case_insensitively() {
        assert_eq!(spans("Apple pie, APPLE tart, apple", "apple"), vec![(0, 5), (11, 16), (23, 28)]);
    }

    #[test]
    fn no_match_and_empty_needle() {
        assert!(spans("nothing here", "xyz").is_empty());
        assert!(spans("nothing here", "").is_empty());
        assert!(spans("", "a").is_empty());
    }

    #[test]
    fn matches_do_not_overlap() {
        assert_eq!(spans("aaaa", "aa"), vec![(0, 2), (2, 4)]);
    }

    #[test]
    fn offsets_are_correct_after_multibyte_text() {
        let text = "密码 İstanbul key=密码";
        let found = find_matches(text, "密码");
        assert_eq!(found.len(), 2);
        for m in &found {
            assert_eq!(&text[m.byte_start..m.byte_end], "密码");
        }
        assert_eq!((found[1].char_start, found[1].char_end), (16, 18));
        // A needle after a character whose lowercase form is longer in bytes.
        let key = find_matches(text, "key");
        assert_eq!(&text[key[0].byte_start..key[0].byte_end], "key");
    }
}
