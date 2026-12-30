//! Desktop GUI built with eframe/egui.
//!
//! Dark teal/violet design: header, Simple/Tuning tabs, a central animated
//! microphone orb (click to start/stop), Bypass/Monitor cards, preset chips
//! with gradient sliders, and an audio-devices card.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Stroke};
use eframe::App;

use crate::calibrate::CAL_BLOCKS;
use crate::devices::{self, DeviceChoice};
use crate::dsp::{PresetId, VoiceParams};
use crate::engine::{load_f32, Engine, EngineConfig, EngineState, Shared};
use crate::settings::{default_path, Settings};
use crate::virtual_mic::{self, find_vb_cable_capture, find_vb_cable_output, VB_CABLE_URL};

const WINDOW_WIDTH: f32 = 470.0;
const WINDOW_HEIGHT: f32 = 800.0;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

const COL_BG: Color32 = Color32::from_rgb(10, 16, 29);
const COL_PANEL: Color32 = Color32::from_rgb(17, 26, 43);
const COL_CARD: Color32 = Color32::from_rgb(20, 30, 48);
const COL_BORDER: Color32 = Color32::from_rgb(34, 50, 76);
const COL_TEXT: Color32 = Color32::from_rgb(232, 238, 247);
const COL_MUTED: Color32 = Color32::from_rgb(147, 165, 189);
const COL_FAINT: Color32 = Color32::from_rgb(100, 116, 143);
const COL_TEAL: Color32 = Color32::from_rgb(45, 212, 191);
const COL_TEAL_DARK: Color32 = Color32::from_rgb(13, 64, 58);
const COL_PURPLE: Color32 = Color32::from_rgb(139, 124, 246);
const COL_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const COL_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const COL_RED: Color32 = Color32::from_rgb(248, 113, 113);
const COL_TRACK_OFF: Color32 = Color32::from_rgb(30, 43, 66);
const COL_KNOB_RING: Color32 = Color32::from_rgb(20, 28, 44);

