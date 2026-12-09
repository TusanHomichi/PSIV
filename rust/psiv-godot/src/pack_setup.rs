//! The screen a run shows when it has no usable runtime pack.
//!
//! PSIV ships none of the game's data: the player supplies the ROM and the
//! pack builder makes the pack from it. When the pack is missing, or one the
//! game cannot load (built by an older release, or damaged), `Field` shows
//! this screen instead of the title. The player picks the ROM (a file dialog,
//! a file dropped on the window, or one named on the command line), the
//! screen runs `psiv_pack::build_pack` in-process on a background thread and
//! shows its progress, and a finished build reloads the scene, which loads the
//! new pack. The builder checks the ROM's hash and installs the pack whole, so
//! a wrong file or a failed build leaves any earlier pack as it was.
//!
//! The progress reporter emits lines as `progress <done>/<total> <part>`
//! ([`progress`]), and a failure as `<program>: error: <message>`
//! ([`failure`]).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, SizeFlags};
use godot::classes::display_server::Feature as DisplayFeature;
use godot::classes::file_dialog::{Access, FileMode};
use godot::classes::flow_container::AlignmentMode as FlowAlignment;
use godot::classes::{
    Button, CanvasLayer, CenterContainer, DisplayServer, FileDialog, HBoxContainer, HFlowContainer,
    ICanvasLayer, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, Label,
    MarginContainer, Os, ProgressBar, VBoxContainer,
};
use godot::obj::Singleton;
use godot::prelude::*;
use godot::signal::ConnectHandle;
use psiv_data::settings::ControllerGlyphs;
use psiv_pack::{Rom, SECTIONS, build_pack_cancelable, default_workers, install as pack_install};

#[path = "pack_setup_scan.rs"]
mod scan;

use crate::input_remap::{active_controller_glyphs, record_joypad_input, record_keyboard_input};
use crate::install::checkout_instructions;
use crate::install::{Install, prepare_sandbox_pack, set_session_pack_override};
use crate::shell_ui::{
    PromptAction, SetupBackdrop, TEXT_BODY, TEXT_CYAN, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE,
    build_prompt_footer, clear_children, divider, glass_window, progress_bar, style_compact_button,
    style_primary_button, styled_label,
};
use scan::{
    RomCandidate, SetupLayoutMetrics, rom_search_dirs, scan_rom_candidates,
    should_use_native_dialog,
};

/// The builder's last lines a failed build shows when it named no error.
const FAILURE_LINES: usize = 12;

/// What a failed build tells the player: the builder's own error (the
/// command line's `prog: error: message`, as the ROM check reports a wrong
/// file), else its last lines.
pub(crate) fn failure(lines: &[String]) -> String {
    let errors: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.split_once(": error: ").map(|(_, message)| message))
        .collect();
    if errors.is_empty() {
        lines[lines.len().saturating_sub(FAILURE_LINES)..].join("\n")
    } else {
        errors.join("\n")
    }
}

/// The builder's latest progress line, `progress <done>/<total> <part>`, as
/// (done, total, part).
pub(crate) fn progress(lines: &[String]) -> Option<(usize, usize, &str)> {
    lines.iter().rev().find_map(|line| {
        let rest = line.strip_prefix("progress ")?;
        let (count, part) = rest.split_once(' ').unwrap_or((rest, ""));
        let (done, total) = count.split_once('/')?;
        Some((done.parse().ok()?, total.parse().ok()?, part))
    })
}

/// The engine options whose value follows them and stays in
/// `OS.get_cmdline_args()` in a release build: Godot's `Main::start` reads
/// them there and an exported game then ignores them. Every other engine
/// option, and its value, is gone from that list by then.
const VALUE_OPTIONS: [&str; 3] = ["-s", "--script", "--main-loop"];

