//! Windows system volume control and application session mixer.
//!
//! Windows: Core Audio API (`IAudioEndpointVolume`, per render endpoint)
//! backing per-device volume sliders and a mute toggle; `IAudioSessionManager2`
//! / `ISimpleAudioVolume` back the volume mixer.
//!
//! Endpoints are re-activated per call rather than cached: devices can appear
//! or vanish at any time (headphones plugged in, Bluetooth connects),
//! activation is cheap (~sub-ms), and it keeps the COM interface confined to
//! the thread that uses it. Callers should invoke these blocking functions from
//! a worker thread.

use serde::Serialize;

/// An active audio output (render) device.
#[derive(Debug, Clone, Serialize)]
pub struct AudioDevice {
    /// Opaque endpoint id, passable back as the `device` argument
    pub id: String,
    /// Friendly name, e.g. "Speakers (Realtek High Definition Audio)"
    pub name: String,
    pub is_default: bool,
}

/// One application audio session on the current default Windows output.
///
/// The id is the Core Audio session-instance identifier, not a process id:
/// applications can recreate sessions without restarting, and each visible row
/// must keep controlling the exact session that was listed.
#[derive(Debug, Clone, Serialize)]
pub struct AudioSession {
    pub id: String,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub active: bool,
    pub pid: u32,
    pub exe_path: Option<String>,
}

/// List the application sessions shown by the Windows volume mixer. Inactive
/// (for example paused) sessions remain visible until Core Audio expires them,
/// matching the system mixer rather than making rows disappear immediately.
pub fn list_audio_sessions() -> Result<Vec<AudioSession>, String> {
    win::list_sessions()
}

/// Set one Windows application session's volume. Sessions are resolved afresh
/// for every write because applications may replace them while the mixer is
/// open.
pub fn set_audio_session_volume(id: &str, level: f32) -> Result<(), String> {
    let level = level.clamp(0.0, 1.0);
    win::set_session_volume(id, level)
}

/// Atomically toggle one Windows application session's mute state.
pub fn toggle_audio_session_mute(id: &str) -> Result<bool, String> {
    win::toggle_session_mute(id)
}

/// List active output devices, default endpoint first.
pub fn list_audio_devices() -> Result<Vec<AudioDevice>, String> {
    win::list_devices()
}

/// Read the master volume of a device (`None` = default output) as a scalar
/// in `0.0..=1.0`.
pub fn get_volume(device: Option<&str>) -> Result<f32, String> {
    win::get_volume(device)
}

/// Set the master volume of a device (`None` = default output). `level` is a
/// scalar in `0.0..=1.0`; out-of-range values are clamped.
pub fn set_volume(level: f32, device: Option<&str>) -> Result<(), String> {
    let level = level.clamp(0.0, 1.0);
    win::set_volume(level, device)
}

/// Flip the mute state of a device (`None` = default output) in one
/// round-trip (read + write on the same endpoint, no get/set race) and return
/// the new state.
pub fn toggle_mute(device: Option<&str>) -> Result<bool, String> {
    win::toggle_mute(device)
}

mod win {
    use super::AudioDevice;
    use super::AudioSession;
    use std::collections::HashMap;
    use windows::core::{Interface, HSTRING, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, AudioSessionStateActive, AudioSessionStateExpired,
        IAudioSessionControl, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
        IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };

