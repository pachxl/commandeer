//! Screenshot provider (`src/providers/screenshot.ts`).

use commandeer_core::palette::CommandSource;

use crate::model::{CommandAction, ProviderCommand};

/// Port of `screenshotCommand`.
pub fn screenshot_command() -> ProviderCommand {
    let mut command = ProviderCommand::new("builtin:screenshot", "Take Screenshot", "camera");
    command.description =
        Some("Select a region — copied to clipboard and saved to Pictures/Screenshots".to_string());
    command.source = Some(CommandSource::Builtin);
    command.folder_name = Some("Tools".to_string());
    command.keywords = ["screenshot", "snip", "capture", "screen", "region", "grab"]
        .into_iter()
        .map(str::to_string)
        .collect();
    command.action = Some(CommandAction::StartScreenshot { delay_ms: None });
    command
}

/// `screenshotProvider.getCommands()`.
pub fn screenshot_commands() -> Vec<ProviderCommand> {
    vec![screenshot_command()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::ActivationOutcome;

    #[test]
    fn screenshot_command_matches_reference_and_requests_capture() {
        let command = screenshot_command();
        assert_eq!(command.id, "builtin:screenshot");
        assert_eq!(command.label, "Take Screenshot");
        assert_eq!(
            command.description.as_deref(),
            Some("Select a region — copied to clipboard and saved to Pictures/Screenshots")
        );
        assert_eq!(command.icon, "camera");
        assert_eq!(command.source, Some(CommandSource::Builtin));
        assert_eq!(command.folder_name.as_deref(), Some("Tools"));
        assert_eq!(
            command.keywords,
            vec!["screenshot", "snip", "capture", "screen", "region", "grab"]
        );
        assert_eq!(command.action_label, None);
        assert_eq!(
            command.action,
            Some(CommandAction::StartScreenshot { delay_ms: None })
        );

        let mut host = MemoryHost::new();
        assert_eq!(
            command.activate(&mut host).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::StartScreenshot { delay_ms: None }]
        );
    }
}