/// The ROM named on the game's command line. `arguments` is what Godot
/// leaves in `OS.get_cmdline_args()`, where the ROM is the first argument
/// that is neither a switch nor the value of one of [`VALUE_OPTIONS`] (as
/// Godot reads its own positional argument): dropping a file on the game's
/// executable, or opening one with it, starts the game this way.
/// `user_arguments` is `OS.get_cmdline_user_args()`, what follows `--` or
/// `++`, where any argument that is not a switch is the ROM.
pub(crate) fn command_line_rom(arguments: &[String], user_arguments: &[String]) -> Option<PathBuf> {
    let mut engine = arguments.iter();
    let mut positional = None;
    while let Some(argument) = engine.next() {
        if VALUE_OPTIONS.contains(&argument.as_str()) {
            engine.next();
        } else if !argument.is_empty() && !argument.starts_with('-') {
            positional = Some(argument);
            break;
        }
    }
    positional
        .or_else(|| {
            user_arguments
                .iter()
                .find(|argument| !argument.is_empty() && !argument.starts_with('-'))
        })
        .map(PathBuf::from)
}

/// Whether this process has taken its command line's ROM: the first setup
/// screen builds from it, and one shown again (that build's pack failed to
/// load, or the player cancelled) waits for the player instead of building
/// from it again.
static COMMAND_LINE_TAKEN: AtomicBool = AtomicBool::new(false);

/// An in-process background pack build running on a Rust thread.
struct InProcessBuildState {
    done: bool,
    succeeded: bool,
    cancelled: bool,
    lines: Vec<String>,
}

struct InProcessBuild {
    state: Arc<Mutex<InProcessBuildState>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    rom: PathBuf,
    worker: Option<JoinHandle<()>>,
}

impl InProcessBuild {
    fn start(rom: PathBuf, pack: PathBuf) -> Self {
        Self::start_with_cancel(rom, pack, Arc::new(AtomicBool::new(false)))
    }

