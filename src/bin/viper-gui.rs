//! viper in a window: the same tracker as the terminal build, drawn by egui,
//! with a menu bar, mouse support, drag and drop and native file dialogs.
//!
//! The editor is `viper::session::Session`, which runs the terminal UI's
//! own drawing code into an in-memory cell buffer. This file paints that
//! buffer, turns window events into the key events the editor already
//! understands, and adds what a window can do that a terminal can't.
//!
//! Build: `cargo run --release --features gui --bin viper-gui [song.vip]`

// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, Event, FontData, FontDefinitions, FontFamily, FontId, Key, Pos2, Rect,
    Sense, Stroke, Vec2, ViewportCommand,
};
use viper::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use viper::ratatui::buffer::Buffer;
use viper::ratatui::style::{Color, Modifier};
use viper::session::{Session, THEMES, VIZ_KINDS};

const REGULAR: &[u8] = include_bytes!("../../assets/fonts/DejaVuSansMono.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/DejaVuSansMono-Bold.ttf");
const ICON: &[u8] = include_bytes!("../../projects/sprites/viper.png");

/// What a terminal's "default colour" means here.
const DEFAULT_FG: Color32 = Color32::from_rgb(192, 202, 245);
const DEFAULT_BG: Color32 = Color32::from_rgb(22, 22, 30);
/// The 16 ANSI colours, for the few places the UI names one.
const ANSI: [Color32; 16] = [
    Color32::from_rgb(21, 22, 30),
    Color32::from_rgb(247, 118, 142),
    Color32::from_rgb(158, 206, 106),
    Color32::from_rgb(224, 175, 104),
    Color32::from_rgb(122, 162, 247),
    Color32::from_rgb(187, 154, 247),
    Color32::from_rgb(125, 207, 255),
    Color32::from_rgb(169, 177, 214),
    Color32::from_rgb(65, 72, 104),
    Color32::from_rgb(247, 118, 142),
    Color32::from_rgb(158, 206, 106),
    Color32::from_rgb(224, 175, 104),
    Color32::from_rgb(122, 162, 247),
    Color32::from_rgb(187, 154, 247),
    Color32::from_rgb(125, 207, 255),
    Color32::from_rgb(192, 202, 245),
];

const MIN_FONT: f32 = 10.0;
const MAX_FONT: f32 = 32.0;

fn main() -> eframe::Result {
    let open = std::env::args().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("viper")
            .with_inner_size([1480.0, 900.0])
            .with_min_inner_size([640.0, 400.0])
            .with_drag_and_drop(true)
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native("viper", options, Box::new(move |cc| Ok(Box::new(Gui::new(cc, open)))))
}

/// The snake from the sprite sheet, scaled up for the title bar and dock.
fn icon() -> egui::IconData {
    let sheet = image::load_from_memory(ICON).expect("bundled icon").to_rgba8();
    let (n, scale) = (16u32, 4u32);
    let mut rgba = Vec::with_capacity((n * scale * n * scale * 4) as usize);
    for y in 0..n * scale {
        for x in 0..n * scale {
            rgba.extend_from_slice(&sheet.get_pixel(x / scale, y / scale).0);
        }
    }
    egui::IconData { rgba, width: n * scale, height: n * scale }
}

struct Gui {
    session: Session,
    font_size: f32,
    /// Where the grid was drawn last frame, and its cell size, for clicks.
    grid: Rect,
    cell: Vec2,
    title: String,
    /// Set once the user has agreed to close (or there was nothing to lose).
    close_ok: bool,
    /// Fractional wheel movement not yet turned into a row.
    wheel: f32,
    /// A development hook: run commands at startup, take a screenshot after
    /// a delay and close. See `Shot::from_env`.
    shot: Option<Shot>,
}

