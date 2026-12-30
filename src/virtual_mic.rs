//! VB-Audio Virtual Cable detection and browser helper.

pub const VB_CABLE_URL: &str = "https://vb-audio.com/Cable/";

/// True for playback endpoints named like `CABLE Input (VB-Audio Virtual Cable)`.
pub fn is_vb_cable_input(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    (n.contains("cable input") || n.contains("cable-a input"))
        && (n.contains("vb-audio") || n.contains("vb audio") || n.contains("virtual cable"))
}

pub fn find_vb_cable_output(names: &[String]) -> Option<usize> {
    names.iter().position(|n| is_vb_cable_input(n))
}

/// Opens a URL in the default browser (Windows only).
pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("failed to open browser: {e}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = url;
        Err("opening the browser is only supported on Windows".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_vb_cable_playback_endpoints_only() {
        assert!(is_vb_cable_input("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_vb_cable_input("CABLE-A Input (VB-Audio Cable A)"));
        assert!(!is_vb_cable_input("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(!is_vb_cable_input("Speakers (Realtek(R) Audio)"));
        assert!(!is_vb_cable_input("CABLE Input"));
    }

    #[test]
    fn finds_the_first_cable_output_in_device_names() {
        let names = vec![
            "Speakers (Realtek(R) Audio)".to_string(),
            "CABLE Input (VB-Audio Virtual Cable)".to_string(),
            "CABLE Input (VB-Audio Virtual Cable) 2".to_string(),
        ];
        assert_eq!(find_vb_cable_output(&names), Some(1));
        assert_eq!(find_vb_cable_output(&names[..1]), None);
    }
}