    fn start_with_cancel(rom: PathBuf, pack: PathBuf, cancel: Arc<AtomicBool>) -> Self {
        let state = Arc::new(Mutex::new(InProcessBuildState {
            done: false,
            succeeded: false,
            cancelled: false,
            lines: Vec::new(),
        }));
        let state_bg = Arc::clone(&state);
        let cancel_bg = Arc::clone(&cancel);
        let rom_bg = rom.clone();
        let worker = std::thread::spawn(move || {
            let outcome = if cancel_bg.load(Ordering::Relaxed) {
                Err(psiv_pack::PackError("build cancelled".into()))
            } else {
                Rom::read(&rom_bg).and_then(|rom_img| {
                    if cancel_bg.load(Ordering::Relaxed) {
                        return Err(psiv_pack::PackError("build cancelled".into()));
                    }
                    let state_prog = Arc::clone(&state_bg);
                    let cancel_inner = Arc::clone(&cancel_bg);
                    pack_install::install_atomically(&pack, |root| {
                        build_pack_cancelable(
                            &rom_img,
                            root,
                            SECTIONS,
                            default_workers(),
                            &cancel_inner,
                            |done, total, part| {
                                if let Ok(mut s) = state_prog.lock() {
                                    s.lines.push(format!("progress {done}/{total} {part}"));
                                }
                            },
                        )
                    })
                })
            };
            let was_cancelled = cancel_bg.load(Ordering::Relaxed);
            if let Ok(mut s) = state_bg.lock() {
                match outcome {
                    Ok(installed) => {
                        s.lines.extend(installed.warnings);
                        s.succeeded = true;
                        s.cancelled = false;
                    }
                    Err(error) => {
                        if was_cancelled {
                            s.cancelled = true;
                        } else {
                            s.lines.push(format!("psiv-pack: error: {error}"));
                        }
                        s.succeeded = false;
                    }
                }
                s.done = true;
            }
        });
        Self {
            state,
            cancel,
            started: Instant::now(),
            rom,
            worker: Some(worker),
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn snapshot(&self) -> (bool, bool, bool, Vec<String>) {
        self.state
            .lock()
            .map(|s| (s.done, s.succeeded, s.cancelled, s.lines.clone()))
            .unwrap_or((true, false, false, Vec::new()))
    }

    fn finish(mut self) -> (bool, bool, Vec<String>) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let (_, succeeded, cancelled, lines) = self.snapshot();
        (succeeded, cancelled, lines)
    }
}

impl Drop for InProcessBuild {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// What the screen says: an installed game asks for the ROM, a checkout
/// gives the command that builds its pack.
/// `overridden` says `PSIV_RUNTIME_PACK` named `pack`.
pub(crate) fn introduction(
    pack: &Path,
    problem: Option<&str>,
    installed: bool,
    overridden: bool,
) -> String {
    let opening = match problem {
        None => "PSIV builds its graphics, sound, maps and text from a ROM image of the US \
                 Genesis release of Phantasy Star IV, which you supply. It ships none of the \
                 game's data."
            .to_owned(),
        Some(problem) => format!(
            "The game data PSIV built before can't be used ({problem}). Build it again from \
             your ROM."
        ),
    };
    if !installed {
        let named = overridden.then_some(pack);
        return format!("{opening}\n\n{}", checkout_instructions(named));
    }
    format!(
        "{opening}\n\nChoose your ROM file, or drop it on this window. PSIV checks that it is \
         the right one, then builds its data once.\n\nThe data goes to {}",
        pack.display()
    )
}

/// The no-pack screen. `Field` adds it in place of the game.
#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct PackSetup {
    base: Base<CanvasLayer>,
    install: Install,
    pack: PathBuf,
    overridden: bool,
    problem: Option<String>,
    status: Option<Gd<Label>>,
    progress: Option<Gd<ProgressBar>>,
    auto_rom: Option<Gd<Button>>,
    choose: Option<Gd<Button>>,
    rescan: Option<Gd<Button>>,
    sandbox: Option<Gd<Button>>,
    cancel_btn: Option<Gd<Button>>,
    dialog: Option<Gd<FileDialog>>,
    use_native_dialog: bool,
    discovered: Option<RomCandidate>,
    footer_prompts: Option<Gd<HBoxContainer>>,
    last_glyphs: ControllerGlyphs,
    dropped: Option<ConnectHandle>,
    build: Option<InProcessBuild>,
}

impl PackSetup {
    /// The screen for `pack` (`overridden` when `PSIV_RUNTIME_PACK` named
    /// it); `problem` is why an existing pack failed to load, `None` when
    /// there is none.
    pub(crate) fn create(
        install: Install,
        pack: PathBuf,
        overridden: bool,
        problem: Option<String>,
    ) -> Gd<Self> {
        Gd::from_init_fn(|base| PackSetup {
            base,
            install,
            pack,
            overridden,
            problem,
            status: None,
            progress: None,
            auto_rom: None,
            choose: None,
            rescan: None,
            sandbox: None,
            cancel_btn: None,
            dialog: None,
            use_native_dialog: true,
            discovered: None,
            footer_prompts: None,
            last_glyphs: ControllerGlyphs::Keyboard,
            dropped: None,
            build: None,
        })
    }

    fn rebuild_prompt_footer(&mut self, family: ControllerGlyphs) {
        self.last_glyphs = family;
        if let Some(host) = self.footer_prompts.as_mut() {
            clear_children(host.upcast_mut::<godot::classes::Node>());
            host.add_child(&build_prompt_footer(
                family,
                &[(PromptAction::Confirm, "Select")],
                1.0,
            ));
        }
    }

    fn sync_prompt_footer(&mut self) {
        let family = active_controller_glyphs(ControllerGlyphs::Auto);
        if family != self.last_glyphs {
            self.rebuild_prompt_footer(family);
        }
    }

    fn on_choose(&mut self) {
        if let Some(dialog) = self.dialog.as_mut() {
            if self.use_native_dialog {
                dialog.popup_file_dialog();
            } else {
                dialog.set_use_native_dialog(false);
                dialog.popup_centered_ratio_ex().ratio(0.88).done();
            }
        }
    }

