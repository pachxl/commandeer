//! Per-user/session single-instance acquisition and authenticated local
//! second-launch forwarding.
//!
//! The primary instance holds a session-local named mutex whose name includes
//! the profile identity and a hash of the current Windows user SID plus logon
//! session. The mutex and the local named-pipe listener both carry an explicit
//! DACL granting access only to the current user SID, the pipe rejects remote
//! clients, and the server additionally verifies the connecting client
//! process's user SID and session before accepting a frame.
//!
//! Forwarded messages are bounded typed [`ActivationIntent`] frames. A normal
//! second launch forwards [`ActivationIntent::TogglePalette`]; a launch with a
//! `commandeer:` URL forwards only that deep-link route. No arbitrary payload,
//! hotkey, executable path or command execution crosses the boundary.

use async_channel::Receiver;

use crate::deep_link::{DeepLinkError, activation_from_launch_args};
use crate::identity::{IdentityError, ProfileIdentity};
use crate::intent::{ActivationIntent, IntentError};

mod wire;

#[cfg(target_os = "windows")]
mod windows;

pub use wire::{
    IPC_HEADER_BYTES, IPC_MAGIC, MAX_IPC_FRAME_BYTES, MAX_IPC_PAYLOAD_BYTES, WireError,
};

/// Typed failures from single-instance acquisition or forwarding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceError {
    Identity(IdentityError),
    InvalidFrame(WireError),
    NoPrimaryInstance,
    PrimaryStarting,
    Rejected,
    TimedOut { operation: &'static str },
    ConnectionClosed { operation: &'static str },
    Os { operation: &'static str, code: u32 },
    InvalidData { operation: &'static str },
    Thread { message: String },
}

impl std::fmt::Display for InstanceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Identity(error) => write!(formatter, "profile identity error: {error}"),
            Self::InvalidFrame(error) => write!(formatter, "invalid forwarded activation: {error}"),
            Self::NoPrimaryInstance => {
                write!(formatter, "no primary Commandeer instance is running")
            }
            Self::PrimaryStarting => {
                write!(formatter, "the primary Commandeer instance is starting")
            }
            Self::Rejected => write!(
                formatter,
                "primary Commandeer instance rejected the activation"
            ),
            Self::TimedOut { operation } => {
                write!(formatter, "single-instance {operation} timed out")
            }
            Self::ConnectionClosed { operation } => {
                write!(
                    formatter,
                    "single-instance connection closed during {operation}"
                )
            }
            Self::Os { operation, code } => {
                write!(
                    formatter,
                    "Windows {operation} failed with error code {code}"
                )
            }
            Self::InvalidData { operation } => {
                write!(formatter, "invalid data returned by Windows {operation}")
            }
            Self::Thread { message } => {
                write!(
                    formatter,
                    "could not start the single-instance listener: {message}"
                )
            }
        }
    }
}

impl std::error::Error for InstanceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Identity(error) => Some(error),
            Self::InvalidFrame(error) => Some(error),
            _ => None,
        }
    }
}

impl From<IdentityError> for InstanceError {
    fn from(error: IdentityError) -> Self {
        Self::Identity(error)
    }
}

impl From<IntentError> for InstanceError {
    fn from(error: IntentError) -> Self {
        Self::InvalidFrame(WireError::InvalidIntent(error))
    }
}

/// Result of acquiring the per-profile/per-user lock.
pub enum InstanceHandle {
    Primary(PrimaryInstance),
    Secondary(SecondaryInstance),
}

/// The primary resident instance. Dropping it signals the listener thread,
/// joins it and releases the primary lock.
pub struct PrimaryInstance {
    backend: windows::Backend,
}

impl PrimaryInstance {
    /// Accept launch intents after the UI and activation handlers are installed.
    pub fn mark_ready(&self) {
        self.backend.mark_ready();
    }

    pub fn identity(&self) -> &ProfileIdentity {
        self.backend.identity()
    }