/// Launch the desktop window. Blocks until the user closes it.
pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VoxPure")
            .with_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT])
            .with_min_inner_size([430.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "VoxPure",
        options,
        Box::new(|cc| {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = COL_BG;
            visuals.window_fill = COL_PANEL;
            visuals.selection.bg_fill = Color32::from_rgb(20, 80, 74);
            visuals.selection.stroke = Stroke::new(1.0, COL_TEAL);
            visuals.extreme_bg_color = COL_PANEL;
            visuals.faint_bg_color = COL_PANEL;
            visuals.hyperlink_color = COL_TEAL;
            visuals.widgets.inactive.bg_fill = COL_CARD;
            visuals.widgets.inactive.weak_bg_fill = COL_CARD;
            visuals.widgets.hovered.bg_fill = COL_BORDER;
            visuals.widgets.hovered.weak_bg_fill = COL_BORDER;
            visuals.widgets.active.bg_fill = COL_BORDER;
            visuals.widgets.active.weak_bg_fill = COL_BORDER;
            visuals.widgets.open.bg_fill = COL_BORDER;
            visuals.widgets.open.weak_bg_fill = COL_BORDER;
            cc.egui_ctx.set_visuals(visuals);
            Ok(Box::new(VoxPureApp::new()))
        }),
    )
    .map_err(|e| format!("GUI error: {e}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiTab {
    Simple,
    Tuning,
}

pub struct VoxPureApp {
    settings: Settings,
    settings_path: PathBuf,
    devices: devices::DeviceLists,
    device_error: Option<String>,
    engine: Option<Engine>,
    shared: Option<Arc<Shared>>,
    bypass: bool,
    preset_choice: Option<PresetId>,
    custom_base: PresetId,
    dirty: bool,
    last_save: Instant,
    error_message: Option<String>,
    notice_message: Option<String>,
    tab: UiTab,
    show_info: bool,
    tour_step: Option<usize>,
}

impl VoxPureApp {
    fn new() -> Self {
        let settings = Settings::load_default();
        let loaded = settings.clone();
        let settings_path = default_path();
        let mut devices = devices::DeviceLists::default();
        let mut device_error = None;
        match devices::enumerate() {
            Ok(lists) => devices = lists,
            Err(e) => device_error = Some(e),
        }
        let tour_step = if settings.tour_seen { None } else { Some(0) };
        let custom_base = settings.voice.preset;
        let preset_choice = if settings.voice == VoiceParams::from_preset(custom_base) {
            Some(custom_base)
        } else {
            None
        };
        let mut app = Self {
            settings,
            settings_path,
            devices,
            device_error,
            engine: None,
            shared: None,
            bypass: false,
            preset_choice,
            custom_base,
            dirty: false,
            last_save: Instant::now(),
            error_message: None,
            notice_message: None,
            tab: UiTab::Tuning,
            show_info: false,
            tour_step,
        };
        if app.device_error.is_none() {
            app.normalize_selected_devices();
            app.dirty = app.settings != loaded;
        }
        app
    }

    /// Keep selections valid against the current device list, falling back to defaults.
    fn normalize_selected_devices(&mut self) {
        let input = devices::resolve_id(
            self.settings.input_device.as_deref(),
            &self.devices.inputs,
            self.devices.default_input.as_deref(),
        );
        let output = devices::resolve_id(
            self.settings.output_device.as_deref(),
            &self.devices.outputs,
            self.devices.default_output.as_deref(),
        );
        self.settings.input_device = input;
        self.settings.output_device = output;
        if self.settings.monitor_enabled {
            match devices::resolve_id(
                self.settings.monitor_device.as_deref(),
                &self.devices.outputs,
                self.devices.default_output.as_deref(),
            ) {
                Some(id) => self.settings.monitor_device = Some(id),
                None => {
                    self.settings.monitor_enabled = false;
                    self.settings.monitor_device = None;
                }
            }
        }
        self.settings.sanitize();
    }

    fn refresh_devices(&mut self) {
        match devices::enumerate() {
            Ok(lists) => {
                self.devices = lists;
                self.device_error = None;
                self.normalize_selected_devices();
                self.dirty = true;
            }
            Err(e) => self.device_error = Some(e),
        }
    }

    fn current_state(&self) -> EngineState {
        self.shared
            .as_ref()
            .map(|s| s.state())
            .unwrap_or(EngineState::Stopped)
    }

    fn start_engine(&mut self) {
        self.error_message = None;
        if self.settings.monitor_enabled && self.settings.monitor_device.is_none() {
            self.error_message = Some("Choose a monitor output device first".to_string());
            return;
        }
        let config = EngineConfig {
            input_id: self.settings.input_device.clone(),
            output_id: self.settings.output_device.clone(),
            monitor_id: if self.settings.monitor_enabled {
                self.settings.monitor_device.clone()
            } else {
                None
            },
        };
        match Engine::start(config, self.settings.voice.clone(), self.bypass) {
            Ok(engine) => {
                self.shared = Some(engine.shared());
                self.engine = Some(engine);
            }
            Err(e) => self.error_message = Some(e),
        }
    }

    fn stop_engine(&mut self) {
        self.shared = None;
        if let Some(mut engine) = self.engine.take() {
            engine.stop();
        }
    }

    fn poll_engine(&mut self) {
        let result = self.engine.as_mut().map(|engine| engine.poll());
        if let Some(Err(e)) = result {
            self.engine = None;
            self.shared = None;
            self.error_message = Some(e);
        }
    }

    /// Push live voice/bypass/recalibrate requests to the worker. Cheap enough for every frame.
    fn sync_control(&mut self, recalibrate: bool) {
        if self.engine.is_none() {
            return;
        }
        if let Some(shared) = self.shared.as_ref() {
            let mut ctrl = shared
                .control
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            ctrl.voice = self.settings.voice.clone();
            ctrl.bypass = self.bypass;
            if recalibrate {
                ctrl.recalibrate = true;
            }
        }
    }

    fn save_now(&mut self) {
        self.settings.sanitize();
        match self.settings.save(&self.settings_path) {
            Ok(()) => self.dirty = false,
            Err(e) => self.error_message = Some(e),
        }
        self.last_save = Instant::now();
    }

    fn maybe_save(&mut self) {
        if self.dirty && self.last_save.elapsed() >= SAVE_DEBOUNCE {
            self.save_now();
        }
    }

    fn toggle_monitor(&mut self) {
        if self.settings.monitor_enabled {
            self.settings.monitor_enabled = false;
            return;
        }
        match devices::resolve_id(
            self.settings.monitor_device.as_deref(),
            &self.devices.outputs,
            self.devices.default_output.as_deref(),
        ) {
            Some(id) => {
                self.settings.monitor_device = Some(id);
                self.settings.monitor_enabled = true;
            }
            None => {
                self.error_message =
                    Some("No output device is available for monitoring".to_string());
            }
        }
    }

    /// One-click virtual-microphone setup: real mic in, CABLE Input out, and
    /// CABLE Output as the Windows default recording device.
    fn apply_virtual_mic_setup(&mut self) {
        self.error_message = None;
        self.notice_message = None;
        let mut problems: Vec<String> = Vec::new();

        match devices::preferred_microphone(&self.devices) {
            Some(id) => self.settings.input_device = Some(id),
            None => problems.push("no real microphone input device was found".to_string()),
        }

        let out_names: Vec<String> =
            self.devices.outputs.iter().map(|d| d.name.clone()).collect();
        match find_vb_cable_output(&out_names) {
            Some(idx) => {
                self.settings.output_device = Some(self.devices.outputs[idx].id.clone())
            }
            None => problems.push("no CABLE Input output device was found".to_string()),
        }

        let in_names: Vec<String> =
            self.devices.inputs.iter().map(|d| d.name.clone()).collect();
        match find_vb_cable_capture(&in_names) {
            Some(idx) => {
                let id = self.devices.inputs[idx].id.clone();
                if let Err(e) = virtual_mic::set_default_recording_device(&id) {
                    problems.push(format!(
                        "could not set the Windows default recording device: {e}"
                    ));
                }
            }
            None => problems.push("no CABLE Output recording device was found".to_string()),
        }

        self.dirty = true;
        if problems.is_empty() {
            self.notice_message = Some(
                "Virtual microphone ready: VoxPure input/output are set, and CABLE Output is now the Windows default recording device. In Discord, Zoom or OBS choose 'CABLE Output' (or Default) as the microphone, then press Start here."
                    .to_string(),
            );
        } else {
            self.error_message = Some(format!(
                "Virtual microphone setup incomplete: {}",
                problems.join("; ")
            ));
        }
    }

    fn cable_output_selected(&self) -> bool {
        let Some(out_id) = self.settings.output_device.as_deref() else {
            return false;
        };
        self.devices
            .outputs
            .iter()
            .find(|d| d.id == out_id)
            .map(|d| virtual_mic::is_vb_cable_input(&d.name))
            .unwrap_or(false)
    }

    fn cable_detected(&self) -> bool {
        let names: Vec<String> = self.devices.outputs.iter().map(|d| d.name.clone()).collect();
        find_vb_cable_output(&names).is_some()
    }

    fn header_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            ui.label(RichText::new("Vox").size(22.0).strong().color(COL_TEXT));
            ui.label(RichText::new("Pure").size(22.0).strong().color(COL_TEAL));
            wave_bars(ui, self.input_level());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.show_info { "Close info" } else { "Settings" };
                if ui
                    .add(egui::Button::new(RichText::new(label).size(12.0).color(COL_MUTED)))
                    .clicked()
                {
                    self.show_info = !self.show_info;
                }
            });
        });
        ui.label(
            RichText::new("Real-Time Voice Cleanup - DeepFilterNet 3")
                .size(12.0)
                .color(COL_MUTED),
        );
        if self.show_info {
            ui.add_space(4.0);
            card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("DeepFilterNet 3 model embedded in this executable - no downloads, no cloud.")
                        .size(12.0)
                        .color(COL_TEXT),
                );
                ui.label(
                    RichText::new(format!("Settings file: {}", self.settings_path.display()))
                        .size(12.0)
                        .color(COL_FAINT),
                );
                ui.label(
                    RichText::new("Settings save automatically. Windows 10/11 x64.")
                        .size(12.0)
                        .color(COL_MUTED),
                );
                if ui
                    .button(RichText::new("Replay first-open tour").size(12.0).color(COL_TEAL))
                    .clicked()
                {
                    self.tour_step = Some(0);
                }
            });
        }
    }

    fn tabs_section(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 6.0).max(80.0) / 2.0;
                for (tab, label) in [(UiTab::Simple, "Simple"), (UiTab::Tuning, "Tuning")] {
                    let selected = self.tab == tab;
                    let fill = if selected { COL_BORDER } else { COL_PANEL };
                    let color = if selected { COL_TEXT } else { COL_MUTED };
                    if ui
                        .add_sized(
                            [w, 30.0],
                            egui::Button::new(RichText::new(label).strong().color(color))
                                .fill(fill)
                                .corner_radius(egui::CornerRadius::same(8)),
                        )
                        .clicked()
                    {
                        self.tab = tab;
                    }
                }
            });
        });
    }

    fn input_level(&self) -> f32 {
        match self.shared.as_ref() {
            Some(s) => ((load_f32(&s.input_peak_db) + 60.0) / 60.0).clamp(0.0, 1.0),
            None => 0.0,
        }
    }

    /// Central mic orb with Bypass/Monitor side cards. Returns (start, stop).
    fn orb_block(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut start = false;
        let mut stop = false;
        ui.horizontal(|ui| {
            // Bypass card
            let bypass_on = self.bypass;
            if toggle_card(
                ui,
                "bypass-card",
                "Bypass",
                if bypass_on { "On - raw mic" } else { "Off" },
                bypass_on,
                CardIcon::Bypass,
                COL_AMBER,
            ) {
                self.bypass = !self.bypass;
            }

            // Orb
            let orb_w = (ui.available_width() - 104.0).max(170.0);
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(orb_w, 196.0),
                egui::Sense::click(),
            );
            self.paint_orb(ui, rect);
            if resp.clicked() {
                if self.engine.is_some() {
                    stop = true;
                } else {
                    start = true;
                }
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }

            // Monitor card
            let monitor_on = self.settings.monitor_enabled;
            let subtitle = if monitor_on {
                format!("On: {}", self.monitor_short_name())
            } else {
                "Off".to_string()
            };
            if toggle_card(
                ui,
                "monitor-card",
                "Monitor",
                &subtitle,
                monitor_on,
                CardIcon::Monitor,
                COL_TEAL,
            ) {
                self.toggle_monitor();
            }
        });
        (start, stop)
    }

    fn monitor_short_name(&self) -> String {
        let Some(id) = self.settings.monitor_device.as_deref() else {
            return "no device".to_string();
        };
        let full = self
            .devices
            .outputs
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "device".to_string());
        let short = full.split('(').next().unwrap_or(&full).trim().to_string();
        if short.chars().count() > 16 {
            format!("{}…", short.chars().take(15).collect::<String>())
        } else {
            short
        }
    }

    fn paint_orb(&self, ui: &egui::Ui, rect: egui::Rect) {
        let painter = ui.painter_at(rect);
        let center = rect.center() + egui::vec2(0.0, -16.0);
        let t = ui.ctx().input(|i| i.time) as f32;
        let level = self.input_level();
        let state = self.current_state();
        let (c1, c2, ring_alpha, label, sublabel, label_color) = match state {
            EngineState::Running => (
                COL_TEAL,
                COL_PURPLE,
                200u8,
                "ACTIVE",
                "Cleanup Running",
                COL_GREEN,
            ),
            EngineState::Calibrating => (
                COL_AMBER,
                COL_TEAL,
                180,
                "CALIBRATING",
                "Measuring room noise - stay quiet",
                COL_AMBER,
            ),
            EngineState::Starting => (
                COL_AMBER,
                COL_TEAL,
                160,
                "STARTING",
                "Loading model...",
                COL_AMBER,
            ),
            EngineState::Error => (
                COL_RED,
                COL_PURPLE,
                170,
                "ERROR",
                "See the message below",
                COL_RED,
            ),
            EngineState::Stopped => (
                Color32::from_rgb(105, 125, 155),
                COL_BORDER,
                150,
                "STANDBY",
                "Press the microphone to start",
                COL_MUTED,
            ),
        };

        // Outer wavy rings (amplitude follows the input level).
        for (ri, (radius, alpha)) in [(82.0, 64u8), (93.0, 42), (104.0, 26)]
            .into_iter()
            .enumerate()
        {
            let mut pts = Vec::with_capacity(73);
            for i in 0..=72 {
                let a = i as f32 / 72.0 * std::f32::consts::TAU;
                let wob = (a * 3.0 + t * 1.8 + ri as f32 * 1.3).sin() * (2.0 + 8.0 * level)
                    + (a * 7.0 - t * 2.6).sin() * 1.6;
                let r = radius + wob;
                pts.push(egui::pos2(center.x + r * a.cos(), center.y + r * a.sin()));
            }
            let base = if ri % 2 == 0 { c1 } else { c2 };
            let col = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
            painter.add(egui::Shape::closed_line(pts, Stroke::new(1.2, col)));
        }

        // Gradient ring.
        let segs = 56;
        for i in 0..segs {
            let a0 = i as f32 / segs as f32 * std::f32::consts::TAU;
            let a1 = (i + 1) as f32 / segs as f32 * std::f32::consts::TAU;
            let mid = (a0 + a1) * 0.5;
            let f = ((mid.sin()) + 1.0) * 0.5;
            let col = lerp_color(c2, c1, f);
            let col = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), ring_alpha);
            painter.line_segment(
                [
                    egui::pos2(center.x + 66.0 * a0.cos(), center.y + 66.0 * a0.sin()),
                    egui::pos2(center.x + 66.0 * a1.cos(), center.y + 66.0 * a1.sin()),
                ],
                Stroke::new(3.2, col),
            );
        }

        // Inner disc.
        painter.circle_filled(center, 60.0, Color32::from_rgb(13, 23, 40));
        painter.circle_stroke(center, 60.0, Stroke::new(1.0, COL_BORDER));

        paint_mic_icon(&painter, center, c1);

        // State label under the orb (centered, dot placed from measured text rect).
        let label_pos = egui::pos2(center.x, center.y + 76.0);
        let text_rect = painter.text(
            label_pos,
            egui::Align2::CENTER_TOP,
            label,
            egui::FontId::proportional(15.0),
            label_color,
        );
        painter.circle_filled(
            egui::pos2(text_rect.left() - 10.0, text_rect.center().y),
            3.5,
            label_color,
        );
        painter.text(
            label_pos + egui::vec2(0.0, 19.0),
            egui::Align2::CENTER_TOP,
            sublabel,
            egui::FontId::proportional(11.5),
            COL_MUTED,
        );
    }

    fn simple_section(
        &mut self,
        ui: &mut egui::Ui,
        start: &mut bool,
        stop: &mut bool,
        recalibrate: &mut bool,
    ) {
        let running = self.engine.is_some();
        let (label, fill, text_color) = if running {
            ("Stop processing", Color32::from_rgb(64, 28, 36), COL_RED)
        } else {
            ("Start processing", COL_TEAL_DARK, COL_TEXT)
        };
        if ui
            .add_sized(
                [ui.available_width(), 44.0],
                egui::Button::new(RichText::new(label).strong().size(15.0).color(text_color))
                    .fill(fill)
                    .corner_radius(egui::CornerRadius::same(10)),
            )
            .clicked()
        {
            if running {
                *stop = true;
            } else {
                *start = true;
            }
        }
        ui.add_space(6.0);
        self.device_section(ui, running, recalibrate);
    }

    fn tuning_section(&mut self, ui: &mut egui::Ui, recalibrate: &mut bool) {
        let running = self.engine.is_some();
        section_title(ui, "Voice Tuning");

        // Preset chips.
        let mut chosen: Option<PresetId> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for id in PresetId::ALL {
                let selected = self.preset_choice == Some(id);
                let text = if selected {
                    format!("• {}", id.name())
                } else {
                    id.name().to_string()
                };
                let fill = if selected { COL_TEAL_DARK } else { COL_CARD };
                let stroke = if selected { COL_TEAL } else { COL_BORDER };
                let color = if selected { COL_TEXT } else { COL_MUTED };
                if ui
                    .add(
                        egui::Button::new(RichText::new(text).color(color))
                            .fill(fill)
                            .stroke(Stroke::new(1.0, stroke))
                            .corner_radius(egui::CornerRadius::same(8)),
                    )
                    .clicked()
                {
                    chosen = Some(id);
                }
            }
            if self.preset_choice.is_none() {
                egui::Frame::default()
                    .fill(COL_TEAL_DARK)
                    .stroke(Stroke::new(1.0, COL_TEAL))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 8,
                        top: 3,
                        bottom: 3,
                    })
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(preset_display(None, self.custom_base))
                                .color(COL_TEXT),
                        );
                    });
            }
        });
        if let Some(id) = chosen {
            self.settings.voice = VoiceParams::from_preset(id);
            self.preset_choice = Some(id);
            self.custom_base = id;
        }

        ui.add_space(2.0);
        // Gradient sliders in a card.
        card_frame().show(ui, |ui| {
            let mut changed = false;
            let nr_d = format!("{:.0}%", self.settings.voice.nr);
            changed |= gradient_slider(ui, "Noise Reduction", &mut self.settings.voice.nr, 0.0, 100.0, 1.0, &nr_d);
            let clarity_d = format!("{:.0}%", self.settings.voice.clarity);
            changed |= gradient_slider(ui, "Clarity", &mut self.settings.voice.clarity, 0.0, 100.0, 1.0, &clarity_d);
            let warmth_d = warmth_display(self.settings.voice.warmth);
            changed |= gradient_slider(ui, "Warmth", &mut self.settings.voice.warmth, -30.0, 30.0, 1.0, &warmth_d);
            let comp_d = format!("{:.0}%", self.settings.voice.compression);
            changed |= gradient_slider(ui, "Compression", &mut self.settings.voice.compression, 0.0, 100.0, 1.0, &comp_d);
            let gain_d = format!("{:+.1} dB", self.settings.voice.output_gain_db);
            changed |= gradient_slider(ui, "Output Gain", &mut self.settings.voice.output_gain_db, -12.0, 12.0, 0.5, &gain_d);
            if changed {
                self.settings.voice.preset = self.custom_base;
                self.preset_choice = None;
            }
        });

        // Reset / Save row.
        let mut reset = false;
        let mut save = false;
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Reset to Preset").size(12.0).color(COL_MUTED),
                    )
                    .fill(COL_CARD)
                    .corner_radius(egui::CornerRadius::same(7)),
                )
                .clicked()
            {
                reset = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Save Preset").size(12.0).color(COL_TEXT))
                            .fill(COL_TEAL_DARK)
                            .corner_radius(egui::CornerRadius::same(7)),
                    )
                    .clicked()
                {
                    save = true;
                }
            });
        });
        if reset {
            let base = self.custom_base;
            self.settings.voice = VoiceParams::from_preset(base);
            self.preset_choice = Some(base);
        }
        if save {
            self.save_now();
            self.notice_message =
                Some("Settings saved. Your current tuning is stored and restored on launch.".to_string());
        }

        ui.add_space(4.0);
        self.device_section(ui, running, recalibrate);
        ui.add_space(8.0);
        card_frame().show(ui, |ui| {
            self.status_section(ui);
        });
    }

    fn device_section(
        &mut self,
        ui: &mut egui::Ui,
        running: bool,
        recalibrate: &mut bool,
    ) {
        let mut refresh = false;
        let mut setup_clicked = false;
        let mut download_clicked = false;
        let cable_selected = self.cable_output_selected();
        let cable_detected = self.cable_detected();
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Audio Devices").strong().size(14.5).color(COL_TEXT));
                if cable_selected {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(132.0, 20.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(
                            rect,
                            egui::CornerRadius::same(10),
                            COL_TEAL_DARK,
                        );
                        painter.circle_filled(
                            egui::pos2(rect.left() + 10.0, rect.center().y),
                            3.0,
                            COL_GREEN,
                        );
                        painter.text(
                            egui::pos2(rect.left() + 18.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            "Virtual Mic Ready",
                            egui::FontId::proportional(11.0),
                            COL_TEXT,
                        );
                    });
                }
            });

            if running {
                ui.label(
                    RichText::new("Stop processing to change audio devices.")
                        .size(11.5)
                        .color(COL_AMBER),
                );
            }

            ui.add_enabled_ui(!running, |ui| {
                ui.add_space(2.0);
                ui.label(RichText::new("Microphone (input)").size(12.0).color(COL_MUTED));
                let selected = devices::resolve_id(
                    self.settings.input_device.as_deref(),
                    &self.devices.inputs,
                    self.devices.default_input.as_deref(),
                );
                if let Some(id) = device_combo(
                    ui,
                    "input-device",
                    selected.as_deref(),
                    &self.devices.inputs,
                    self.devices.default_input.as_deref(),
                    "input",
                ) {
                    self.settings.input_device = Some(id);
                }

                ui.add_space(4.0);
                ui.label(
                    RichText::new("Output (processed voice destination, e.g. CABLE Input)")
                        .size(12.0)
                        .color(COL_MUTED),
                );
                let selected = devices::resolve_id(
                    self.settings.output_device.as_deref(),
                    &self.devices.outputs,
                    self.devices.default_output.as_deref(),
                );
                if let Some(id) = device_combo(
                    ui,
                    "output-device",
                    selected.as_deref(),
                    &self.devices.outputs,
                    self.devices.default_output.as_deref(),
                    "output",
                ) {
                    self.settings.output_device = Some(id);
                }

                ui.add_space(4.0);
                if ui
                    .checkbox(
                        &mut self.settings.monitor_enabled,
                        RichText::new("Monitor processed voice (headphones recommended)")
                            .color(COL_TEXT),
                    )
                    .changed()
                    && self.settings.monitor_enabled
                {
                    if self.settings.monitor_device.is_none() {
                        self.settings.monitor_device = devices::resolve_id(
                            None,
                            &self.devices.outputs,
                            self.devices.default_output.as_deref(),
                        );
                    }
                    if self.settings.monitor_device.is_none() {
                        self.settings.monitor_enabled = false;
                        self.error_message =
                            Some("No output device is available for monitoring".to_string());
                    }
                }

                let monitor_enabled = self.settings.monitor_enabled;
                ui.add_enabled_ui(monitor_enabled, |ui| {
                    ui.label(RichText::new("Monitor output device").size(12.0).color(COL_MUTED));
                    let selected = devices::resolve_id(
                        self.settings.monitor_device.as_deref(),
                        &self.devices.outputs,
                        self.devices.default_output.as_deref(),
                    );
                    if let Some(id) = device_combo(
                        ui,
                        "monitor-device",
                        selected.as_deref(),
                        &self.devices.outputs,
                        self.devices.default_output.as_deref(),
                        "monitor output",
                    ) {
                        self.settings.monitor_device = Some(id);
                    }
                });
            });

            ui.add_space(6.0);
            // Refresh + Recalibrate row.
            let can_recalibrate = running && self.current_state() == EngineState::Running;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !running,
                        egui::Button::new(RichText::new("Refresh devices").size(12.5)),
                    )
                    .clicked()
                {
                    refresh = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            can_recalibrate,
                            egui::Button::new(
                                RichText::new("Recalibrate Noise Floor").size(12.5),
                            )
                            .fill(if can_recalibrate {
                                COL_TEAL_DARK
                            } else {
                                COL_CARD
                            })
                            .corner_radius(egui::CornerRadius::same(7)),
                        )
                        .on_hover_text(
                            "Re-measure room noise and speech level. Stay quiet for the first ~1.5 seconds.",
                        )
                        .clicked()
                    {
                        *recalibrate = true;
                    }
                });
            });

            // Virtual-cable footer inside the card.
            ui.add_space(4.0);
            if cable_detected {
                ui.label(
                    RichText::new("VB-Audio Virtual Cable detected.")
                        .size(12.0)
                        .color(COL_GREEN),
                );
                if ui
                    .add_enabled(
                        !running,
                        egui::Button::new(
                            RichText::new("Use as virtual microphone (one-click setup)")
                                .strong()
                                .color(COL_TEXT),
                        )
                        .fill(COL_TEAL_DARK)
                        .corner_radius(egui::CornerRadius::same(8)),
                    )
                    .clicked()
                {
                    setup_clicked = true;
                }
            } else {
                ui.label(
                    RichText::new("Virtual microphone: install VB-Audio Virtual Cable, then set Output to 'CABLE Input'.")
                        .size(12.0)
                        .color(COL_MUTED),
                );
                if ui
                    .button(RichText::new("Open VB-Cable download page").size(12.0))
                    .clicked()
                {
                    download_clicked = true;
                }
            }
        });
        if refresh {
            self.refresh_devices();
        }
        if setup_clicked {
            self.apply_virtual_mic_setup();
        }
        if download_clicked {
            if let Err(e) = virtual_mic::open_url(VB_CABLE_URL) {
                self.error_message = Some(e);
            }
        }
    }

    fn status_section(&self, ui: &mut egui::Ui) {
        section_title(ui, "Status");
        let Some(shared) = self.shared.as_ref() else {
            ui.label(
                RichText::new("Stopped. Choose devices and press Start.")
                    .size(12.5)
                    .color(COL_MUTED),
            );
            return;
        };
        let state = shared.state();
        ui.horizontal(|ui| {
            ui.label("State:");
            let color = match state {
                EngineState::Running => COL_GREEN,
                EngineState::Calibrating | EngineState::Starting => COL_AMBER,
                EngineState::Error => COL_RED,
                EngineState::Stopped => COL_MUTED,
            };
            ui.colored_label(color, state.label());
        });
        if state == EngineState::Calibrating {
            let done = shared.cal_progress.load(Ordering::Relaxed) as f32;
            let frac = (done / CAL_BLOCKS as f32).clamp(0.0, 1.0);
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_width(ui.available_width())
                    .text(format!(
                        "Measuring room noise - stay quiet ({:.0}%)",
                        frac * 100.0
                    )),
            );
        }

        level_bar(ui, "Input peak", load_f32(&shared.input_peak_db));
        level_bar(ui, "Output peak", load_f32(&shared.output_peak_db));

        let load = load_f32(&shared.proc_load_pct);
        ui.add(
            egui::ProgressBar::new((load / 100.0).clamp(0.0, 1.0))
                .desired_width(ui.available_width())
                .text(format!("Processing load: {load:.0}% of real time")),
        );

        let latency = load_f32(&shared.latency_ms);
        let latency_text = if latency > 0.0 {
            format!("{latency:.0} ms (estimated)")
        } else {
            "model loading...".to_string()
        };
        ui.label(format!(
            "Latency: {latency_text}   Underruns: {}   Dropped in/out: {}/{}   Stream errors: {}",
            shared.underruns.load(Ordering::Relaxed),
            shared.dropped_input.load(Ordering::Relaxed),
            shared.dropped_output.load(Ordering::Relaxed),
            shared.stream_errors.load(Ordering::Relaxed),
        ));

        if let Some(cal) = shared.calibration_snapshot() {
            ui.small(format!(
                "Calibration: noise {:.1} dBFS | speech {:.1} dBFS | input gain {:+.1} dB | expander threshold {:.1} dBFS | peak {:.1} dBFS",
                cal.noise_floor_db,
                cal.speech_level_db,
                cal.input_gain_db,
                cal.expander_threshold_db,
                cal.peak_db
            ));
        } else {
            ui.small("Calibration: not available yet");
        }
        if let Some(warning) = shared.warning() {
            ui.colored_label(COL_AMBER, format!("Audio stream warning: {warning}"));
        }
    }

    fn finish_tour(&mut self) {
        self.settings.tour_seen = true;
        self.dirty = true;
        self.tour_step = None;
        self.notice_message =
            Some("Tour complete - press the microphone orb to start.".to_string());
    }

    fn tour_overlay(&mut self, ctx: &egui::Context) {
        let Some(step) = self.tour_step else {
            return;
        };
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum TourAction {
            None,
            Skip,
            Back,
            Next,
            Finish,
        }
        let mut action = TourAction::None;
        let (title, body) = tour_content(step);
        egui::Modal::new(egui::Id::unique("voxpure-first-open-tour")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.label(
                RichText::new("FIRST-OPEN TOUR")
                    .size(10.5)
                    .strong()
                    .color(COL_TEAL),
            );
            ui.add_space(4.0);
            ui.label(RichText::new(title).size(19.0).strong().color(COL_TEXT));
            ui.add_space(6.0);
            ui.label(RichText::new(body).size(13.5).color(COL_MUTED));
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.horizontal(|ui| {
                    for i in 0..TOUR_STEP_COUNT {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(10.0, 10.0),
                            egui::Sense::hover(),
                        );
                        let col = if i == step {
                            COL_TEAL
                        } else if i < step {
                            COL_PURPLE
                        } else {
                            COL_BORDER
                        };
                        ui.painter_at(rect).circle_filled(rect.center(), 4.0, col);
                    }
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Skip tour").size(12.5).color(COL_MUTED),
                        )
                        .fill(COL_CARD)
                        .corner_radius(egui::CornerRadius::same(8)),
                    )
                    .clicked()
                {
                    action = TourAction::Skip;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let primary = if step + 1 >= TOUR_STEP_COUNT {
                        "Start using VoxPure"
                    } else {
                        "Next"
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(primary).strong().color(COL_TEXT),
                            )
                            .fill(COL_TEAL_DARK)
                            .corner_radius(egui::CornerRadius::same(8)),
                        )
                        .clicked()
                    {
                        action = if step + 1 >= TOUR_STEP_COUNT {
                            TourAction::Finish
                        } else {
                            TourAction::Next
                        };
                    }
                    if step > 0
                        && ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Back").size(12.5).color(COL_MUTED),
                                )
                                .fill(COL_CARD)
                                .corner_radius(egui::CornerRadius::same(8)),
                            )
                            .clicked()
                    {
                        action = TourAction::Back;
                    }
                });
            });
        });
        match action {
            TourAction::Skip | TourAction::Finish => self.finish_tour(),
            TourAction::Next => self.tour_step = tour_next(step),
            TourAction::Back => self.tour_step = Some(tour_prev(step)),
            TourAction::None => {}
        }
    }

    fn footer_text(&self) -> (String, Color32) {
        let running = self.engine.is_some();
        if self.cable_output_selected() && running {
            (
                "• Virtual microphone ready. VoxPure routing active. Ready for Discord, Zoom, OBS."
                    .to_string(),
                COL_GREEN,
            )
        } else if self.cable_output_selected() {
            (
                "• Virtual microphone device selected - press the microphone to start."
                    .to_string(),
                COL_GREEN,
            )
        } else if self.cable_detected() {
            (
                "Tip: set Output to 'CABLE Input' or use the one-click virtual microphone setup."
                    .to_string(),
                COL_MUTED,
            )
        } else {
            (
                "Install VB-Audio Virtual Cable to use VoxPure as a virtual microphone."
                    .to_string(),
                COL_MUTED,
            )
        }
    }
}

