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

    // --- detail ---
    detail_id: i64,
    detail_tag: String,
    detail_backto: Screen,
    detail_content: String,
    detail_original: String,
    detail_decryptable: bool,
    detail_edit: bool,
    detail_search: String,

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
            detail_id: 0,
            detail_tag: String::new(),
            detail_backto: Screen::Browse,
            detail_content: String::new(),
            detail_original: String::new(),
            detail_decryptable: true,
            detail_edit: false,
            detail_search: String::new(),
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

    fn open_detail(&mut self, id: i64, tag: String, backto: Screen) {
        self.detail_id = id;
        self.detail_tag = tag;
        self.detail_backto = backto;
        self.detail_edit = false;
        self.detail_search.clear();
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
                            self.open_detail(item.id, item.note_tag.clone(), from);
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
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_text)
                        .hint_text(search_hint)
                        .desired_width(ui.available_width() - 44.0),
                );
                let can = !self.search_text.trim().is_empty();
                if ui.add_enabled(can, egui::Button::new("🔍")).clicked() {
                    match db::search_all(&self.conn, &self.note_group, &self.search_text, &self.encryption_key) {
                        Ok(list) => self.note_list = list,
                        Err(e) => self.toast(format!("{e}"), true),
                    }
                    self.checked.clear();
                    self.search_ran = true;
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
                    ui.add(
                        egui::TextEdit::singleline(&mut self.detail_search)
                            .hint_text(search_hint)
                            .desired_width(140.0),
                    );
                });
            });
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
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if self.detail_edit {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.detail_content)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(24),
                            );
                        } else {
                            let needle = self.detail_search.trim().to_lowercase();
                            if needle.is_empty() {
                                ui.add(
                                    egui::Label::new(RichText::new(&self.detail_content).color(config::hex_color(config::MAJOR_TEXT)))
                                        .wrap(),
                                );
                            } else {
                                let job = highlight_job(&self.detail_content, &needle, self.accent());
                                ui.add(egui::Label::new(job).wrap());
                            }
                        }
                    });
                });
        });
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

/// Build a highlighted `LayoutJob` for `text`, emphasizing `needle` (already lowercased).
fn highlight_job(text: &str, needle: &str, accent: Color32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let major = config::hex_color(config::MAJOR_TEXT);
    let mut job = LayoutJob::default();
    if needle.is_empty() {
        job.append(text, 0.0, TextFormat { color: major, ..Default::default() });
        return job;
    }
    let lower = text.to_lowercase();
    let mut start = 0usize;
    // Iterate over byte matches in the lowercased copy; slice the original by the same indices.
    while let Some(rel) = lower[start..].find(needle) {
        let mstart = start + rel;
        let mend = mstart + needle.len();
        if mstart > start {
            job.append(&text[start..mstart], 0.0, TextFormat { color: major, ..Default::default() });
        }
        job.append(
            &text[mstart..mend],
            0.0,
            TextFormat {
                color: Color32::WHITE,
                background: accent,
                ..Default::default()
            },
        );
        start = mend;
    }
    if start < text.len() {
        job.append(&text[start..], 0.0, TextFormat { color: major, ..Default::default() });
    }
    job
}