    fn on_use_discovered(&mut self) {
        if let Some(candidate) = self.discovered.clone() {
            self.start(candidate.path);
        }
    }

    fn on_rescan(&mut self) {
        if self.build.is_some() {
            return;
        }
        self.refresh_rom_scan(true);
    }

    fn on_cancel_build(&mut self) {
        if let Some(build) = self.build.as_ref() {
            build.cancel();
            if let Some(btn) = self.cancel_btn.as_mut() {
                btn.set_disabled(true);
            }
            self.show("Cancelling build...");
        }
    }

    fn scan_dirs(&self) -> Vec<PathBuf> {
        let exe_path = self
            .install
            .executable()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(Os::singleton().get_executable_path().to_string()));
        rom_search_dirs(exe_path.parent(), self.install.data_root())
    }

    fn refresh_rom_scan(&mut self, report_when_empty: bool) {
        let dirs = self.scan_dirs();
        let candidates = scan_rom_candidates(&dirs);
        self.discovered = candidates.into_iter().next();
        if let Some(btn) = self.auto_rom.as_mut() {
            if let Some(candidate) = self.discovered.as_ref() {
                btn.set_text(&format!("Build from {}", candidate.file_name));
                btn.set_visible(true);
            } else {
                btn.set_visible(false);
            }
        }
        if let Some(candidate) = self.discovered.as_ref() {
            let msg = format!("Verified US retail ROM found: {}", candidate.file_name);
            godot_print!(
                "pack setup: discovered verified ROM at {}",
                candidate.path.display()
            );
            self.show(&msg);
        } else if report_when_empty {
            self.show("No verified US retail ROM found in roms/ folders.");
        }
    }

    fn focus_primary_action(&mut self) {
        if self.discovered.is_some()
            && let Some(btn) = self.auto_rom.as_mut()
        {
            btn.grab_focus();
            return;
        }
        if let Some(choose) = self.choose.as_mut() {
            choose.grab_focus();
        }
    }

    fn set_idle_buttons_disabled(&mut self, disabled: bool) {
        if let Some(btn) = self.auto_rom.as_mut() {
            btn.set_disabled(disabled);
        }
        if let Some(choose) = self.choose.as_mut() {
            choose.set_disabled(disabled);
        }
        if let Some(rescan) = self.rescan.as_mut() {
            rescan.set_disabled(disabled);
        }
        if let Some(sandbox) = self.sandbox.as_mut() {
            sandbox.set_disabled(disabled);
        }
    }

    fn on_play_sandbox(&mut self) {
        if self.build.is_some() {
            return;
        }
        match prepare_sandbox_pack(&self.install) {
            Ok(sandbox_path) => {
                godot_print!(
                    "pack setup: launching MIT sandbox pack at {}",
                    sandbox_path.display()
                );
                set_session_pack_override(Some(sandbox_path));
                let base = self.base_mut();
                base.get_tree().reload_current_scene();
            }
            Err(error) => self.show(&format!("Could not prepare sandbox pack: {error}")),
        }
    }

    fn on_file_selected(&mut self, path: GString) {
        self.start(PathBuf::from(path.to_string()));
    }

    fn on_files_dropped(&mut self, files: PackedStringArray) {
        if let Some(path) = files.as_slice().first() {
            self.start(PathBuf::from(path.to_string()));
        }
    }

    fn start(&mut self, rom: PathBuf) {
        if self.build.is_some() {
            return;
        }
        godot_print!(
            "pack setup: building {} in-process from {}",
            self.pack.display(),
            rom.display()
        );
        self.build = Some(InProcessBuild::start(rom, self.pack.clone()));
        self.set_idle_buttons_disabled(true);
        if let Some(btn) = self.cancel_btn.as_mut() {
            btn.set_visible(true);
            btn.set_disabled(false);
            btn.grab_focus();
        }
    }

    fn show(&mut self, text: &str) {
        if let Some(status) = self.status.as_mut() {
            status.set_text(text);
            status.set_visible(!text.is_empty());
        }
    }
}

