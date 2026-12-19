//! Volume provider (`src/providers/volume.ts`, Windows behavior).
//!
//! Windows-only volume mixer command, output-device sliders and mute toggle.
//! All audio traffic goes through `ProviderHost` requests; no Core Audio call
//! is made from this crate.

use commandeer_core::palette::{CommandSource, ItemPayload, PaletteItem};
use serde::{Deserialize, Serialize};

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, ProviderCommand, ProviderStep, ProviderStepResult, RootStepFactory,
};
use crate::util::js_round;

pub const VOLUME_MIXER_COMMAND_ID: &str = commandeer_core::palette::VOLUME_MIXER_COMMAND_ID;

/// Output device record matching `AudioDevice` in `src/lib/tauri.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

impl AudioDevice {
    pub fn new(id: impl Into<String>, name: impl Into<String>, is_default: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            is_default,
        }
    }
}

#[cfg(target_os = "windows")]
impl From<commandeer_windows::audio::AudioDevice> for AudioDevice {
    fn from(device: commandeer_windows::audio::AudioDevice) -> Self {
        Self {
            id: device.id,
            name: device.name,
            is_default: device.is_default,
        }
    }
}

/// Port of `volumeProvider.getCommands()` for the Windows target.
pub fn volume_commands() -> Vec<ProviderCommand> {
    let mut mixer = ProviderCommand::new(VOLUME_MIXER_COMMAND_ID, "Volume Mixer", "volume");
    mixer.description = Some("Adjust every app volume from one keyboard-first page".to_string());
    mixer.source = Some(CommandSource::System);
    mixer.folder_name = Some("System".to_string());
    mixer.keywords = ["volume", "audio", "sound", "mixer", "application", "app"]
        .into_iter()
        .map(str::to_string)
        .collect();
    mixer.action_label = Some("Open Mixer".to_string());
    mixer.root_step = Some(RootStepFactory::VolumeMixer);

    let mut set = ProviderCommand::new("volume:set", "Set Volume", "volume");
    set.description = Some("Adjust the volume of an output device".to_string());
    set.source = Some(CommandSource::System);
    set.folder_name = Some("System".to_string());
    set.keywords = ["volume", "audio", "sound", "loudness", "output device"]
        .into_iter()
        .map(str::to_string)
        .collect();
    set.root_step = Some(RootStepFactory::VolumeDevices);

    let mut mute = ProviderCommand::new("volume:mute-toggle", "Toggle Mute", "volume");
    mute.description = Some("Mute or unmute the system output".to_string());
    mute.source = Some(CommandSource::System);
    mute.folder_name = Some("System".to_string());
    mute.keywords = ["mute", "unmute", "silence", "audio", "sound"]
        .into_iter()
        .map(str::to_string)
        .collect();
    mute.no_close = true;
    mute.action = Some(CommandAction::ToggleMute { device: None });

    vec![mixer, set, mute]
}

pub fn device_item(device: &AudioDevice) -> PaletteItem {
    PaletteItem {
        id: format!("volume:device:{}", device.id).into(),
        label: device.name.clone(),
        sublabel: device.is_default.then(|| "Default output".to_string()),
        icon: "volume".to_string(),
        is_folder: true,
        action_label: Some("Adjust".to_string()),
        data: ItemPayload::AudioDevice {
            id: device.id.clone(),
            name: device.name.clone(),
            is_default: device.is_default,
        },
        ..PaletteItem::default()
    }
}

pub(crate) fn load_devices(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let devices = host.list_audio_devices()?;
    Ok(devices.iter().map(device_item).collect())
}

fn device_from_item(item: &PaletteItem) -> Option<AudioDevice> {
    match &item.data {
        ItemPayload::AudioDevice {
            id,
            name,
            is_default,
        } => Some(AudioDevice {
            id: id.clone(),
            name: name.clone(),
            is_default: *is_default,
        }),
        _ => None,
    }
}

pub(crate) fn select_device(
    item: &PaletteItem,
    _host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let device = device_from_item(item)
        .ok_or_else(|| "volume device item has no device payload".to_string())?;
    Ok(ProviderStepResult::Push(ProviderStep::volume_slider(
        device,
    )))
}

pub(crate) fn load_slider_value(
    device: &AudioDevice,
    host: &mut dyn ProviderHost,
) -> Result<f64, String> {
    let level = host.get_volume(Some(&device.id))?;
    Ok(js_round(level * 100.0) as f64)
}