impl App for VoxPureApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_engine();
        let before = self.settings.clone();
        let mut start = false;
        let mut stop = false;
        let mut recalibrate = false;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(COL_BG)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 7.0);
                        self.header_section(ui);
                        ui.add_space(2.0);
                        self.tabs_section(ui);
                        ui.add_space(2.0);
                        let (s, t) = self.orb_block(ui);
                        start |= s;
                        stop |= t;
                        ui.add_space(2.0);
                        match self.tab {
                            UiTab::Simple => {
                                self.simple_section(ui, &mut start, &mut stop, &mut recalibrate)
                            }
                            UiTab::Tuning => self.tuning_section(ui, &mut recalibrate),
                        }

                        ui.add_space(6.0);
                        if let Some(notice) = self.notice_message.clone() {
                            ui.colored_label(COL_GREEN, notice);
                        }
                        if let Some(err) = self.error_message.clone() {
                            ui.colored_label(COL_RED, format!("Error: {err}"));
                        }
                        if let Some(err) = self.device_error.clone() {
                            ui.colored_label(COL_AMBER, format!("Device error: {err}"));
                        }
                        let (footer, color) = self.footer_text();
                        ui.label(RichText::new(footer).size(12.0).color(color));
                        ui.label(
                            RichText::new(format!(
                                "Settings file: {}",
                                self.settings_path.display()
                            ))
                            .size(11.0)
                            .color(COL_FAINT),
                        );
                    });
            });

        self.tour_overlay(ui.ctx());

        if start {
            self.start_engine();
        }
        if stop {
            self.stop_engine();
        }
        self.sync_control(recalibrate);

        if self.settings != before {
            self.dirty = true;
        }
        self.maybe_save();
        // Adaptive repaint: full-rate redraws every frame are the main idle CPU
        // cost (egui retessellates the whole window). Keep animation smooth
        // while running or touring, and idle gently otherwise.
        let interval = if self.tour_step.is_some() || self.engine.is_some() {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(100)
        };
        ui.ctx().request_repaint_after(interval);
    }
}

