//! A front end's handle on the tracker.
//!
//! The terminal build drives `App` from its own loop in `lib.rs`. Anything
//! else that wants to host viper (the windowed app in `src/bin/viper-gui.rs`)
//! goes through `Session`: feed it keys and clicks, ask it to draw, and read
//! back a cell buffer to paint. The editor itself is exactly the one the
//! terminal runs; nothing here re-implements a command.
//!
//! File actions take a `Path` rather than building a `:w <path>` command,
//! because commands split on whitespace and a path from a file dialog on
//! Windows or macOS very often has a space in it.

use std::path::{Path, PathBuf};

use crossterm::event::KeyEvent;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::Terminal;

use crate::{audio, viz, App, Mode};

/// The visualizers a front end can offer by name, in menu order.
pub const VIZ_KINDS: [&str; 6] = ["bars", "scope", "orbit", "grid", "sprites", "register"];
/// The colour themes, by name.
pub const THEMES: [&str; 2] = ["nes", "phosphor"];

pub struct Session {
    app: App,
    audio: Option<audio::AudioEngine>,
    terminal: Terminal<TestBackend>,
}

/// What a click landed on, for a front end that wants to react (say, by
/// focusing the grid).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickTarget {
    Cell { step: usize, channel: usize },
    Nothing,
}