    /// Named pipe path for diagnostics only; not a secret.
    pub fn pipe_name(&self) -> &str {
        self.backend.pipe_name()
    }

    /// Non-blocking poll for the next forwarded activation intent.
    pub fn try_recv(&self) -> Option<ActivationIntent> {
        self.backend.try_recv()
    }

    /// Drain all currently queued forwarded activation intents in arrival
    /// order.
    pub fn drain(&self) -> Vec<ActivationIntent> {
        self.backend.drain()
    }

    /// Access the receiving end of the forwarding queue.
    pub fn receiver(&self) -> &Receiver<ActivationIntent> {
        self.backend.receiver()
    }
}

/// The secondary launch helper. It forwards one typed activation after the
/// primary launch has already exited or while it is running.
pub struct SecondaryInstance {
    forwarder: windows::Forwarder,
}

impl SecondaryInstance {
    pub fn identity(&self) -> &ProfileIdentity {
        self.forwarder.identity()
    }

    pub fn pipe_name(&self) -> &str {
        self.forwarder.pipe_name()
    }

    /// Forward exactly one typed activation and wait for the primary's
    /// authenticated acknowledgement. No automatic retry occurs after the
    /// request frame starts transmitting, so one call delivers at most once.
    pub fn forward(&self, intent: &ActivationIntent) -> Result<(), InstanceError> {
        self.forwarder.forward(intent)
    }
}

/// Acquire the primary lock for `identity`, or return a secondary forwarder
/// if another primary already holds it.
#[cfg(target_os = "windows")]
pub fn acquire(identity: &ProfileIdentity) -> Result<InstanceHandle, InstanceError> {
    acquire_with_readiness(identity, true)
}

fn acquire_with_readiness(
    identity: &ProfileIdentity,
    ready: bool,
) -> Result<InstanceHandle, InstanceError> {
    match windows::acquire(identity, ready)? {
        windows::AcquireOutcome::Primary(backend) => {
            Ok(InstanceHandle::Primary(PrimaryInstance { backend }))
        }
        windows::AcquireOutcome::Secondary(forwarder) => {
            Ok(InstanceHandle::Secondary(SecondaryInstance { forwarder }))
        }
    }
}

/// Outcome of [`acquire_for_launch`].
pub enum LaunchOutcome {
    /// This process is primary; the returned `initial_intent` came from its own
    /// launch arguments and should be queued as the first resident intent.
    Primary {
        instance: PrimaryInstance,
        initial_intent: ActivationIntent,
    },
    /// Another primary exists; the launch activation was forwarded once.
    Forwarded { intent: ActivationIntent },
}

#[derive(Debug)]
pub enum LaunchError {
    DeepLink(DeepLinkError),
    Instance(InstanceError),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DeepLink(error) => error.fmt(formatter),
            Self::Instance(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DeepLink(error) => Some(error),
            Self::Instance(error) => Some(error),
        }
    }
}

impl From<DeepLinkError> for LaunchError {
    fn from(error: DeepLinkError) -> Self {
        Self::DeepLink(error)
    }
}

impl From<InstanceError> for LaunchError {
    fn from(error: InstanceError) -> Self {
        Self::Instance(error)
    }
}