#[godot_api]
impl ICanvasLayer for PackSetup {
    fn ready(&mut self) {
        let mut backdrop = SetupBackdrop::new_alloc();
        backdrop.set_anchors_preset(LayoutPreset::FULL_RECT);
        self.base_mut().add_child(&backdrop);

        let viewport_size = self
            .base()
            .get_viewport()
            .map(|vp| vp.get_visible_rect().size)
            .unwrap_or(Vector2::new(640.0, 448.0));
        let layout = SetupLayoutMetrics::for_viewport(viewport_size.x, viewport_size.y);

        let mut margin = MarginContainer::new_alloc();
        margin.set_anchors_preset(LayoutPreset::FULL_RECT);
        for side in ["margin_left", "margin_right", "margin_top", "margin_bottom"] {
            margin.add_theme_constant_override(side, layout.outer_margin);
        }

        let mut center = CenterContainer::new_alloc();
        center.set_h_size_flags(SizeFlags::EXPAND_FILL);
        center.set_v_size_flags(SizeFlags::EXPAND_FILL);

        let mut stack = VBoxContainer::new_alloc();
        stack.set_alignment(AlignmentMode::CENTER);
        stack.add_theme_constant_override("separation", if layout.compact { 10 } else { 20 });

        // Classic PSIV top nameplate box.
        let mut header_box = VBoxContainer::new_alloc();
        header_box.set_alignment(AlignmentMode::CENTER);
        header_box.add_theme_constant_override("separation", if layout.compact { 2 } else { 4 });
        header_box.add_child(&styled_label(
            "PHANTASY STAR IV",
            if layout.compact { 22 } else { 30 },
            TEXT_GOLD,
            false,
        ));
        header_box.add_child(&styled_label(
            "NATIVE ENGINE  ·  FIRST-RUN SETUP",
            if layout.compact { 12 } else { 14 },
            TEXT_CYAN,
            false,
        ));
        let mut header_panel = glass_window(
            &header_box,
            if layout.compact { 22.0 } else { 38.0 },
            if layout.compact { 8.0 } else { 14.0 },
        );
        header_panel.set_h_size_flags(SizeFlags::SHRINK_CENTER);
        stack.add_child(&header_panel);

        // Main Slate-Indigo Glass setup dialog window.
        let mut column = VBoxContainer::new_alloc();
        column.set_alignment(AlignmentMode::CENTER);
        column.set_custom_minimum_size(Vector2::new(layout.column_width, 0.0));
        column.add_theme_constant_override("separation", if layout.compact { 10 } else { 16 });
        column.add_child(&styled_label(
            "PSIV needs your copy of the game",
            if layout.compact { 18 } else { 24 },
            TEXT_WHITE,
            true,
        ));
        column.add_child(&divider());
        let installed = self.install.user_data().is_some();
        column.add_child(&styled_label(
            &introduction(
                &self.pack,
                self.problem.as_deref(),
                installed,
                self.overridden,
            ),
            if layout.compact { 13 } else { 16 },
            TEXT_BODY,
            true,
        ));
        self.add_picker(&mut column, layout);
        column.add_child(&styled_label(
            "Accepts the unheadered US Genesis / Mega Drive ROM (.md / .bin / .gen / .rom / .smd), \
             or launch the MIT zero-ROM Sandbox pack.",
            if layout.compact { 12 } else { 14 },
            TEXT_MUTED,
            true,
        ));
        let footer_prompts = HBoxContainer::new_alloc();
        column.add_child(&footer_prompts);
        let main_panel = glass_window(&column, layout.panel_pad_x, layout.panel_pad_y);
        stack.add_child(&main_panel);

        center.add_child(&stack);
        margin.add_child(&center);
        self.base_mut().add_child(&margin);
        self.footer_prompts = Some(footer_prompts);
        self.rebuild_prompt_footer(active_controller_glyphs(ControllerGlyphs::Auto));
        self.refresh_rom_scan(false);
        // Focus once the button is in the tree, so a controller starts on it.
        self.focus_primary_action();
        godot_print!(
            "pack setup: no usable runtime pack at {}; asking for the ROM",
            self.pack.display()
        );
        if !COMMAND_LINE_TAKEN.swap(true, Ordering::Relaxed) {
            let os = Os::singleton();
            let strings = |arguments: PackedStringArray| -> Vec<String> {
                arguments
                    .as_slice()
                    .iter()
                    .map(GString::to_string)
                    .collect()
            };
            let rom = command_line_rom(
                &strings(os.get_cmdline_args()),
                &strings(os.get_cmdline_user_args()),
            );
            if let Some(rom) = rom {
                self.start(rom);
            }
        }
    }

