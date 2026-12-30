//! Desktop GUI built with eframe/egui.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};
use eframe::App;

use crate::calibrate::CAL_BLOCKS;
use crate::devices::{self, DeviceChoice};
use crate::dsp::{PresetId, VoiceParams};
use crate::engine::{load_f32, Engine, EngineConfig, EngineState, Shared};
use crate::settings::{default_path, Settings};
use crate::virtual_mic::{self, find_vb_cable_capture, find_vb_cable_output, VB_CABLE_URL};

const WINDOW_WIDTH: f32 = 760.0;
const WINDOW_HEIGHT: f32 = 800.0;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// Launch the desktop window. Blocks until the user closes it.
pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VoxPure")
            .with_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT])
            .with_min_inner_size([680.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "VoxPure",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(VoxPureApp::new()))
        }),
    )
    .map_err(|e| format!("GUI error: {e}"))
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

    fn device_section(&mut self, ui: &mut egui::Ui, running: bool) {
        ui.heading("Audio devices");
        if running {
            ui.small("Stop processing to change audio devices.");
        }
        let mut refresh = false;
        ui.add_enabled_ui(!running, |ui| {
            ui.label("Microphone (input)");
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
            ui.label("Output (processed voice destination, e.g. CABLE Input)");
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

            ui.add_space(6.0);
            if ui
                .checkbox(
                    &mut self.settings.monitor_enabled,
                    "Monitor processed voice on an output (headphones recommended)",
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
                ui.label("Monitor output device");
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

            ui.add_space(6.0);
            if ui.button("Refresh device list").clicked() {
                refresh = true;
            }
        });
        if refresh {
            self.refresh_devices();
        }
    }

    fn voice_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Voice");
        let mut chosen = None;
        let choice = self.preset_choice;
        let base = self.custom_base;
        egui::ComboBox::from_id_salt("voice-preset")
            .selected_text(preset_display(choice, base))
            .width(280.0)
            .show_ui(ui, |ui| {
                for id in PresetId::ALL {
                    if ui
                        .selectable_label(choice == Some(id), id.name())
                        .clicked()
                    {
                        chosen = Some(id);
                    }
                }
            });
        if let Some(id) = chosen {
            self.settings.voice = VoiceParams::from_preset(id);
            self.preset_choice = Some(id);
            self.custom_base = id;
        }

        ui.add_space(4.0);
        let mut changed = false;
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.voice.nr, 0.0..=100.0)
                    .text("Noise Reduction")
                    .fixed_decimals(0)
                    .step_by(1.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.voice.clarity, 0.0..=100.0)
                    .text("Clarity")
                    .fixed_decimals(0)
                    .step_by(1.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.voice.warmth, -30.0..=30.0)
                    .text("Warmth (tenths of dB)")
                    .fixed_decimals(0)
                    .step_by(1.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.voice.compression, 0.0..=100.0)
                    .text("Compression")
                    .fixed_decimals(0)
                    .step_by(1.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.voice.output_gain_db, -12.0..=12.0)
                    .text("Output Gain")
                    .suffix(" dB")
                    .fixed_decimals(1)
                    .step_by(0.5),
            )
            .changed();
        if changed {
            self.settings.voice.preset = self.custom_base;
            self.preset_choice = None;
        }

        let mut reset = false;
        ui.horizontal(|ui| {
            if ui
                .button(format!("Reset to {}", self.custom_base.name()))
                .clicked()
            {
                reset = true;
            }
            if self.preset_choice.is_none() {
                ui.small("Custom settings derived from a preset");
            }
        });
        if reset {
            let base = self.custom_base;
            self.settings.voice = VoiceParams::from_preset(base);
            self.preset_choice = Some(base);
        }
    }

    /// Returns (start clicked, stop clicked, recalibrate clicked).
    fn transport_section(&mut self, ui: &mut egui::Ui) -> (bool, bool, bool) {
        let running = self.engine.is_some();
        let can_recalibrate = running && self.current_state() == EngineState::Running;
        let mut start = false;
        let mut stop = false;
        let mut recalibrate = false;

        ui.heading("Control");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!running, egui::Button::new("Start"))
                .clicked()
            {
                start = true;
            }
            if ui
                .add_enabled(running, egui::Button::new("Stop"))
                .clicked()
            {
                stop = true;
            }
            if ui
                .add_enabled(can_recalibrate, egui::Button::new("Recalibrate noise floor"))
                .on_hover_text(
                    "Re-measure room noise and speech level. Stay quiet for the first ~1.5 seconds.",
                )
                .clicked()
            {
                recalibrate = true;
            }
        });
        ui.checkbox(
            &mut self.bypass,
            "Bypass processing (pass the raw microphone through)",
        );
        (start, stop, recalibrate)
    }

    fn status_section(&self, ui: &mut egui::Ui) {
        ui.heading("Status");
        let Some(shared) = self.shared.as_ref() else {
            ui.label("Stopped. Choose devices and press Start.");
            return;
        };
        let state = shared.state();
        ui.horizontal(|ui| {
            ui.label("State:");
            let color = match state {
                EngineState::Running => Color32::from_rgb(120, 220, 140),
                EngineState::Calibrating | EngineState::Starting => {
                    Color32::from_rgb(240, 200, 90)
                }
                EngineState::Error => Color32::from_rgb(255, 100, 100),
                EngineState::Stopped => Color32::from_rgb(170, 170, 170),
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
            ui.colored_label(
                Color32::from_rgb(255, 180, 80),
                format!("Audio stream warning: {warning}"),
            );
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

    fn vb_cable_section(&mut self, ui: &mut egui::Ui) {
        let names: Vec<String> = self
            .devices
            .outputs
            .iter()
            .map(|d| d.name.clone())
            .collect();
        if find_vb_cable_output(&names).is_some() {
            ui.colored_label(
                Color32::from_rgb(120, 220, 140),
                "VB-Audio Virtual Cable detected.",
            );
            ui.small(
                "To use VoxPure as a virtual microphone: set Output above to 'CABLE Input (VB-Audio Virtual Cable)', then select 'CABLE Output (VB-Audio Virtual Cable)' as the microphone in your call or recording app.",
            );
            let running = self.engine.is_some();
            let mut setup_clicked = false;
            ui.add_enabled_ui(!running, |ui| {
                if ui
                    .button("Use as virtual microphone (one-click VB-Cable setup)")
                    .clicked()
                {
                    setup_clicked = true;
                }
            });
            if running {
                ui.small("Stop processing to change the audio device setup.");
            }
            if setup_clicked {
                self.apply_virtual_mic_setup();
            }
        } else {
            ui.label(
                "Virtual microphone: install VB-Audio Virtual Cable, then set Output to 'CABLE Input'.",
            );
            if ui.button("Open VB-Cable download page").clicked() {
                if let Err(e) = virtual_mic::open_url(VB_CABLE_URL) {
                    self.error_message = Some(e);
                }
            }
        }
        if let Some(notice) = self.notice_message.clone() {
            ui.colored_label(Color32::from_rgb(120, 220, 140), notice);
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

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.heading("VoxPure");
                    ui.label(
                        "Real-time voice cleanup. DeepFilterNet 3 is embedded in this executable; no model files or cloud service are needed.",
                    );
                    ui.add_space(8.0);

                    let running = self.engine.is_some();
                    self.device_section(ui, running);
                    ui.separator();
                    self.voice_section(ui);
                    ui.separator();
                    let action = self.transport_section(ui);
                    start = action.0;
                    stop = action.1;
                    recalibrate = action.2;
                    ui.separator();
                    self.status_section(ui);
                    ui.separator();
                    self.vb_cable_section(ui);
                    ui.separator();

                    if let Some(err) = self.error_message.clone() {
                        ui.colored_label(
                            Color32::from_rgb(255, 110, 110),
                            format!("Error: {err}"),
                        );
                    }
                    if let Some(err) = self.device_error.clone() {
                        ui.colored_label(
                            Color32::from_rgb(255, 170, 80),
                            format!("Device error: {err}"),
                        );
                    }
                    ui.add_space(4.0);
                    ui.small(format!("Settings file: {}", self.settings_path.display()));
                });
        });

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
        ui.ctx().request_repaint_after(Duration::from_millis(33));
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
                .desired_width(280.0)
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
}
