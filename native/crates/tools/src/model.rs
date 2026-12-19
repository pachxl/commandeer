//! Shared typed records for the calculator/Tools providers.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolSource {
    Calculator,
    Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToastLevel {
    Success,
}

/// Typed app/UI side effect emitted by a command action or step commit. The
/// host performs the actual clipboard/URL/toast operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ToolEffect {
    CopyToClipboard { text: String },
    OpenUrl { url: String },
    Toast { message: String, level: ToastLevel },
}

impl ToolEffect {
    pub fn copy_text(text: impl Into<String>) -> Self {
        Self::CopyToClipboard { text: text.into() }
    }

    pub fn open_url(url: impl Into<String>) -> Self {
        Self::OpenUrl { url: url.into() }
    }

    pub fn success_toast(message: impl Into<String>) -> Self {
        Self::Toast {
            message: message.into(),
            level: ToastLevel::Success,
        }
    }
}

/// Live preview record consumed by the palette input (`LivePreview` in
/// `src/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePreview {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sublabel: Option<String>,
    pub copy: String,
}

/// A calculator provider search result (typed replacement for inline
/// `Command` records).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSearchCommand {
    pub id: String,
    pub label: String,
    pub description: String,
    pub icon: String,
    pub source: ToolSource,
    pub keywords: Vec<String>,
    pub action: ToolEffect,
}

/// Root step metadata for the built-in Tools commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolStepSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub is_input_step: bool,
}

/// Static built-in Tools command metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolCommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub source: ToolSource,
    pub folder_name: Option<&'static str>,
    pub keywords: &'static [&'static str],
    pub step: ToolStepSpec,
}

/// Provider metadata (priority/order mirrors the reference providers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub priority: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStepResult {
    Done,
    Pop,
    Stay,
}

/// Result of committing an input step: navigation result plus typed effects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepCommit {
    pub result: ToolStepResult,
    pub effects: Vec<ToolEffect>,
}