/// Parse launch arguments, acquire the primary lock, and forward the resulting
/// activation to an existing primary if this is a second launch.
///
/// Retry before writing when the pipe has vanished, or after the primary
/// explicitly reports that it did not queue the request during startup.
pub fn acquire_for_launch<I, S>(
    identity: &ProfileIdentity,
    args: I,
) -> Result<LaunchOutcome, LaunchError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let intent = activation_from_launch_args(args)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        match acquire_with_readiness(identity, false)? {
            InstanceHandle::Primary(instance) => {
                return Ok(LaunchOutcome::Primary {
                    instance,
                    initial_intent: intent,
                });
            }
            InstanceHandle::Secondary(secondary) => match secondary.forward(&intent) {
                Ok(()) => return Ok(LaunchOutcome::Forwarded { intent }),
                Err(InstanceError::NoPrimaryInstance | InstanceError::PrimaryStarting)
                    if std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(error) => return Err(LaunchError::Instance(error)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn test_identity() -> ProfileIdentity {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        ProfileIdentity::isolated(format!("test-{}-{id}", std::process::id())).unwrap()
    }

    fn wait_for_activation(primary: &PrimaryInstance) -> ActivationIntent {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(intent) = primary.try_recv() {
                return intent;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for forwarded activation"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn startup_defers_acknowledgement_without_queuing_twice() {
        let identity = test_identity();
        let InstanceHandle::Primary(primary) = acquire_with_readiness(&identity, false).unwrap()
        else {
            panic!("expected a fresh primary instance")
        };
        let InstanceHandle::Secondary(secondary) = acquire(&identity).unwrap() else {
            panic!("expected a secondary instance")
        };
        let intent = ActivationIntent::OpenPalette;
        assert_eq!(
            secondary.forward(&intent),
            Err(InstanceError::PrimaryStarting)
        );
        assert_eq!(primary.try_recv(), None);
        primary.mark_ready();
        secondary.forward(&intent).unwrap();
        assert_eq!(wait_for_activation(&primary), intent);
        assert!(primary.drain().is_empty());
    }

    #[test]
    fn second_acquire_is_secondary_and_forwards_once() {
        let identity = test_identity();
        let primary = match acquire(&identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("first acquire must be primary"),
        };
        let secondary = match acquire(&identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("second acquire must be secondary"),
        };
        assert_eq!(primary.identity(), &identity);
        assert_eq!(secondary.identity(), &identity);
        assert_eq!(primary.pipe_name(), secondary.pipe_name());

        let intent = ActivationIntent::NavigateCommand {
            command_id: "settings:open".to_owned(),
        };
        secondary.forward(&intent).unwrap();
        assert_eq!(wait_for_activation(&primary), intent);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            primary.try_recv().is_none(),
            "intent must be forwarded once"
        );
    }

    #[test]
    fn normal_launch_without_url_forwards_toggle_intent() {
        let identity = test_identity();
        let primary = match acquire(&identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("first acquire must be primary"),
        };
        let secondary = match acquire(&identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("second acquire must be secondary"),
        };
        let intent = activation_from_launch_args(["commandeer.exe", "--ignored"]).unwrap();
        assert_eq!(intent, ActivationIntent::TogglePalette);
        secondary.forward(&intent).unwrap();
        assert_eq!(
            wait_for_activation(&primary),
            ActivationIntent::TogglePalette
        );
    }

    #[test]
    fn escaped_command_ids_and_all_intents_survive_ipc() {
        let identity = test_identity();
        let primary = match acquire(&identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("first acquire must be primary"),
        };
        let secondary = match acquire(&identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("second acquire must be secondary"),
        };
        let routes = [
            "commandeer://command/settings%3Aopen",
            "commandeer://run/system%3Ashutdown/",
            "commandeer://command/a%2Fb%20c",
            "commandeer://open",
            "commandeer://screenshot",
            "commandeer://unknown",
        ];
        for route in routes {
            let intent = activation_from_launch_args(["commandeer.exe", route]).unwrap();
            secondary.forward(&intent).unwrap();
            assert_eq!(wait_for_activation(&primary), intent, "route={route}");
        }
    }

    #[test]
    fn different_profiles_and_scopes_do_not_collide() {
        let first_identity = test_identity();
        let second_identity = test_identity();
        let first = match acquire(&first_identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("different identity must be independent"),
        };
        let second = match acquire(&second_identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("different identity must be independent"),
        };
        let first_secondary = match acquire(&first_identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("same identity should see primary"),
        };
        first_secondary
            .forward(&ActivationIntent::OpenPalette)
            .unwrap();
        assert_eq!(wait_for_activation(&first), ActivationIntent::OpenPalette);
        std::thread::sleep(Duration::from_millis(30));
        assert!(second.try_recv().is_none());
    }

    #[test]
    fn drop_releases_lock_and_stops_listener_promptly() {
        let identity = test_identity();
        let primary = match acquire(&identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("first acquire must be primary"),
        };
        let secondary = match acquire(&identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("second acquire must be secondary"),
        };
        let started = std::time::Instant::now();
        drop(primary);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "dropping primary listener should not hang"
        );
        assert_eq!(
            secondary.forward(&ActivationIntent::OpenPalette),
            Err(InstanceError::NoPrimaryInstance)
        );

        // The same identity can become primary again after release.
        let reacquired = match acquire(&identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("lock should be released on drop"),
        };
        let secondary_again = match acquire(&identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("reacquired primary should hold lock"),
        };
        secondary_again
            .forward(&ActivationIntent::StartScreenshot)
            .unwrap();
        assert_eq!(
            wait_for_activation(&reacquired),
            ActivationIntent::StartScreenshot
        );
    }

    #[test]
    fn invalid_intent_is_rejected_before_any_ipc() {
        let identity = test_identity();
        let primary = match acquire(&identity).unwrap() {
            InstanceHandle::Primary(primary) => primary,
            InstanceHandle::Secondary(_) => panic!("first acquire must be primary"),
        };
        let secondary = match acquire(&identity).unwrap() {
            InstanceHandle::Secondary(secondary) => secondary,
            InstanceHandle::Primary(_) => panic!("second acquire must be secondary"),
        };
        let oversized = ActivationIntent::NavigateCommand {
            command_id: "a".repeat(crate::intent::MAX_COMMAND_ID_BYTES + 1),
        };
        assert!(matches!(
            secondary.forward(&oversized),
            Err(InstanceError::InvalidFrame(WireError::InvalidIntent(
                IntentError::CommandIdTooLong { .. }
            )))
        ));
        assert!(primary.try_recv().is_none());
    }

    #[test]
    fn acquire_for_launch_handles_primary_then_forwarded_second_launch() {
        let identity = test_identity();
        let (primary, initial_intent) = match acquire_for_launch(
            &identity,
            ["commandeer.exe", "commandeer://command/settings%3Aopen"],
        )
        .unwrap()
        {
            LaunchOutcome::Primary {
                instance,
                initial_intent,
            } => (instance, initial_intent),
            LaunchOutcome::Forwarded { .. } => panic!("first launch must become primary"),
        };
        assert_eq!(
            initial_intent,
            ActivationIntent::NavigateCommand {
                command_id: "settings:open".to_owned()
            }
        );

        primary.mark_ready();
        let second = acquire_for_launch(&identity, ["commandeer.exe"]).unwrap();
        assert!(matches!(
            second,
            LaunchOutcome::Forwarded {
                intent: ActivationIntent::TogglePalette
            }
        ));
        assert_eq!(
            wait_for_activation(&primary),
            ActivationIntent::TogglePalette
        );

        let third =
            acquire_for_launch(&identity, ["commandeer.exe", "commandeer://screenshot"]).unwrap();
        assert!(matches!(
            third,
            LaunchOutcome::Forwarded {
                intent: ActivationIntent::StartScreenshot
            }
        ));
        assert_eq!(
            wait_for_activation(&primary),
            ActivationIntent::StartScreenshot
        );
    }

    #[test]
    fn acquire_for_launch_rejects_overlong_deep_link_without_locking() {
        let identity = test_identity();
        let too_long = format!(
            "commandeer://command/{}",
            "a".repeat(crate::intent::MAX_DEEP_LINK_BYTES)
        );
        let result = acquire_for_launch(&identity, ["commandeer.exe", &too_long]);
        assert!(matches!(
            result,
            Err(LaunchError::DeepLink(DeepLinkError::UrlTooLong { .. }))
        ));
        // No lock was acquired by the rejected launch.
        assert!(matches!(
            acquire(&identity).unwrap(),
            InstanceHandle::Primary(_)
        ));
    }
}