impl Gui {
    fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        install_fonts(&cc.egui_ctx);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = DEFAULT_BG;
        visuals.window_fill = Color32::from_rgb(30, 31, 42);
        cc.egui_ctx.set_visuals(visuals);
        let mut session = Session::new(open);
        let shot = Shot::from_env();
        if let Some(s) = &shot {
            for cmd in &s.commands {
                session.command(cmd);
            }
        }
        Gui {
            session,
            font_size: 16.0,
            grid: Rect::NOTHING,
            cell: Vec2::new(10.0, 20.0),
            title: String::new(),
            close_ok: false,
            wheel: 0.0,
            shot,
        }
    }

    // ---- file actions --------------------------------------------------------

    fn dialog_dir(&self) -> PathBuf {
        self.session
            .current_file()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default()
    }

    fn file_name_stem(&self) -> String {
        self.session
            .current_file()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".into())
    }

    /// `false` when the user cancelled, so a close can be called off.
    fn confirm_discard(&mut self) -> bool {
        if !self.session.dirty() {
            return true;
        }
        let answer = rfd::MessageDialog::new()
            .set_title("viper")
            .set_description(format!("Save changes to {}?", self.file_name_stem()))
            .set_buttons(rfd::MessageButtons::YesNoCancel)
            .show();
        match answer {
            rfd::MessageDialogResult::Yes => self.save(),
            rfd::MessageDialogResult::No => true,
            _ => false,
        }
    }

    fn new_song(&mut self) {
        if self.confirm_discard() {
            self.session.new_song();
        }
    }

    fn open(&mut self) {
        if !self.confirm_discard() {
            return;
        }
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open song")
            .add_filter("viper song", &["vip"])
            .set_directory(self.dialog_dir())
            .pick_file()
        {
            self.session.open(&path);
        }
    }

    fn save(&mut self) -> bool {
        if self.session.current_file().is_some() {
            self.session.save()
        } else {
            self.save_as()
        }
    }

    fn save_as(&mut self) -> bool {
        match rfd::FileDialog::new()
            .set_title("Save song")
            .add_filter("viper song", &["vip"])
            .set_directory(self.dialog_dir())
            .set_file_name(format!("{}.vip", self.file_name_stem()))
            .save_file()
        {
            Some(path) => self.session.save_as(&with_extension(path, "vip")),
            None => false,
        }
    }

    fn export(&mut self, what: &str, ext: &str) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title(format!("Export {}", what))
            .add_filter(what, &[ext])
            .set_directory(self.dialog_dir())
            .set_file_name(format!("{}.{}", self.file_name_stem(), ext))
            .save_file()
        {
            let path = with_extension(path, ext);
            match ext {
                "nsf" => self.session.export_nsf(&path),
                _ => self.session.export_wav(&path, 1),
            }
        }
    }

    fn load_sprites(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Load sprites")
            .add_filter("PNG sprite sheet or NES ROM", &["png", "nes"])
            .set_directory(self.dialog_dir())
            .pick_file()
        {
            self.session.load_sprites(&path);
        }
    }

    // ---- input ---------------------------------------------------------------

    fn handle_input(&mut self, ctx: &egui::Context, scripted: Vec<Event>) {
        let mut events = ctx.input(|i| i.events.clone());
        events.extend(scripted);
        let typing = self.session.in_text_entry();
        for ev in events {
            match ev {
                Event::Text(text) => {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        self.session.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
                    }
                }
                Event::Paste(text) if typing => {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        self.session.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
                    }
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    // Cmd on macOS, Ctrl elsewhere: the app's own shortcuts,
                    // except while typing a command, where Ctrl edits the line.
                    if modifiers.command && !typing && self.shortcut(key, modifiers.shift, ctx) {
                        continue;
                    }
                    if let Some(k) = translate(key, modifiers) {
                        self.session.key(k);
                    }
                }
                _ => {}
            }
        }

        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        for path in dropped {
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vip")) && !self.confirm_discard() {
                continue;
            }
            self.session.drop_file(&path);
        }
    }

    /// File shortcuts. `true` if the key was one of them.
    fn shortcut(&mut self, key: Key, shift: bool, ctx: &egui::Context) -> bool {
        match (key, shift) {
            (Key::N, false) => self.new_song(),
            (Key::O, false) => self.open(),
            (Key::S, false) => {
                self.save();
            }
            (Key::S, true) => {
                self.save_as();
            }
            (Key::Plus | Key::Equals, _) => self.zoom(1.0),
            (Key::Minus, _) => self.zoom(-1.0),
            (Key::Num0, _) => self.font_size = 16.0,
            (Key::W, false) => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ => return false,
        }
        true
    }

    fn zoom(&mut self, step: f32) {
        self.font_size = (self.font_size + step).clamp(MIN_FONT, MAX_FONT);
    }

    /// Clicks and the wheel over the grid.
    fn handle_pointer(&mut self, response: &egui::Response, ctx: &egui::Context) {
        if response.clicked() || response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some((col, row)) = self.cell_at(pos) {
                    self.session.click(col, row);
                }
            }
        }
        if response.hovered() && !self.session.in_text_entry() {
            let dy = ctx.input(|i| i.smooth_scroll_delta.y);
            let zooming = ctx.input(|i| i.modifiers.command);
            if zooming {
                if dy != 0.0 {
                    self.zoom(dy.signum());
                }
                return;
            }
            self.wheel += dy / self.cell.y.max(1.0);
            while self.wheel >= 1.0 {
                self.session.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
                self.wheel -= 1.0;
            }
            while self.wheel <= -1.0 {
                self.session.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
                self.wheel += 1.0;
            }
        }
    }

    fn cell_at(&self, pos: Pos2) -> Option<(u16, u16)> {
        if !self.grid.contains(pos) {
            return None;
        }
        let rel = pos - self.grid.min;
        Some(((rel.x / self.cell.x) as u16, (rel.y / self.cell.y) as u16))
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        let asked = ctx.input(|i| i.viewport().close_requested());
        if self.session.quit_requested() && !self.close_ok {
            // `:q`, `ZZ` or Ctrl-q from the editor: go through the same check
            // as the window's close button.
            if self.confirm_discard() {
                self.close_ok = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                self.session.cancel_quit();
            }
        } else if asked && !self.close_ok {
            if self.confirm_discard() {
                self.close_ok = true;
            } else {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
    }

    // ---- menus ---------------------------------------------------------------

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let cmd = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.add(egui::Button::new("New").shortcut_text(format!("{cmd}N"))).clicked() {
                    ui.close();
                    self.new_song();
                }
                if ui.add(egui::Button::new("Open…").shortcut_text(format!("{cmd}O"))).clicked() {
                    ui.close();
                    self.open();
                }
                if ui.add(egui::Button::new("Save").shortcut_text(format!("{cmd}S"))).clicked() {
                    ui.close();
                    self.save();
                }
                if ui.add(egui::Button::new("Save As…").shortcut_text(format!("{cmd}⇧S"))).clicked() {
                    ui.close();
                    self.save_as();
                }
                ui.separator();
                if ui.button("Export NSF…").clicked() {
                    ui.close();
                    self.export("NSF", "nsf");
                }
                if ui.button("Export WAV…").clicked() {
                    ui.close();
                    self.export("WAV", "wav");
                }
                ui.separator();
                if ui.button("Load Sprites…").clicked() {
                    ui.close();
                    self.load_sprites();
                }
                ui.separator();
                if ui.add(egui::Button::new("Quit").shortcut_text(format!("{cmd}W"))).clicked() {
                    ui.close();
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.add(egui::Button::new("Undo").shortcut_text("u")).clicked() {
                    ui.close();
                    self.session.undo();
                }
                if ui.add(egui::Button::new("Redo").shortcut_text("Ctrl+R")).clicked() {
                    ui.close();
                    self.session.redo();
                }
                ui.separator();
                if ui.add(egui::Button::new("Instrument Editor").shortcut_text("F2")).clicked() {
                    ui.close();
                    self.session.open_instrument_editor();
                }
            });
            ui.menu_button("Play", |ui| {
                let label = if self.session.playing() { "Stop" } else { "Play" };
                if ui.add(egui::Button::new(label).shortcut_text("Space")).clicked() {
                    ui.close();
                    self.session.toggle_play();
                }
                ui.separator();
                let mut apu = self.session.engine_is_apu();
                if ui
                    .checkbox(&mut apu, "Emulated NES chip")
                    .on_hover_text("Play through viper's 2A03 emulator, as the NSF will sound. Needs the song's @driver.")
                    .changed()
                {
                    self.session.set_engine_apu(apu);
                }
            });
            ui.menu_button("View", |ui| {
                ui.label("Visualizer");
                let current = self.session.viz();
                if ui.radio(current.is_none(), "Off").clicked() {
                    self.session.set_viz(None);
                }
                for kind in VIZ_KINDS {
                    if ui.radio(current == Some(kind), capitalise(kind)).clicked() {
                        self.session.set_viz(Some(kind));
                    }
                }
                ui.separator();
                ui.label("Theme");
                let theme = self.session.theme();
                for name in THEMES {
                    if ui.radio(theme == name, capitalise(name)).clicked() {
                        self.session.set_theme(name);
                    }
                }
                ui.separator();
                if ui.add(egui::Button::new("Bigger Text").shortcut_text(format!("{cmd}+"))).clicked() {
                    self.zoom(1.0);
                }
                if ui.add(egui::Button::new("Smaller Text").shortcut_text(format!("{cmd}−"))).clicked() {
                    self.zoom(-1.0);
                }
                if ui.add(egui::Button::new("Actual Size").shortcut_text(format!("{cmd}0"))).clicked() {
                    self.font_size = 16.0;
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.add(egui::Button::new("Keys and Commands").shortcut_text("?")).clicked() {
                    ui.close();
                    self.session.open_help();
                }
                if ui.button("viper on the Web").clicked() {
                    ui.close();
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/sadovsky/viper"));
                }
            });
        });
    }

    // ---- drawing -------------------------------------------------------------

    fn draw_grid(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let font = FontId::new(self.font_size, FontFamily::Name("viper".into()));
        let bold = FontId::new(self.font_size, FontFamily::Name("viper-bold".into()));
        let (cw, ch) = ui.ctx().fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        // Whole pixels keep block characters seamless.
        let ppp = ui.ctx().pixels_per_point();
        let cell = Vec2::new((cw * ppp).round() / ppp, (ch * ppp).ceil() / ppp);
        let cols = ((area.width() / cell.x).floor() as u16).max(20);
        let rows = ((area.height() / cell.y).floor() as u16).max(8);
        // Centre the grid in the leftover sliver.
        let used = Vec2::new(cols as f32 * cell.x, rows as f32 * cell.y);
        let origin = area.min + ((area.size() - used) * 0.5).max(Vec2::ZERO);
        let origin = Pos2::new((origin.x * ppp).round() / ppp, (origin.y * ppp).round() / ppp);
        self.grid = Rect::from_min_size(origin, used);
        self.cell = cell;

        let response = ui.allocate_rect(area, Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, DEFAULT_BG);
        let buf = self.session.frame(cols, rows).clone();
        paint(&painter, &buf, origin, cell, &font, &bold);
        self.handle_pointer(&response, ui.ctx());

        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        if hovering {
            painter.rect_filled(area, 0.0, Color32::from_black_alpha(170));
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "Drop a .vip to open it, or a PNG or .nes to load sprites",
                FontId::new(self.font_size * 1.2, FontFamily::Name("viper".into())),
                DEFAULT_FG,
            );
        }
    }
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Scripted input waits a frame, until the grid has been laid out.
        let mut scripted = Vec::new();
        if self.grid.is_positive() {
            for step in self.shot.as_mut().map(|s| std::mem::take(&mut s.script)).unwrap_or_default() {
                match step {
                    Scripted::Event(ev) => scripted.push(ev),
                    Scripted::Click(col, row) => {
                        let pos = self.grid.min + self.cell * Vec2::new(col as f32 + 0.5, row as f32 + 0.5);
                        if let Some((c, r)) = self.cell_at(pos) {
                            self.session.click(c, r);
                        }
                    }
                }
            }
        }
        self.handle_input(&ctx, scripted);
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(DEFAULT_BG))
            .show(ui, |ui| self.draw_grid(ui));
        self.handle_close(&ctx);

        let title = self.session.title();
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if let Some(shot) = &mut self.shot {
            if shot.tick(&ctx) {
                // A test run: nothing to save, whatever the dirty flag says.
                self.close_ok = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        // The playhead, the visualizers and the splash all animate.
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

/// Paint a ratatui cell buffer. Text runs go through the font; block and
/// box-drawing characters are drawn as rectangles so they meet exactly.
fn paint(painter: &egui::Painter, buf: &Buffer, origin: Pos2, cell: Vec2, font: &FontId, bold: &FontId) {
    let area = buf.area;
    for y in 0..area.height {
        // Backgrounds first, merged into runs.
        let mut x = 0;
        while x < area.width {
            let (_, bg) = colours(&buf[(x, y)]);
            let start = x;
            while x < area.width && colours(&buf[(x, y)]).1 == bg {
                x += 1;
            }
            if bg != DEFAULT_BG {
                let min = origin + Vec2::new(start as f32 * cell.x, y as f32 * cell.y);
                painter.rect_filled(
                    Rect::from_min_size(min, Vec2::new((x - start) as f32 * cell.x, cell.y)),
                    0.0,
                    bg,
                );
            }
        }
        // Then glyphs.
        let mut run = String::new();
        let mut run_start = 0u16;
        let mut run_style: Option<(Color32, bool)> = None;
        let flush = |run: &mut String, start: u16, style: Option<(Color32, bool)>| {
            if let Some((fg, is_bold)) = style {
                if !run.trim().is_empty() {
                    let pos = origin + Vec2::new(start as f32 * cell.x, y as f32 * cell.y);
                    painter.text(pos, Align2::LEFT_TOP, run.as_str(), if is_bold { bold } else { font }.clone(), fg);
                }
            }
            run.clear();
        };
        for x in 0..area.width {
            let c = &buf[(x, y)];
            let sym = c.symbol();
            let (fg, _) = colours(c);
            let is_bold = c.modifier.contains(Modifier::BOLD);
            let min = origin + Vec2::new(x as f32 * cell.x, y as f32 * cell.y);
            let one = sym.chars().next().unwrap_or(' ');
            let simple = sym.len() == 1 && one.is_ascii();
            if simple && run_style.is_none_or(|s| s == (fg, is_bold)) {
                if run.is_empty() {
                    run_start = x;
                }
                run.push(one);
                run_style = Some((fg, is_bold));
                continue;
            }
            flush(&mut run, run_start, run_style);
            run_style = None;
            if simple {
                run_start = x;
                run.push(one);
                run_style = Some((fg, is_bold));
                continue;
            }
            if !draw_shape(painter, one, Rect::from_min_size(min, cell), fg) && one != ' ' {
                painter.text(min, Align2::LEFT_TOP, sym, if is_bold { bold } else { font }.clone(), fg);
            }
        }
        flush(&mut run, run_start, run_style);
    }
}

/// Block elements and box drawing, drawn as geometry. `false` for anything
/// else, which the font draws.
fn draw_shape(painter: &egui::Painter, c: char, r: Rect, fg: Color32) -> bool {
    let mid_y = r.top() + (r.height() * 0.5).round();
    match c {
        '█' => { painter.rect_filled(r, 0.0, fg); }
        '▀' => { painter.rect_filled(Rect::from_min_max(r.min, Pos2::new(r.right(), mid_y)), 0.0, fg); }
        '▄' => { painter.rect_filled(Rect::from_min_max(Pos2::new(r.left(), mid_y), r.max), 0.0, fg); }
        '▌' => { painter.rect_filled(Rect::from_min_max(r.min, Pos2::new(r.center().x, r.bottom())), 0.0, fg); }
        '▐' => { painter.rect_filled(Rect::from_min_max(Pos2::new(r.center().x, r.top()), r.max), 0.0, fg); }
        _ => {
            // up, right, down, left
            let arms = match c {
                '│' | '┃' => (1, 0, 1, 0),
                '─' | '━' => (0, 1, 0, 1),
                '┌' | '╭' | '┏' => (0, 1, 1, 0),
                '┐' | '╮' | '┓' => (0, 0, 1, 1),
                '└' | '╰' | '┗' => (1, 1, 0, 0),
                '┘' | '╯' | '┛' => (1, 0, 0, 1),
                '├' => (1, 1, 1, 0),
                '┤' => (1, 0, 1, 1),
                '┬' => (0, 1, 1, 1),
                '┴' => (1, 1, 0, 1),
                '┼' => (1, 1, 1, 1),
                _ => return false,
            };
            let w = (r.width() / 9.0).max(1.0);
            let c = Pos2::new(r.center().x, mid_y);
            let stroke = Stroke::new(w, fg);
            if arms.0 == 1 { painter.line_segment([Pos2::new(c.x, r.top()), c], stroke); }
            if arms.1 == 1 { painter.line_segment([c, Pos2::new(r.right(), c.y)], stroke); }
            if arms.2 == 1 { painter.line_segment([c, Pos2::new(c.x, r.bottom())], stroke); }
            if arms.3 == 1 { painter.line_segment([Pos2::new(r.left(), c.y), c], stroke); }
        }
    }
    true
}

/// A cell's foreground and background, with reverse video and dimming applied.
fn colours(c: &viper::ratatui::buffer::Cell) -> (Color32, Color32) {
    let mut fg = colour(c.fg, DEFAULT_FG);
    let mut bg = colour(c.bg, DEFAULT_BG);
    if c.modifier.contains(Modifier::REVERSED) {
        std::mem::swap(&mut fg, &mut bg);
    }
    if c.modifier.contains(Modifier::DIM) {
        fg = fg.lerp_to_gamma(bg, 0.45);
    }
    (fg, bg)
}

fn colour(c: Color, default: Color32) -> Color32 {
    match c {
        Color::Reset => default,
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Black => ANSI[0],
        Color::Red => ANSI[1],
        Color::Green => ANSI[2],
        Color::Yellow => ANSI[3],
        Color::Blue => ANSI[4],
        Color::Magenta => ANSI[5],
        Color::Cyan => ANSI[6],
        Color::Gray => ANSI[7],
        Color::DarkGray => ANSI[8],
        Color::LightRed => ANSI[9],
        Color::LightGreen => ANSI[10],
        Color::LightYellow => ANSI[11],
        Color::LightBlue => ANSI[12],
        Color::LightMagenta => ANSI[13],
        Color::LightCyan => ANSI[14],
        Color::White => ANSI[15],
        Color::Indexed(n) => indexed(n),
    }
}

fn indexed(n: u8) -> Color32 {
    match n {
        0..=15 => ANSI[n as usize],
        16..=231 => {
            let n = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        _ => {
            let v = 8 + (n - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

/// A window key press as the terminal build would have received it. Printable
/// characters arrive separately as text, so only keys without text are here.
fn translate(key: Key, m: egui::Modifiers) -> Option<KeyEvent> {
    let mut mods = KeyModifiers::NONE;
    if m.shift {
        mods |= KeyModifiers::SHIFT;
    }
    if m.alt {
        mods |= KeyModifiers::ALT;
    }
    let code = match key {
        Key::Escape => KeyCode::Esc,
        Key::Enter => KeyCode::Enter,
        Key::Backspace => KeyCode::Backspace,
        Key::Tab if m.shift => KeyCode::BackTab,
        Key::Tab => KeyCode::Tab,
        Key::Delete => KeyCode::Delete,
        Key::Insert => KeyCode::Insert,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::ArrowUp => KeyCode::Up,
        Key::ArrowDown => KeyCode::Down,
        Key::ArrowLeft => KeyCode::Left,
        Key::ArrowRight => KeyCode::Right,
        Key::F1 => KeyCode::F(1),
        Key::F2 => KeyCode::F(2),
        Key::F3 => KeyCode::F(3),
        Key::F4 => KeyCode::F(4),
        Key::F5 => KeyCode::F(5),
        Key::F6 => KeyCode::F(6),
        Key::F7 => KeyCode::F(7),
        Key::F8 => KeyCode::F(8),
        Key::F9 => KeyCode::F(9),
        Key::F10 => KeyCode::F(10),
        Key::F11 => KeyCode::F(11),
        Key::F12 => KeyCode::F(12),
        // Ctrl+letter makes no text event, so it comes through here. On
        // macOS this is the Control key, not Command.
        k if m.ctrl => {
            let name = k.name();
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    return Some(KeyEvent::new(KeyCode::Char(c.to_ascii_lowercase()), mods | KeyModifiers::CONTROL));
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(KeyEvent::new(code, mods))
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("dejavu".into(), Arc::new(FontData::from_static(REGULAR)));
    fonts.font_data.insert("dejavu-bold".into(), Arc::new(FontData::from_static(BOLD)));
    // egui's own fonts stay as fallbacks for any symbol DejaVu lacks.
    let fallback = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let mut regular = vec!["dejavu".to_string()];
    regular.extend(fallback.iter().cloned());
    let mut bold = vec!["dejavu-bold".to_string(), "dejavu".to_string()];
    bold.extend(fallback.iter().cloned());
    fonts.families.insert(FontFamily::Name("viper".into()), regular.clone());
    fonts.families.insert(FontFamily::Name("viper-bold".into()), bold);
    fonts.families.insert(FontFamily::Monospace, regular);
    ctx.set_fonts(fonts);
}

fn with_extension(path: PathBuf, ext: &str) -> PathBuf {
    if path.extension().is_some() { path } else { path.with_extension(ext) }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Development hook for screenshots and smoke tests. With
/// `VIPER_GUI_SCREENSHOT=out.png`, the app runs the `|`-separated commands
/// in `VIPER_GUI_RUN` at startup, types `VIPER_GUI_KEYS`, waits
/// `VIPER_GUI_AFTER` seconds (default 3), saves a screenshot of the window,
/// and closes.
///
/// `VIPER_GUI_KEYS` goes through the same path as real window input. Plain
/// characters are typed; `<Escape>`, `<Enter>`, `<ArrowDown>` and other egui
/// key names are pressed; `<C-r>` holds Ctrl, `<Cmd-s>` the platform's
/// command key; `<click:col,row>` clicks a cell of the grid.
struct Shot {
    path: PathBuf,
    commands: Vec<String>,
    script: Vec<Scripted>,
    at: Instant,
    state: Arc<Mutex<ShotState>>,
}

#[derive(PartialEq)]
enum ShotState {
    Waiting,
    Requested,
    Saved,
}

impl Shot {
    fn from_env() -> Option<Self> {
        let path = std::env::var_os("VIPER_GUI_SCREENSHOT")?;
        let after: f32 = std::env::var("VIPER_GUI_AFTER").ok().and_then(|s| s.parse().ok()).unwrap_or(3.0);
        let commands = std::env::var("VIPER_GUI_RUN")
            .map(|s| s.split('|').map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect())
            .unwrap_or_default();
        let script = std::env::var("VIPER_GUI_KEYS").map(|s| parse_script(&s)).unwrap_or_default();
        Some(Shot {
            path: PathBuf::from(path),
            commands,
            script,
            at: Instant::now() + Duration::from_secs_f32(after),
            state: Arc::new(Mutex::new(ShotState::Waiting)),
        })
    }

    /// `true` once the screenshot is on disk and the app should close.
    fn tick(&mut self, ctx: &egui::Context) -> bool {
        let mut state = self.state.lock().unwrap();
        match *state {
            ShotState::Waiting if Instant::now() >= self.at => {
                *state = ShotState::Requested;
                let path = self.path.clone();
                let done = self.state.clone();
                let repaint = ctx.clone();
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                    let [w, h] = img.resolution();
                    let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                        let _ = buf.save(&path);
                    }
                    *done.lock().unwrap() = ShotState::Saved;
                    repaint.request_repaint();
                })));
            }
            ShotState::Saved => return true,
            _ => {}
        }
        false
    }
}

enum Scripted {
    Event(Event),
    Click(u16, u16),
}

fn parse_script(s: &str) -> Vec<Scripted> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(end) = rest.find('>') {
                let token = &rest[1..end];
                rest = &rest[end + 1..];
                if let Some(at) = token.strip_prefix("click:") {
                    let mut it = at.split(',').filter_map(|n| n.trim().parse().ok());
                    if let (Some(col), Some(row)) = (it.next(), it.next()) {
                        out.push(Scripted::Click(col, row));
                    }
                    continue;
                }
                let (modifiers, name) = if let Some(n) = token.strip_prefix("C-") {
                    (egui::Modifiers::CTRL, n)
                } else if let Some(n) = token.strip_prefix("Cmd-") {
                    (egui::Modifiers::COMMAND, n)
                } else {
                    (egui::Modifiers::NONE, token)
                };
                let key = Key::from_name(name).or_else(|| Key::from_name(&name.to_uppercase()));
                if let Some(key) = key {
                    out.push(Scripted::Event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }));
                }
                continue;
            }
        }
        out.push(Scripted::Event(Event::Text(c.to_string())));
        rest = &rest[c.len_utf8()..];
    }
    out
}