    /// COM is initialized per-call on the calling worker thread; re-init is
    /// harmless.
    fn enumerator() -> Result<IMMDeviceEnumerator, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())
        }
    }

    /// Resolve a device by endpoint id, or the default render endpoint.
    fn device(id: Option<&str>) -> Result<IMMDevice, String> {
        unsafe {
            let enumerator = enumerator()?;
            match id {
                Some(id) => enumerator
                    .GetDevice(&HSTRING::from(id))
                    .map_err(|e| e.to_string()),
                None => enumerator
                    .GetDefaultAudioEndpoint(eRender, eMultimedia)
                    .map_err(|e| e.to_string()),
            }
        }
    }

    fn endpoint(id: Option<&str>) -> Result<IAudioEndpointVolume, String> {
        unsafe {
            device(id)?
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| e.to_string())
        }
    }

    fn session_manager() -> Result<IAudioSessionManager2, String> {
        unsafe {
            device(None)?
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| e.to_string())
        }
    }

    /// Core Audio allocates session strings with CoTaskMemAlloc.
    fn take_com_string(value: PWSTR) -> String {
        unsafe {
            let text = value.to_string().unwrap_or_default();
            if !value.is_null() {
                CoTaskMemFree(Some(value.as_ptr() as *const _));
            }
            text
        }
    }

    fn session_instance_id(control: &IAudioSessionControl2) -> Result<String, String> {
        unsafe {
            control
                .GetSessionInstanceIdentifier()
                .map(take_com_string)
                .map_err(|e| e.to_string())
        }
    }

    fn find_session(id: &str) -> Result<(IAudioSessionControl, ISimpleAudioVolume), String> {
        unsafe {
            let sessions = session_manager()?
                .GetSessionEnumerator()
                .map_err(|e| e.to_string())?;
            let count = sessions.GetCount().map_err(|e| e.to_string())?;
            for index in 0..count {
                let Ok(control) = sessions.GetSession(index) else {
                    continue;
                };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if session_instance_id(&control2).as_deref() == Ok(id) {
                    let volume = control
                        .cast::<ISimpleAudioVolume>()
                        .map_err(|e| e.to_string())?;
                    return Ok((control, volume));
                }
            }
            Err("That application's audio session is no longer active".to_string())
        }
    }

    /// A device's endpoint id (GetId allocates; copy out and free).
    fn device_id(device: &IMMDevice) -> Result<String, String> {
        unsafe {
            let pw = device.GetId().map_err(|e| e.to_string())?;
            let id = pw.to_string().map_err(|e| e.to_string());
            CoTaskMemFree(Some(pw.as_ptr() as *const _));
            id
        }
    }

    pub fn list_devices() -> Result<Vec<AudioDevice>, String> {
        unsafe {
            let enumerator = enumerator()?;
            let default_id = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()
                .and_then(|d| device_id(&d).ok());

            let collection = enumerator
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                .map_err(|e| e.to_string())?;
            let count = collection.GetCount().map_err(|e| e.to_string())?;

            let mut devices = Vec::with_capacity(count as usize);
            for i in 0..count {
                let device = match collection.Item(i) {
                    Ok(d) => d,
                    Err(_) => continue, // device vanished mid-enumeration
                };
                let Ok(id) = device_id(&device) else { continue };
                let name = device
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                    .map(|v| v.to_string())
                    .unwrap_or_else(|_| id.clone());
                devices.push(AudioDevice {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    id,
                    name,
                });
            }
            // Default first, then alphabetical — the common case is adjusting
            // whatever is currently playing.
            devices.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.name.cmp(&b.name))
            });
            Ok(devices)
        }
    }

    pub fn list_sessions() -> Result<Vec<AudioSession>, String> {
        unsafe {
            let process_by_pid: HashMap<_, _> = crate::process::snapshot_processes()
                .into_iter()
                .map(|process| (process.pid, process))
                .collect();
            let enumerator = session_manager()?
                .GetSessionEnumerator()
                .map_err(|e| e.to_string())?;
            let count = enumerator.GetCount().map_err(|e| e.to_string())?;
            let mut result = Vec::with_capacity(count as usize);

            for index in 0..count {
                let Ok(control) = enumerator.GetSession(index) else {
                    continue;
                };
                let Ok(state) = control.GetState() else {
                    continue;
                };
                if state == AudioSessionStateExpired {
                    continue;
                }
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                    continue;
                };
                let Ok(id) = session_instance_id(&control2) else {
                    continue;
                };
                let pid = control2.GetProcessId().unwrap_or(0);
                let system_sounds = control2.IsSystemSoundsSession().0 == 0;
                let process = process_by_pid.get(&pid);
                let display_name = control
                    .GetDisplayName()
                    .map(take_com_string)
                    .unwrap_or_default();
                let process_name = process
                    .map(|process| process.name.trim_end_matches(".exe").to_string())
                    .filter(|name| !name.is_empty());
                let name = if system_sounds {
                    "System Sounds".to_string()
                } else {
                    process_name
                        .or_else(|| (!display_name.is_empty()).then_some(display_name))
                        .unwrap_or_else(|| format!("Audio session {pid}"))
                };

                result.push(AudioSession {
                    id,
                    name,
                    volume: volume.GetMasterVolume().unwrap_or(0.0).clamp(0.0, 1.0),
                    muted: volume
                        .GetMute()
                        .map(|value| value.as_bool())
                        .unwrap_or(false),
                    active: state == AudioSessionStateActive,
                    pid,
                    exe_path: process.and_then(|process| process.exe_path.clone()),
                });
            }

            result.sort_by(|a, b| {
                b.active
                    .cmp(&a.active)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.id.cmp(&b.id))
            });
            Ok(result)
        }
    }

    pub fn set_session_volume(id: &str, level: f32) -> Result<(), String> {
        let (_, volume) = find_session(id)?;
        unsafe {
            volume
                .SetMasterVolume(level.clamp(0.0, 1.0), std::ptr::null())
                .map_err(|e| e.to_string())
        }
    }

    pub fn toggle_session_mute(id: &str) -> Result<bool, String> {
        let (_, volume) = find_session(id)?;
        unsafe {
            let muted = volume.GetMute().map_err(|e| e.to_string())?.as_bool();
            volume
                .SetMute(!muted, std::ptr::null())
                .map_err(|e| e.to_string())?;
            Ok(!muted)
        }
    }

    pub fn get_volume(id: Option<&str>) -> Result<f32, String> {
        unsafe {
            endpoint(id)?
                .GetMasterVolumeLevelScalar()
                .map_err(|e| e.to_string())
        }
    }

    pub fn set_volume(level: f32, id: Option<&str>) -> Result<(), String> {
        unsafe {
            endpoint(id)?
                .SetMasterVolumeLevelScalar(level, std::ptr::null())
                .map_err(|e| e.to_string())
        }
    }

    pub fn toggle_mute(id: Option<&str>) -> Result<bool, String> {
        unsafe {
            let ep = endpoint(id)?;
            let muted = ep.GetMute().map_err(|e| e.to_string())?.as_bool();
            ep.SetMute(!muted, std::ptr::null())
                .map_err(|e| e.to_string())?;
            Ok(!muted)
        }
    }

    #[cfg(test)]
    mod tests {
        // Exercises the real Core Audio path (COM init, enumeration, endpoint
        // activation, get + set). Writing back the level just read changes
        // nothing audible.
        #[test]
        fn smoke_devices_and_volume_roundtrip() {
            let devices = super::list_devices().expect("list_devices");
            if devices.is_empty() {
                // Headless environments (CI runners) have no audio endpoints;
                // enumeration succeeding is all that can be exercised there.
                eprintln!("skipping volume roundtrip: no active output devices");
                return;
            }
            assert!(devices[0].is_default);

            for d in &devices {
                let level = super::get_volume(Some(&d.id)).expect("get_volume");
                assert!((0.0..=1.0).contains(&level), "{}: {level}", d.name);
                super::set_volume(level, Some(&d.id)).expect("set_volume");
            }

            let default_level = super::get_volume(None).expect("default get_volume");
            assert!((0.0..=1.0).contains(&default_level));
        }

        #[test]
        fn smoke_audio_sessions_roundtrip() {
            let sessions = super::list_sessions().expect("list_sessions");
            for session in sessions {
                assert!((0.0..=1.0).contains(&session.volume));
                super::set_session_volume(&session.id, session.volume).expect("set_session_volume");
            }
        }
    }
}