impl Session {
    /// Start the tracker, with sound if an output device is available.
    /// With a path, that song is opened and the splash is skipped.
    pub fn new(open: Option<PathBuf>) -> Self {
        let audio = match audio::AudioEngine::new() {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!("viper: audio init failed, continuing without sound: {}", e);
                None
            }
        };
        let mut app = App::new();
        if audio.is_none() {
            app.status = "audio disabled (no output device)".into();
        }
        if let Some(path) = open {
            crate::edit_file(&mut app, &path);
            app.show_splash = false;
        }
        let terminal = Terminal::new(TestBackend::new(120, 40)).expect("in-memory terminal");
        Session { app, audio, terminal }
    }

    /// Advance one frame at `cols` × `rows` cells and draw it. The returned
    /// buffer is what a terminal would show; paint it however you like.
    pub fn frame(&mut self, cols: u16, rows: u16) -> &Buffer {
        let (cols, rows) = (cols.max(20), rows.max(8));
        crate::sync_audio(&mut self.app, self.audio.as_ref());
        if self.app.show_splash {
            self.app.tick_splash(cols, rows);
        } else if !self.app.splash_particles.is_empty() {
            self.app.splash_particles.clear();
        }
        self.app.help_viewport = rows.saturating_sub(4) as usize;
        let size = self.terminal.size().ok();
        if size.map(|s| (s.width, s.height)) != Some((cols, rows)) {
            self.terminal.backend_mut().resize(cols, rows);
            // A resized backend still holds the old frame; start clean.
            let _ = self.terminal.clear();
        }
        let app = &self.app;
        let _ = self.terminal.draw(|f| crate::ui(f, app));
        self.terminal.backend().buffer()
    }

    /// A key, exactly as the terminal build would receive it.
    pub fn key(&mut self, key: KeyEvent) {
        crate::handle_key(&mut self.app, key);
    }

    /// A click on cell (`col`, `row`) of the last frame. A grid cell moves
    /// the cursor there, switching phrase first if it belongs to a
    /// neighbouring one. Anything else is ignored.
    pub fn click(&mut self, col: u16, row: u16) -> ClickTarget {
        if self.app.show_splash {
            // Same as any key: the splash goes, the demo stops.
            self.app.show_splash = false;
            self.app.playing = false;
            return ClickTarget::Nothing;
        }
        let hit = {
            let hits = self.app.grid_hits.borrow();
            if col < hits.x0 || hits.col_w == 0 {
                None
            } else {
                let channel = ((col - hits.x0) / hits.col_w) as usize;
                hits.rows
                    .iter()
                    .find(|h| h.y == row)
                    .filter(|_| channel < crate::CHANNELS)
                    .map(|h| (h.phrase, h.step, channel))
            }
        };
        let Some((phrase, step, channel)) = hit else { return ClickTarget::Nothing };
        if phrase != self.app.song.current_phrase {
            crate::goto_phrase(&mut self.app, phrase);
        }
        self.app.cursor_step = step;
        self.app.cursor_ch = channel;
        ClickTarget::Cell { step, channel }
    }

    /// Run a `:` command as if typed, without the colon. Fine for anything
    /// without a path in it; use the file methods for those.
    pub fn command(&mut self, cmd: &str) {
        crate::execute_command(&mut self.app, cmd);
    }

    pub fn new_song(&mut self) {
        crate::new_song(&mut self.app);
        self.app.show_splash = false;
    }

    pub fn open(&mut self, path: &Path) {
        crate::edit_file(&mut self.app, path);
        self.app.show_splash = false;
    }

    /// Save to the current file. `false` if there is none yet, or the write
    /// failed (the status line says which).
    pub fn save(&mut self) -> bool {
        crate::write_current(&mut self.app)
    }

    pub fn save_as(&mut self, path: &Path) -> bool {
        crate::write_to(&mut self.app, path)
    }

    /// Compile to an NSF with the song's driver (its `@driver`, or the one set
    /// with `:driver`).
    pub fn export_nsf(&mut self, path: &Path) {
        crate::compile_cmd(&mut self.app, &path.to_string_lossy());
    }

    /// Render the song to a WAV, `loops` times through.
    pub fn export_wav(&mut self, path: &Path, loops: u32) {
        crate::bounce_cmd(&mut self.app, &path.to_string_lossy(), loops);
    }

    /// Load a sprite sheet (a PNG, or a NES ROM's graphics) and show it.
    pub fn load_sprites(&mut self, path: &Path) {
        let before: Vec<String> = self.app.sprite_sheets.keys().cloned().collect();
        crate::sprite_load_args(&mut self.app, &path.to_string_lossy(), &[]);
        let new = self.app.sprite_sheets.keys().find(|k| !before.contains(k)).cloned();
        if let Some(name) = new {
            crate::sprite_show_cmd(&mut self.app, &name, None);
        }
    }

    /// A file dropped on the window: songs open, images and ROMs load as
    /// sprite sheets.
    pub fn drop_file(&mut self, path: &Path) {
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        match ext.as_deref() {
            Some("vip") => self.open(path),
            Some("png") | Some("nes") => {
                self.app.show_splash = false;
                self.load_sprites(path)
            }
            _ => self.app.status = format!("drop: don't know what to do with {}", path.display()),
        }
    }

    pub fn undo(&mut self) { self.app.undo(); }
    pub fn redo(&mut self) { self.app.redo(); }

    pub fn toggle_play(&mut self) {
        let cmd = if self.app.playing { "stop" } else { "play" };
        self.command(cmd);
    }

    pub fn set_viz(&mut self, kind: Option<&str>) {
        match kind {
            Some(k) => self.command(&format!("viz {}", k)),
            None => self.command("viz off"),
        }
    }

    pub fn set_theme(&mut self, name: &str) {
        self.command(&format!("set theme={}", name));
    }

    pub fn set_engine_apu(&mut self, apu: bool) {
        self.command(if apu { "engine apu" } else { "engine synth" });
    }

    pub fn open_help(&mut self) {
        self.app.show_splash = false;
        self.command("help");
    }

    pub fn open_instrument_editor(&mut self) {
        self.app.show_splash = false;
        self.command("inst");
    }

    // ---- state a front end shows -------------------------------------------

    pub fn quit_requested(&self) -> bool { self.app.quit }
    /// Withdraw a quit request (say, the user cancelled a "save changes?").
    pub fn cancel_quit(&mut self) { self.app.quit = false; }
    pub fn dirty(&self) -> bool { self.app.dirty }
    pub fn playing(&self) -> bool { self.app.playing }
    pub fn current_file(&self) -> Option<&Path> { self.app.current_file.as_deref() }
    pub fn status(&self) -> &str { &self.app.status }
    pub fn theme(&self) -> &'static str { self.app.theme.name }
    pub fn engine_is_apu(&self) -> bool { self.app.engine == audio::Engine::Apu }
    pub fn in_text_entry(&self) -> bool { self.app.mode == Mode::Command }
    /// The visualizer on show, by its menu name, or `None` when the pane is off.
    pub fn viz(&self) -> Option<&'static str> {
        if !self.app.show_viz {
            return None;
        }
        Some(match self.app.viz_kind {
            viz::VizKind::Bars => "bars",
            viz::VizKind::Scope => "scope",
            viz::VizKind::Grid => "grid",
            viz::VizKind::Orbit => "orbit",
            viz::VizKind::Sprites | viz::VizKind::Sheet => "sprites",
            viz::VizKind::Register => "register",
        })
    }
    /// The window title: the file name, a marker when unsaved, and the app.
    pub fn title(&self) -> String {
        let name = self
            .app
            .current_file
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".into());
        format!("{}{} — viper", name, if self.app.dirty { " •" } else { "" })
    }
}