    fn process(&mut self, _delta: f64) {
        self.poll();
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if key_ev.is_pressed() && !key_ev.is_echo() {
                record_keyboard_input();
                self.sync_prompt_footer();
            }
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if btn_ev.is_pressed() {
                record_joypad_input();
                self.sync_prompt_footer();
            }
        } else if let Ok(axis_ev) = event.try_cast::<InputEventJoypadMotion>()
            && axis_ev.get_axis_value().abs() >= 0.55
        {
            record_joypad_input();
            self.sync_prompt_footer();
        }
    }

    fn exit_tree(&mut self) {
        if let Some(handle) = self.dropped.take() {
            handle.disconnect();
        }
        self.build = None;
    }
}

impl PackSetup {
    /// The ROM picker: an optional 1-press button for a discovered ROM, a
    /// browse button (system dialog where supported, Godot's controller-friendly
    /// `FileDialog` on Steam Deck / Game Mode), Rescan, Sandbox, Cancel,
    /// progress bar, status line, and window drag-and-drop.
    fn add_picker(&mut self, column: &mut Gd<VBoxContainer>, layout: SetupLayoutMetrics) {
        let mut btn_row = HFlowContainer::new_alloc();
        btn_row.set_alignment(FlowAlignment::CENTER);
        btn_row.set_h_size_flags(SizeFlags::EXPAND_FILL);
        btn_row.add_theme_constant_override("h_separation", if layout.compact { 8 } else { 12 });
        btn_row.add_theme_constant_override("v_separation", 8);

        let style_btn = |btn: &mut Gd<Button>| {
            if layout.compact {
                style_compact_button(btn, 1.0);
            } else {
                style_primary_button(btn);
            }
        };

        let mut auto_rom = Button::new_alloc();
        auto_rom.set_text("Build from discovered ROM");
        style_btn(&mut auto_rom);
        auto_rom.set_visible(false);
        auto_rom
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_use_discovered);
        btn_row.add_child(&auto_rom);