impl Drop for VoxPureApp {
    fn drop(&mut self) {
        if self.dirty {
            let _ = self.settings.save(&self.settings_path);
        }
        if let Some(mut engine) = self.engine.take() {
            engine.stop();
        }
    }
}

fn card_frame() -> egui::Frame {
    egui::Frame::default()
        .fill(COL_CARD)
        .stroke(Stroke::new(1.0, COL_BORDER))
        .corner_radius(egui::CornerRadius::same(14))
        .inner_margin(egui::Margin::same(12))
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).strong().size(14.5).color(COL_TEXT));
    ui.add_space(2.0);
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

const TOUR_STEP_COUNT: usize = 5;

fn tour_content(step: usize) -> (&'static str, &'static str) {
    match step {
        0 => (
            "Welcome to VoxPure",
            "VoxPure cleans your microphone voice in real time with the embedded DeepFilterNet 3 model - no downloads, no cloud, everything stays on this PC.",
        ),
        1 => (
            "Press the microphone to start",
            "Click the big microphone orb to start and stop. Stay quiet for about 1.5 seconds while VoxPure measures your room noise and calibrates itself to your mic.",
        ),
        2 => (
            "Pick your devices",
            "Choose your real microphone as the input. For a virtual microphone in Discord, Zoom or OBS, set the output to CABLE Input - or tap 'Use as virtual microphone' in the Audio Devices card to set everything up in one click.",
        ),
        3 => (
            "Tune your voice",
            "Pick a preset chip, then adjust Noise Reduction, Clarity, Warmth, Compression and Output Gain. Changes apply live while running. The Bypass card (left of the orb) lets you compare raw vs cleaned sound.",
        ),
        _ => (
            "You're ready",
            "Press the microphone, speak, and join your call. In Discord, Zoom or OBS select 'CABLE Output' (or Default) as your microphone. You can replay this tour anytime from the Settings button.",
        ),
    }
}

