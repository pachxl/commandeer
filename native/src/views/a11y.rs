//! Shared accessibility helpers. These only affect the AccessKit tree when
//! assistive technology is active; otherwise the strings/values are inert.

use gpui::{A11ySubtreeBuilder, Role, SharedString, accesskit, prelude::*};

/// The selected item exposed as the search input's active descendant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveDescendant {
    /// Stable key for the synthetic AccessKit node id.
    pub key: SharedString,
    pub role: Role,
    pub label: SharedString,
    pub description: Option<SharedString>,
    pub position: usize,
    pub size: usize,
    pub keyshortcuts: Option<SharedString>,
}

/// Mark the current a11y node as a polite live region.
///
/// GPUI does not expose an `aria_live` helper; its public synthetic-children
/// hook lets us set the AccessKit `Live` property on the node directly.
pub fn mark_polite_live(builder: &mut A11ySubtreeBuilder) {
    builder.parent_node().set_live(accesskit::Live::Polite);
}

pub fn polite_live_region(
    element: gpui::Stateful<gpui::Div>,
    a11y_active: bool,
) -> gpui::Stateful<gpui::Div> {
    if a11y_active {
        element.a11y_synthetic_children(mark_polite_live)
    } else {
        element
    }
}
