//! Audio device enumeration and selection helpers shared by the CLI, engine and GUI.

use cpal::traits::{DeviceTrait, HostTrait};

use crate::virtual_mic::find_vb_cable_output;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceChoice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceLists {
    pub inputs: Vec<DeviceChoice>,
    pub outputs: Vec<DeviceChoice>,
    pub default_input: Option<String>,
    pub default_output: Option<String>,
}

/// Enumerate the default host's input and output endpoints.
pub fn enumerate() -> Result<DeviceLists, String> {
    let host = cpal::default_host();
    let default_input = host
        .default_input_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());
    let default_output = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());

    let mut inputs = Vec::new();
    for device in host
        .input_devices()
        .map_err(|e| format!("failed to list input devices: {e}"))?
    {
        if let Ok(id) = device.id() {
            inputs.push(DeviceChoice { id: id.to_string(), name: device.to_string() });
        }
    }
    let mut outputs = Vec::new();
    for device in host
        .output_devices()
        .map_err(|e| format!("failed to list output devices: {e}"))?
    {
        if let Ok(id) = device.id() {
            outputs.push(DeviceChoice { id: id.to_string(), name: device.to_string() });
        }
    }
    Ok(DeviceLists { inputs, outputs, default_input, default_output })
}

/// Pick the requested device if still present, else the system default if present, else the first.
pub fn resolve_id(
    requested: Option<&str>,
    devices: &[DeviceChoice],
    default_id: Option<&str>,
) -> Option<String> {
    if let Some(req) = requested {
        if devices.iter().any(|d| d.id == req) {
            return Some(req.to_string());
        }
    }
    if let Some(def) = default_id {
        if devices.iter().any(|d| d.id == def) {
            return Some(def.to_string());
        }
    }
    devices.first().map(|d| d.id.clone())
}

/// True for virtual-cable endpoint names (either direction).
pub fn is_cable_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("cable")
}

/// Preferred real microphone for virtual-mic setups: the system default unless
/// it is a virtual-cable endpoint, else the first non-cable input.
pub fn preferred_microphone(lists: &DeviceLists) -> Option<String> {
    if let Some(def) = lists.default_input.as_deref() {
        if let Some(d) = lists.inputs.iter().find(|d| d.id == def) {
            if !is_cable_name(&d.name) {
                return Some(def.to_string());
            }
        }
    }
    lists
        .inputs
        .iter()
        .find(|d| !is_cable_name(&d.name))
        .map(|d| d.id.clone())
}

/// Human-readable listing for `--list-devices`.
pub fn format_device_lists(lists: &DeviceLists) -> String {
    let mut s = String::new();
    s.push_str("Input devices:\n");
    if lists.inputs.is_empty() {
        s.push_str("  (none found)\n");
    }
    for d in &lists.inputs {
        let mark = if lists.default_input.as_deref() == Some(d.id.as_str()) { " (default)" } else { "" };
        s.push_str(&format!("  {}  {}{}\n", d.id, d.name, mark));
    }
    s.push_str("Output devices:\n");
    if lists.outputs.is_empty() {
        s.push_str("  (none found)\n");
    }
    for d in &lists.outputs {
        let mark = if lists.default_output.as_deref() == Some(d.id.as_str()) { " (default)" } else { "" };
        s.push_str(&format!("  {}  {}{}\n", d.id, d.name, mark));
    }
    let output_names: Vec<String> = lists.outputs.iter().map(|d| d.name.clone()).collect();
    if find_vb_cable_output(&output_names).is_none() {
        s.push_str(
            "Hint: for a virtual microphone, install VB-Audio Virtual Cable (https://vb-audio.com/Cable/).\n",
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(id: &str, name: &str) -> DeviceChoice {
        DeviceChoice { id: id.to_string(), name: name.to_string() }
    }

    #[test]
    fn resolve_id_prefers_request_then_default_then_first() {
        let devices = vec![choice("a", "A"), choice("b", "B"), choice("c", "C")];
        assert_eq!(resolve_id(Some("b"), &devices, Some("a")).as_deref(), Some("b"));
        assert_eq!(resolve_id(Some("gone"), &devices, Some("c")).as_deref(), Some("c"));
        assert_eq!(resolve_id(None, &devices, Some("gone")).as_deref(), Some("a"));
        assert_eq!(resolve_id(Some("gone"), &devices, None).as_deref(), Some("a"));
        assert_eq!(resolve_id(None, &[], Some("a")), None);
    }

    #[test]
    fn format_marks_defaults_and_prints_cable_hint_only_when_missing() {
        let mut lists = DeviceLists {
            inputs: vec![choice("in:1", "Microphone (USB)")],
            outputs: vec![
                choice("out:1", "Speakers (Realtek)"),
                choice("out:2", "CABLE Input (VB-Audio Virtual Cable)"),
            ],
            default_input: Some("in:1".into()),
            default_output: Some("out:1".into()),
        };
        let text = format_device_lists(&lists);
        assert!(text.contains("in:1  Microphone (USB) (default)"));
        assert!(text.contains("out:1  Speakers (Realtek) (default)"));
        assert!(text.contains("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!text.contains("Hint:"), "hint must not appear when CABLE Input exists");

        lists.outputs.truncate(1);
        let text2 = format_device_lists(&lists);
        assert!(text2.contains("Hint:"));
    }

    #[test]
    fn format_reports_when_no_devices_exist() {
        let text = format_device_lists(&DeviceLists::default());
        assert_eq!(text.matches("(none found)").count(), 2);
        assert!(text.contains("Hint:"));
    }

    #[test]
    fn preferred_microphone_skips_cable_endpoints() {
        let cable_first = DeviceLists {
            inputs: vec![
                choice("cable-out", "CABLE Output (VB-Audio Virtual Cable)"),
                choice("mic", "Internal Microphone (Conexant ISST Audio)"),
                choice("bt", "Headset (QCY T13 X)"),
            ],
            outputs: Vec::new(),
            default_input: Some("cable-out".into()),
            default_output: None,
        };
        assert_eq!(preferred_microphone(&cable_first).as_deref(), Some("mic"));

        let mut real_default = cable_first.clone();
        real_default.default_input = Some("bt".into());
        assert_eq!(preferred_microphone(&real_default).as_deref(), Some("bt"));

        let only_cable = DeviceLists {
            inputs: vec![choice("cable-out", "CABLE Output (VB-Audio Virtual Cable)")],
            outputs: Vec::new(),
            default_input: Some("cable-out".into()),
            default_output: None,
        };
        assert_eq!(preferred_microphone(&only_cable), None);
        assert!(is_cable_name("CABLE In 16ch (VB-Audio Virtual Cable)"));
        assert!(!is_cable_name("Internal Microphone"));
    }
}