fn tour_next(step: usize) -> Option<usize> {
    if step + 1 < TOUR_STEP_COUNT {
        Some(step + 1)
    } else {
        None
    }
}

fn tour_prev(step: usize) -> usize {
    step.saturating_sub(1)
}

fn warmth_display(v: f32) -> String {
    if v.abs() < 0.05 {
        "0 dB".to_string()
    } else {
        format!("{:+.1} dB", v / 10.0)
    }
}

fn wave_bars(ui: &mut egui::Ui, level: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 18.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let heights = [0.45f32, 0.8, 1.0, 0.6];
    for (i, h) in heights.iter().enumerate() {
        let bh = (16.0 * h * (0.55 + 0.45 * level)).clamp(3.0, 16.0);
        let cx = rect.left() + 4.0 + i as f32 * 7.0;
        let bar = egui::Rect::from_center_size(
            egui::pos2(cx, rect.center().y),
            egui::vec2(3.0, bh),
        );
        painter.rect_filled(bar, egui::CornerRadius::same(2), COL_TEAL);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardIcon {
    Bypass,
    Monitor,
}

/// Clickable side card next to the orb. Returns true when clicked.
fn toggle_card(
    ui: &mut egui::Ui,
    salt: &str,
    title: &str,
    subtitle: &str,
    active: bool,
    icon: CardIcon,
    accent: Color32,
) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(96.0, 150.0), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter_at(rect);
    let card = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.top() + 24.0),
        egui::vec2(96.0, 104.0),
    );
    let fill = if active {
        lerp_color(COL_CARD, accent, 0.22)
    } else {
        COL_CARD
    };
    let stroke = if active { accent } else { COL_BORDER };
    painter.rect_filled(card, egui::CornerRadius::same(14), fill);
    painter.rect_stroke(
        card,
        egui::CornerRadius::same(14),
        Stroke::new(1.2, stroke),
        egui::StrokeKind::Inside,
    );

    let icon_center = egui::pos2(card.center().x, card.center().y - 20.0);
    let icon_color = if active { accent } else { COL_MUTED };
    match icon {
        CardIcon::Bypass => {
            painter.circle_stroke(icon_center, 11.0, Stroke::new(2.2, icon_color));
            painter.line_segment(
                [
                    icon_center - egui::vec2(8.0, 8.0),
                    icon_center + egui::vec2(8.0, 8.0),
                ],
                Stroke::new(2.2, icon_color),
            );
        }
        CardIcon::Monitor => {
            // Headphone band (upper semicircle) plus two ear pads.
            let mut pts = Vec::new();
            for i in 0..=14 {
                let a = std::f32::consts::PI * i as f32 / 14.0;
                pts.push(egui::pos2(
                    icon_center.x + 13.0 * a.cos(),
                    icon_center.y + 3.0 - 12.0 * a.sin(),
                ));
            }
            painter.add(egui::Shape::line(pts, Stroke::new(2.4, icon_color)));
            for dx in [-16.0f32, 10.0] {
                let pad = egui::Rect::from_min_size(
                    egui::pos2(icon_center.x + dx, icon_center.y - 3.0),
                    egui::vec2(6.0, 12.0),
                );
                painter.rect_filled(pad, egui::CornerRadius::same(3), icon_color);
            }
        }
    }

    let title_pos = egui::pos2(card.center().x, card.center().y + 16.0);
    painter.text(
        title_pos,
        egui::Align2::CENTER_TOP,
        title,
        egui::FontId::proportional(13.0),
        COL_TEXT,
    );
    painter.text(
        egui::pos2(card.center().x, card.center().y + 34.0),
        egui::Align2::CENTER_TOP,
        subtitle,
        egui::FontId::proportional(10.5),
        COL_MUTED,
    );
    let _ = salt;
    resp.clicked()
}