        let mut choose = Button::new_alloc();
        choose.set_text("Choose ROM file");
        style_btn(&mut choose);
        choose
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_choose);
        btn_row.add_child(&choose);

        let mut rescan = Button::new_alloc();
        rescan.set_text("Rescan");
        style_btn(&mut rescan);
        rescan
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_rescan);
        btn_row.add_child(&rescan);

        let mut sandbox = Button::new_alloc();
        sandbox.set_text("Play Sandbox (No ROM)");
        style_btn(&mut sandbox);
        sandbox
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_play_sandbox);
        btn_row.add_child(&sandbox);

        let mut cancel_btn = Button::new_alloc();
        cancel_btn.set_text("Cancel");
        style_btn(&mut cancel_btn);
        cancel_btn.set_visible(false);
        cancel_btn
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_cancel_build);
        btn_row.add_child(&cancel_btn);

        column.add_child(&btn_row);

        let mut bar = progress_bar();
        bar.set_custom_minimum_size(Vector2::new(layout.progress_width, 12.0));
        column.add_child(&bar);

        let mut status = styled_label("", if layout.compact { 13 } else { 16 }, TEXT_CYAN, true);
        status.set_visible(false);
        column.add_child(&status);

        let platform_native =
            DisplayServer::singleton().has_feature(DisplayFeature::NATIVE_DIALOG_FILE);
        self.use_native_dialog = should_use_native_dialog(
            std::env::var_os("SteamDeck").as_deref(),
            std::env::var_os("SteamGamepadUI").as_deref(),
            platform_native,
        );

        let mut dialog = FileDialog::new_alloc();
        dialog.set_title("Choose your Phantasy Star IV ROM");
        dialog.set_file_mode(FileMode::OPEN_FILE);
        dialog.set_access(Access::FILESYSTEM);
        dialog.set_use_native_dialog(self.use_native_dialog);
        dialog
            .add_filter_ex("*.md, *.bin, *.gen, *.rom, *.smd")
            .description("Genesis ROM image")
            .done();
        dialog
            .signals()
            .file_selected()
            .connect_other(&self.to_gd(), Self::on_file_selected);
        self.base_mut().add_child(&dialog);

        if let Some(window) = self.base().get_window() {
            self.dropped = Some(
                window
                    .signals()
                    .files_dropped()
                    .connect_other(&self.to_gd(), Self::on_files_dropped),
            );
        }
        self.auto_rom = Some(auto_rom);
        self.choose = Some(choose);
        self.rescan = Some(rescan);
        self.sandbox = Some(sandbox);
        self.cancel_btn = Some(cancel_btn);
        self.progress = Some(bar);
        self.status = Some(status);
        self.dialog = Some(dialog);
    }

    /// Follows a running build: its elapsed time while it runs; when it ends,
    /// the game (a reload loads the new pack) or the builder's error.
    fn poll(&mut self) {
        let Some(build) = self.build.as_ref() else {
            return;
        };
        let (done, _, _, lines) = build.snapshot();
        if !done {
            let seconds = build.started.elapsed().as_secs();
            let progress_state = progress(&lines);
            let text = if build.is_cancelling() {
                format!("Cancelling build... {seconds} s")
            } else {
                match progress_state {
                    Some((done, total, part)) => {
                        format!("Building {part} ({done} of {total})... {seconds} s")
                    }
                    None => format!("Building from {}... {seconds} s", build.rom.display()),
                }
            };
            if let Some(bar) = self.progress.as_mut() {
                bar.set_visible(true);
                let pct = progress_state.map_or(5.0, |(done, total, _)| {
                    (done as f64 / total.max(1) as f64) * 100.0
                });
                bar.set_value(pct);
            }
            self.show(&text);
            return;
        }
        let Some(build) = self.build.take() else {
            return;
        };
        let (succeeded, cancelled, lines) = build.finish();
        for line in &lines {
            godot_print!("pack builder: {line}");
        }
        if let Some(btn) = self.cancel_btn.as_mut() {
            btn.set_visible(false);
            btn.set_disabled(false);
        }
        if succeeded {
            if let Some(bar) = self.progress.as_mut() {
                bar.set_value(100.0);
            }
            set_session_pack_override(None);
            self.show("Built. Starting the game...");
            let base = self.base_mut();
            base.get_tree().reload_current_scene();
        } else {
            if let Some(bar) = self.progress.as_mut() {
                bar.set_visible(false);
            }
            if cancelled {
                self.show("Build cancelled.");
            } else {
                self.show(&format!("The build failed:\n{}", failure(&lines)));
            }
            self.set_idle_buttons_disabled(false);
            self.focus_primary_action();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_run_explains_the_rom_and_names_the_data_folder() {
        let text = introduction(Path::new("/data/runtime-pack"), None, true, false);
        assert!(text.contains("which you supply"), "{text}");
        assert!(text.contains("ships none of the game's data"), "{text}");
        assert!(text.ends_with("/data/runtime-pack"), "{text}");
    }

    #[test]
    fn a_failed_build_shows_the_builders_error_not_its_usage() {
        let lines = [
            "progress 1/9 sound",
            "psiv-pack: error: game.bin is not the US retail ROM PSIV builds from",
        ]
        .map(String::from);
        assert_eq!(
            failure(&lines),
            "game.bin is not the US retail ROM PSIV builds from"
        );
        let crash: Vec<String> = (0..20).map(|n| format!("line {n}")).collect();
        assert_eq!(failure(&crash), crash[8..].join("\n"));
    }

    #[test]
    fn a_rom_on_the_command_line_is_its_first_argument_that_is_not_a_switch() {
        let arguments = ["--verbose", "", "/roms/Game (USA).md", "/other.md"].map(String::from);
        assert_eq!(
            command_line_rom(&arguments, &[]),
            Some(PathBuf::from("/roms/Game (USA).md"))
        );
        assert_eq!(command_line_rom(&["--verbose".to_owned()], &[]), None);
        assert_eq!(command_line_rom(&[], &[]), None);
    }

    #[test]
    fn an_engine_options_value_is_never_the_rom() {
        for option in VALUE_OPTIONS {
            let arguments = [option, "value"].map(String::from);
            assert_eq!(command_line_rom(&arguments, &[]), None, "{option}");
            let arguments = [option, "value", "/roms/game.md"].map(String::from);
            assert_eq!(
                command_line_rom(&arguments, &[]),
                Some(PathBuf::from("/roms/game.md")),
                "{option}"
            );
        }
    }

    #[test]
    fn a_rom_after_the_user_argument_marker_counts() {
        let user = ["--fullscreen", "/roms/game.md"].map(String::from);
        assert_eq!(
            command_line_rom(&[], &user),
            Some(PathBuf::from("/roms/game.md"))
        );
        assert_eq!(command_line_rom(&[], &["--fullscreen".to_owned()]), None);
    }

    #[test]
    fn the_screen_follows_the_latest_progress_line() {
        let lines = [
            "progress 1/9 sound",
            "a warning",
            "progress 2/9 maps",
            "noise",
        ]
        .map(String::from);
        assert_eq!(progress(&lines), Some((2, 9, "maps")));
        let lines = ["progress", "progress x/9 maps", "progress 3/9"].map(String::from);
        assert_eq!(progress(&lines), Some((3, 9, "")));
        assert_eq!(progress(&[]), None);
    }

    #[test]
    fn in_process_build_reports_missing_rom_without_panicking() {
        let scratch = psiv_testkit::scratch_dir("pack-setup-missing-rom");
        let build = InProcessBuild::start(scratch.join("missing.bin"), scratch.join("out"));
        let (succeeded, cancelled, lines) = build.finish();
        assert!(!succeeded);
        assert!(!cancelled);
        let message = failure(&lines);
        assert!(!message.is_empty(), "{lines:?}");
    }

    #[test]
    fn in_process_build_cancellation_aborts_cleanly_without_partial_pack() {
        let scratch = psiv_testkit::scratch_dir("pack-setup-cancel");
        let out = scratch.join("runtime-pack");
        let cancel = Arc::new(AtomicBool::new(true));
        let build = InProcessBuild::start_with_cancel(scratch.join("any.bin"), out.clone(), cancel);
        let (succeeded, cancelled, _lines) = build.finish();
        assert!(!succeeded);
        assert!(cancelled);
        assert!(!out.exists(), "cancelled build must leave no partial pack");
    }

    #[test]
    fn a_checkout_gets_the_command_and_no_picker_text() {
        let text = introduction(Path::new("/tmp/run-root/runtime-pack"), None, false, false);
        assert!(!text.contains("run-root"), "{text}");
        assert!(text.contains("-p psiv-pack -- /path/to/your/ROM"), "{text}");
        assert!(!text.contains("Choose your ROM file"), "{text}");
    }

    #[test]
    fn an_unusable_pack_says_why_and_asks_for_a_rebuild() {
        let text = introduction(
            Path::new("/data/runtime-pack"),
            Some("format version 4"),
            true,
            false,
        );
        assert!(text.contains("can't be used (format version 4)"), "{text}");
        assert!(text.contains("Build it again"), "{text}");
    }
}