pub(crate) fn change_slider_value(
    device: &AudioDevice,
    value: f64,
    host: &mut dyn ProviderHost,
) -> Result<(), String> {
    let clamped = value.clamp(0.0, 100.0);
    host.set_volume(clamped / 100.0, Some(&device.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, RootActivation, StepBehavior};
    use commandeer_core::palette::StepKind;

    #[test]
    fn volume_commands_match_reference_order_fields_and_gates() {
        let commands = volume_commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec!["volume:mixer", "volume:set", "volume:mute-toggle"]
        );
        let mixer = &commands[0];
        assert_eq!(mixer.label, "Volume Mixer");
        assert_eq!(
            mixer.description.as_deref(),
            Some("Adjust every app volume from one keyboard-first page")
        );
        assert_eq!(mixer.icon, "volume");
        assert_eq!(mixer.source, Some(CommandSource::System));
        assert_eq!(mixer.folder_name.as_deref(), Some("System"));
        assert_eq!(
            mixer.keywords,
            vec!["volume", "audio", "sound", "mixer", "application", "app"]
        );
        assert_eq!(mixer.action_label.as_deref(), Some("Open Mixer"));
        assert_eq!(mixer.root_step, Some(RootStepFactory::VolumeMixer));
        assert_eq!(mixer.action, None);

        let set = &commands[1];
        assert_eq!(set.label, "Set Volume");
        assert_eq!(
            set.description.as_deref(),
            Some("Adjust the volume of an output device")
        );
        assert_eq!(
            set.keywords,
            vec!["volume", "audio", "sound", "loudness", "output device"]
        );
        assert_eq!(set.action_label, None);
        assert_eq!(set.root_step, Some(RootStepFactory::VolumeDevices));

        let mute = &commands[2];
        assert_eq!(mute.label, "Toggle Mute");
        assert_eq!(
            mute.description.as_deref(),
            Some("Mute or unmute the system output")
        );
        assert_eq!(
            mute.keywords,
            vec!["mute", "unmute", "silence", "audio", "sound"]
        );
        assert!(mute.no_close);
        assert_eq!(
            mute.action,
            Some(CommandAction::ToggleMute { device: None })
        );

        let mut host = MemoryHost::new();
        assert_eq!(
            commands[2].activate(&mut host).unwrap(),
            ActivationOutcome::Stay
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::ToggleMute { device: None }]
        );
    }

    #[test]
    fn mixer_step_is_volume_mixer_surface_and_stays_on_select() {
        let step = RootStepFactory::VolumeMixer.build();
        assert_eq!(step.id, "volume:mixer");
        assert_eq!(step.label, "Volume Mixer");
        assert_eq!(step.placeholder, "Volume Mixer");
        assert_eq!(step.icon.as_deref(), Some("volume"));
        assert_eq!(step.kind, StepKind::VolumeMixer);
        assert_eq!(step.behavior, StepBehavior::VolumeMixer);
        assert!(!step.capabilities().has_load);
        let mut host = MemoryHost::new();
        assert_eq!(
            step.on_select(&PaletteItem::default(), &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(host.requests.is_empty());
    }

    #[test]
    fn devices_step_lists_devices_and_pushes_slider_with_live_volume() {
        let step = RootStepFactory::VolumeDevices.build();
        assert_eq!(step.id, "volume:devices");
        assert_eq!(step.label, "Set Volume");
        assert_eq!(step.placeholder, "Select an output device...");
        assert_eq!(step.icon, None);
        assert!(step.capabilities().has_load);

        let mut host = MemoryHost::new();
        host.audio_devices = vec![
            AudioDevice::new("default", "Speakers", true),
            AudioDevice::new("headset", "Headset", false),
        ];
        let items = step.load(&mut host).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_str(), "volume:device:default");
        assert_eq!(items[0].label, "Speakers");
        assert_eq!(items[0].sublabel.as_deref(), Some("Default output"));
        assert_eq!(items[0].icon, "volume");
        assert!(items[0].is_folder);
        assert_eq!(items[0].action_label.as_deref(), Some("Adjust"));
        assert_eq!(items[1].sublabel, None);

        let ProviderStepResult::Push(slider) = step.on_select(&items[0], &mut host).unwrap() else {
            panic!("expected device slider step");
        };
        assert_eq!(slider.id, "volume:slider:default");
        assert_eq!(slider.label, "Speakers");
        assert_eq!(slider.placeholder, "Volume — Speakers");
        assert_eq!(slider.icon.as_deref(), Some("volume"));
        assert!(slider.kind.is_slider_step());
        assert_eq!(
            slider.kind,
            StepKind::Slider(commandeer_core::palette::SliderSpec {
                min: Some(0.0),
                max: Some(100.0),
                step: Some(1.0),
                icon: Some("volume".to_string()),
            })
        );
        let capabilities = slider.capabilities();
        assert!(capabilities.has_load);
        assert!(capabilities.has_load_slider_value);
        assert!(capabilities.has_on_slider_change);
        assert_eq!(slider.load(&mut host).unwrap(), Vec::new());
        assert_eq!(
            slider
                .on_select(&PaletteItem::default(), &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );

        // Slider seed rounds level * 100.
        host.volumes.insert(Some("default".to_string()), 0.426);
        host.requests.clear();
        assert_eq!(slider.load_slider_value(&mut host).unwrap(), 43.0);
        assert_eq!(
            host.requests,
            vec![HostRequest::GetVolume {
                device: Some("default".to_string())
            }]
        );

        // Slider change clamps to 0..100 then writes level / 100.
        host.requests.clear();
        slider.on_slider_change(150.0, &mut host).unwrap();
        slider.on_slider_change(-10.0, &mut host).unwrap();
        slider.on_slider_change(37.0, &mut host).unwrap();
        assert_eq!(
            host.requests,
            vec![
                HostRequest::SetVolume {
                    level: 1.0,
                    device: Some("default".to_string())
                },
                HostRequest::SetVolume {
                    level: 0.0,
                    device: Some("default".to_string())
                },
                HostRequest::SetVolume {
                    level: 0.37,
                    device: Some("default".to_string())
                },
            ]
        );
    }

    #[test]
    fn root_activation_push_steps_match_factories() {
        let commands = volume_commands();
        assert_eq!(
            commands[0].activation(),
            RootActivation::PushStep(Box::new(ProviderStep::volume_mixer()))
        );
        let mut host = MemoryHost::new();
        let ActivationOutcome::Push(step) = commands[1].activate(&mut host).unwrap() else {
            panic!("expected devices step");
        };
        assert_eq!(step.id, "volume:devices");
    }
}