fn paint_mic_icon(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let dark = Color32::from_rgb(18, 28, 46);
    // Capsule.
    let cap = egui::Rect::from_center_size(center + egui::vec2(0.0, -8.0), egui::vec2(26.0, 44.0));
    painter.rect_filled(cap, egui::CornerRadius::same(13), color);
    for dy in [-11.0f32, -4.0, 3.0, 10.0] {
        painter.line_segment(
            [
                egui::pos2(center.x - 7.0, center.y - 8.0 + dy),
                egui::pos2(center.x + 7.0, center.y - 8.0 + dy),
            ],
            Stroke::new(1.6, dark),
        );
    }
    // Side sound bars.
    for (dx, half_h) in [
        (-26.0f32, 5.0f32),
        (-35.0, 8.0),
        (-44.0, 11.0),
        (26.0, 5.0),
        (35.0, 8.0),
        (44.0, 11.0),
    ] {
        painter.line_segment(
            [
                egui::pos2(center.x + dx, center.y - 8.0 - half_h),
                egui::pos2(center.x + dx, center.y - 8.0 + half_h),
            ],
            Stroke::new(3.0, COL_TEAL),
        );
    }
    // Stand arc, stem and base.
    let mut pts = Vec::new();
    for i in 0..=16 {
        let a = std::f32::consts::PI * i as f32 / 16.0;
        pts.push(egui::pos2(
            center.x + 21.0 * a.cos(),
            center.y - 4.0 + 19.0 * a.sin(),
        ));
    }
    painter.add(egui::Shape::line(pts, Stroke::new(2.6, color)));
    painter.line_segment(
        [
            egui::pos2(center.x, center.y + 15.0),
            egui::pos2(center.x, center.y + 24.0),
        ],
        Stroke::new(2.6, color),
    );
    painter.line_segment(
        [
            egui::pos2(center.x - 13.0, center.y + 24.0),
            egui::pos2(center.x + 13.0, center.y + 24.0),
        ],
        Stroke::new(2.6, color),
    );
}

