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

/// True for capture endpoints named like `CABLE Output (VB-Audio Virtual Cable)`.
pub fn is_vb_cable_capture(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    (n.contains("cable output") || n.contains("cable-a output"))
        && (n.contains("vb-audio") || n.contains("vb audio") || n.contains("virtual cable"))
}

pub fn find_vb_cable_capture(names: &[String]) -> Option<usize> {
    names.iter().position(|n| is_vb_cable_capture(n))
}

/// Set the Windows default recording (capture) endpoint for the console,
/// multimedia and communications roles via the `IPolicyConfig` COM interface.
/// Apps using the default microphone then record the processed voice coming
/// from the virtual cable. Windows only.
#[cfg(windows)]
pub fn set_default_recording_device(endpoint_id: &str) -> Result<(), String> {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStrExt;

    // GUID layout matches the COM memory representation.
    #[repr(C)]
    struct Guid {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
    }
    // CPolicyConfigClient {870af99c-171d-4f9e-af0d-e63df40c2bc9}
    const CLSID_POLICY_CONFIG_CLIENT: Guid = Guid {
        d1: 0x870a_f99c,
        d2: 0x171d,
        d3: 0x4f9e,
        d4: [0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9],
    };
    // IPolicyConfig {f8679f50-850a-41cf-9c72-430f290290c8}
    const IID_IPOLICY_CONFIG: Guid = Guid {
        d1: 0xf867_9f50,
        d2: 0x850a,
        d3: 0x41cf,
        d4: [0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8],
    };

    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type SetDefaultEndpointFn =
        unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;

    // IUnknown occupies the first three slots; SetDefaultEndpoint follows ten
    // other IPolicyConfig methods (GetMixFormat .. SetPropertyValue).
    #[repr(C)]
    struct PolicyConfigVtbl {
        _query_interface: usize,
        _add_ref: usize,
        release: ReleaseFn,
        _before_set_default: [usize; 10],
        set_default_endpoint: SetDefaultEndpointFn,
    }
    #[repr(C)]
    struct PolicyConfig {
        vtbl: *const PolicyConfigVtbl,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            outer: *mut c_void,
            clsctx: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    const COINIT_MULTITHREADED: u32 = 0;
    const RPC_E_CHANGED_MODE: u32 = 0x8001_0106; // COM already initialized in this thread
    const CLSCTX_ALL: u32 = 0x17;
    const E_ROLE_CONSOLE: i32 = 0;
    const E_ROLE_MULTIMEDIA: i32 = 1;
    const E_ROLE_COMMUNICATIONS: i32 = 2;

    fn run(endpoint_id: &str) -> Result<(), String> {
        // cpal stringifies WASAPI ids as "wasapi:{0.0.1.00000000}.{guid}", but
        // SetDefaultEndpoint expects the raw IMMDevice::GetId form "{...}.{...}".
        let endpoint_id = match endpoint_id.find(':') {
            Some(pos) if endpoint_id[pos + 1..].starts_with('{') => &endpoint_id[pos + 1..],
            _ => endpoint_id,
        };
        unsafe {
            let mut obj: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_POLICY_CONFIG_CLIENT,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_IPOLICY_CONFIG,
                &mut obj,
            );
            if hr < 0 {
                return Err(format!(
                    "CoCreateInstance(CPolicyConfigClient) failed: HRESULT 0x{hr:08X}"
                ));
            }
            if obj.is_null() {
                return Err("CoCreateInstance(CPolicyConfigClient) returned null".to_string());
            }

            let wide: Vec<u16> = OsString::from(endpoint_id)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut first_err: Option<String> = None;
            for role in [E_ROLE_CONSOLE, E_ROLE_MULTIMEDIA, E_ROLE_COMMUNICATIONS] {
                let vtbl = (*(obj as *const PolicyConfig)).vtbl;
                let hr = ((*vtbl).set_default_endpoint)(obj, wide.as_ptr(), role);
                if hr < 0 && first_err.is_none() {
                    first_err = Some(format!(
                        "IPolicyConfig::SetDefaultEndpoint(role={role}) failed: HRESULT 0x{hr:08X}"
                    ));
                }
            }
            let vtbl = (*(obj as *const PolicyConfig)).vtbl;
            ((*vtbl).release)(obj);

            match first_err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
    }

    unsafe {
        let hr = CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED);
        let initialized = hr >= 0;
        if !initialized && (hr as u32) != RPC_E_CHANGED_MODE {
            return Err(format!("CoInitializeEx failed: HRESULT 0x{hr:08X}"));
        }
        let result = run(endpoint_id);
        if initialized {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn set_default_recording_device(_endpoint_id: &str) -> Result<(), String> {
    Err("setting the default recording device is only supported on Windows".to_string())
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

    #[test]
    fn detects_vb_cable_capture_endpoints_only() {
        assert!(is_vb_cable_capture("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(is_vb_cable_capture("CABLE-A Output (VB-Audio Cable A)"));
        assert!(!is_vb_cable_capture("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!is_vb_cable_capture("Internal Microphone (Conexant ISST Audio)"));
        let names = vec![
            "Internal Microphone".to_string(),
            "CABLE Output (VB-Audio Virtual Cable)".to_string(),
        ];
        assert_eq!(find_vb_cable_capture(&names), Some(1));
        assert_eq!(find_vb_cable_capture(&names[..1]), None);
    }
}