fn gradient_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    display: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized(
            [104.0, 22.0],
            egui::Label::new(RichText::new(label).size(13.0).color(COL_MUTED)),
        );
        let pill_w = 62.0;
        let track_w = (ui.available_width() - pill_w - 8.0).max(60.0);
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(track_w, 22.0),
            egui::Sense::click_and_drag(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let painter = ui.painter_at(rect);
        let frac = ((*value - min) / (max - min)).clamp(0.0, 1.0);
        let track = egui::Rect::from_center_size(rect.center(), egui::vec2(track_w, 6.0));
        painter.rect_filled(track, egui::CornerRadius::same(3), COL_TRACK_OFF);
        let filled_w = track.width() * frac;
        let segs = 28u32;
        for i in 0..segs {
            let x0 = track.left() + track.width() * i as f32 / segs as f32;
            if x0 >= track.left() + filled_w {
                break;
            }
            let x1 = (track.left() + track.width() * (i + 1) as f32 / segs as f32)
                .min(track.left() + filled_w);
            let seg = egui::Rect::from_min_max(
                egui::pos2(x0, track.top()),
                egui::pos2(x1, track.bottom()),
            );
            painter.rect_filled(
                seg,
                egui::CornerRadius::same(0),
                lerp_color(COL_PURPLE, COL_TEAL, i as f32 / segs as f32),
            );
        }
        let knob = egui::pos2(track.left() + filled_w, track.center().y);
        painter.circle_filled(knob, 8.0, COL_TEXT);
        painter.circle_stroke(knob, 8.0, Stroke::new(1.0, COL_KNOB_RING));

        if resp.dragged() || resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let f = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
                let mut v = min + f * (max - min);
                if step > 0.0 {
                    v = (v / step).round() * step;
                }
                v = v.clamp(min, max);
                if (*value - v).abs() > 1e-6 {
                    *value = v;
                    changed = true;
                }
            }
        }

        let (pill, _) =
            ui.allocate_exact_size(egui::vec2(pill_w, 22.0), egui::Sense::hover());
        let pp = ui.painter_at(pill);
        pp.rect_filled(pill, egui::CornerRadius::same(7), COL_TRACK_OFF);
        pp.text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            display,
            egui::FontId::proportional(12.5),
            COL_TEXT,
        );
    });
    changed
}

fn preset_display(choice: Option<PresetId>, base: PresetId) -> String {
    match choice {
        Some(id) => id.name().to_string(),
        None => format!("Custom (from {})", base.name()),
    }
}

fn selected_device_label(selected: Option<&str>, choices: &[DeviceChoice], role: &str) -> String {
    selected
        .and_then(|id| {
            choices
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
        })
        .unwrap_or_else(|| {
            if choices.is_empty() {
                format!("(no {role} devices found)")
            } else {
                format!("(select {role} device)")
            }
        })
}

fn device_combo(
    ui: &mut egui::Ui,
    salt: &str,
    selected: Option<&str>,
    choices: &[DeviceChoice],
    default_id: Option<&str>,
    role: &str,
) -> Option<String> {
    let mut chosen = None;
    egui::ComboBox::from_id_salt(salt)
        .selected_text(selected_device_label(selected, choices, role))
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for device in choices {
                let mut label = device.name.clone();
                if default_id == Some(device.id.as_str()) {
                    label.push_str(" (default)");
                }
                if ui
                    .selectable_label(selected == Some(device.id.as_str()), label)
                    .clicked()
                {
                    chosen = Some(device.id.clone());
                }
            }
        });
    chosen
}

fn level_bar(ui: &mut egui::Ui, label: &str, db: f32) {
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.label(format!("{label}:"));
        ui.add(
            egui::ProgressBar::new(frac)
                .desired_width(240.0)
                .text(format!("{db:.1} dBFS")),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_display_and_custom_detection_match_values() {
        let base = VoiceParams::from_preset(PresetId::ClearVoice);
        assert_eq!(
            preset_display(Some(PresetId::ClearVoice), PresetId::ClearVoice),
            "Clear Voice"
        );
        assert_eq!(
            preset_display(None, PresetId::ClearVoice),
            "Custom (from Clear Voice)"
        );
        let mut edited = base.clone();
        edited.nr = 10.0;
        assert_ne!(edited, VoiceParams::from_preset(edited.preset));
        edited.reset();
        assert_eq!(edited, base);
    }

    #[test]
    fn device_label_falls_back_to_placeholder_without_a_match() {
        let empty: Vec<DeviceChoice> = Vec::new();
        assert_eq!(
            selected_device_label(None, &empty, "input"),
            "(no input devices found)"
        );
        let choices = vec![DeviceChoice {
            id: "id-1".into(),
            name: "Mic".into(),
        }];
        assert_eq!(
            selected_device_label(Some("id-1"), &choices, "input"),
            "Mic"
        );
        assert_eq!(
            selected_device_label(None, &choices, "input"),
            "(select input device)"
        );
        assert_eq!(
            selected_device_label(Some("missing"), &choices, "input"),
            "(select input device)"
        );
    }

    #[test]
    fn warmth_and_gradient_helpers_behave() {
        assert_eq!(warmth_display(0.0), "0 dB");
        assert_eq!(warmth_display(15.0), "+1.5 dB");
        assert_eq!(warmth_display(-30.0), "-3.0 dB");
        assert_eq!(
            lerp_color(COL_PURPLE, COL_TEAL, 0.0),
            COL_PURPLE
        );
        assert_eq!(lerp_color(COL_PURPLE, COL_TEAL, 1.0), COL_TEAL);
        assert_eq!(lerp_color(COL_PURPLE, COL_TEAL, 7.0), COL_TEAL);
    }

    #[test]
    fn tour_navigation_clamps_at_both_ends() {
        assert_eq!(TOUR_STEP_COUNT, 5);
        assert_eq!(tour_next(0), Some(1));
        assert_eq!(tour_next(3), Some(4));
        assert_eq!(tour_next(4), None);
        assert_eq!(tour_next(99), None);
        assert_eq!(tour_prev(0), 0);
        assert_eq!(tour_prev(1), 0);
        assert_eq!(tour_prev(4), 3);
        for step in 0..TOUR_STEP_COUNT {
            let (title, body) = tour_content(step);
            assert!(!title.is_empty() && !body.is_empty(), "step {step} has copy");
        }
    }
}
