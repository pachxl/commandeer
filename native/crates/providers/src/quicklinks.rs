//! Quick Links provider: stable ids, URL templates, input steps and CRUD.
//!
//! Ported from `src/providers/quicklinks.ts` at reference commit `91a4244`.
//! URL template expansion uses the shared `encodeURIComponent`-compatible
//! helper from `commandeer-core`; no URL or store is touched directly.

use commandeer_core::palette::{
    CommandSource, ConfirmOptions, ItemPayload, PaletteItem, encode_uri_component,
};
use commandeer_core::ranking::js_trim;
use commandeer_services::Quicklink;

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, CommandData, ProviderCommand, ProviderStep, ProviderStepResult, RootStepFactory,
    ToastTone,
};
use crate::util::item_string;

pub const QUICKLINK_QUERY_PLACEHOLDER: &str = "{query}";

pub fn quicklink_has_template(url: &str) -> bool {
    url.contains(QUICKLINK_QUERY_PLACEHOLDER)
}

/// Port of `quicklink.url.replace('{query}', encodeURIComponent(trimmed))`.
/// String-pattern `String.prototype.replace` only replaces the first match.
pub fn expand_quicklink_template(url: &str, query: &str) -> String {
    let encoded = encode_uri_component(js_trim(query));
    url.replacen(QUICKLINK_QUERY_PLACEHOLDER, &encoded, 1)
}

fn quicklink_command(quicklink: &Quicklink) -> ProviderCommand {
    let has_placeholder = quicklink_has_template(&quicklink.url);
    let mut command = ProviderCommand::new(
        format!("quicklink:{}", quicklink.id),
        quicklink.name.clone(),
        quicklink
            .icon
            .clone()
            .unwrap_or_else(|| "quicklink".to_string()),
    );
    command.description = Some(quicklink.url.clone());
    command.source = Some(CommandSource::Quicklink);
    command.folder_name = Some("Quick Links".to_string());
    command.keywords = vec![quicklink.name.clone(), quicklink.url.clone()];
    command.data = CommandData::Quicklink(quicklink.clone());
    if has_placeholder {
        command.action_label = Some("Search".to_string());
        command.root_step = Some(RootStepFactory::QuicklinkInput {
            quicklink: Box::new(quicklink.clone()),
        });
    } else {
        command.action_label = Some("Open".to_string());
        command.action = Some(CommandAction::OpenUrl {
            url: quicklink.url.clone(),
        });
    }
    command
}

/// Port of `loadQuicklinkCommands`: add, optional remove, then stored links in
/// order with stable `quicklink:{id}` ids.
pub fn quicklink_commands(quicklinks: &[Quicklink]) -> Vec<ProviderCommand> {
    let mut commands = Vec::new();

    let mut add = ProviderCommand::new("quicklink:add", "Add Quick Link", "plus");
    add.description = Some("Save a URL or templated search".to_string());
    add.folder_name = Some("Quick Links".to_string());
    add.keywords = vec![
        "quicklink".to_string(),
        "bookmark".to_string(),
        "url".to_string(),
        "add".to_string(),
    ];
    add.action_label = Some("Add Quick Link".to_string());
    add.root_step = Some(RootStepFactory::QuicklinkAddName);
    commands.push(add);

    if !quicklinks.is_empty() {
        let mut remove = ProviderCommand::new("quicklink:remove", "Remove Quick Link", "trash");
        remove.description = Some("Delete a saved quick link".to_string());
        remove.folder_name = Some("Quick Links".to_string());
        remove.keywords = vec![
            "quicklink".to_string(),
            "remove".to_string(),
            "delete".to_string(),
        ];
        remove.action_label = Some("Open".to_string());
        remove.root_step = Some(RootStepFactory::QuicklinkRemove);
        commands.push(remove);
    }

    commands.extend(quicklinks.iter().map(quicklink_command));
    commands
}

pub(crate) fn commit_quicklink_input(
    quicklink: &Quicklink,
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return Ok(ProviderStepResult::Pop);
    }
    let url = expand_quicklink_template(&quicklink.url, trimmed);
    host.open_url(&url)?;
    Ok(ProviderStepResult::Done)
}

pub(crate) fn commit_quicklink_add_name(query: &str) -> Result<ProviderStepResult, String> {
    let name = js_trim(query);
    if name.is_empty() {
        return Ok(ProviderStepResult::Stay);
    }
    Ok(ProviderStepResult::Replace(
        ProviderStep::quicklink_add_url(name.to_string()),
    ))
}

pub(crate) fn commit_quicklink_add_url(
    name: &str,
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let url = js_trim(query);
    if url.is_empty() {
        return Ok(ProviderStepResult::Stay);
    }
    let mut all = host.read_quicklinks()?;
    let id = host.new_id()?;
    let next = Quicklink {
        id,
        name: name.to_string(),
        url: url.to_string(),
        icon: None,
    };
    all.push(next);
    host.write_quicklinks(all)?;
    host.refresh_commands();
    host.toast("Quick link saved", ToastTone::Success);
    Ok(ProviderStepResult::Pop)
}

pub(crate) fn load_quicklink_remove(
    host: &mut dyn ProviderHost,
) -> Result<Vec<PaletteItem>, String> {
    let quicklinks = host.read_quicklinks()?;
    Ok(quicklinks
        .into_iter()
        .map(|quicklink| PaletteItem {
            id: format!("quicklink:remove:{}", quicklink.id).into(),
            label: quicklink.name.clone(),
            sublabel: Some(quicklink.url.clone()),
            icon: quicklink
                .icon
                .clone()
                .unwrap_or_else(|| "quicklink".to_string()),
            data: ItemPayload::Text(quicklink.id),
            action_label: Some("Remove Quick Link".to_string()),
            ..PaletteItem::default()
        })
        .collect())
}

pub(crate) fn select_quicklink_remove(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let quicklink_id = item_string(item).map(str::to_owned).or_else(|| {
        item.id
            .as_str()
            .strip_prefix("quicklink:remove:")
            .map(str::to_owned)
    });
    let Some(quicklink_id) = quicklink_id else {
        return Ok(ProviderStepResult::Stay);
    };
    let all = host.read_quicklinks()?;
    let Some(quicklink) = all
        .iter()
        .find(|quicklink| quicklink.id == quicklink_id)
        .cloned()
    else {
        return Ok(ProviderStepResult::Stay);
    };
    let confirmed = host.confirm(&ConfirmOptions {
        key: Some("delete-quicklink".to_string()),
        message: format!("Delete \"{}\"?", quicklink.name),
        detail: Some("This quick link cannot be recovered.".to_string()),
        confirm_label: Some("Delete".to_string()),
        cancel_label: None,
        danger: true,
    })?;
    if !confirmed {
        return Ok(ProviderStepResult::Stay);
    }
    let remaining: Vec<Quicklink> = all
        .into_iter()
        .filter(|candidate| candidate.id != quicklink_id)
        .collect();
    host.write_quicklinks(remaining)?;
    host.refresh_commands();
    host.toast("Quick link deleted", ToastTone::Success);
    Ok(ProviderStepResult::Replace(ProviderStep::quicklink_remove()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, RootActivation, StepBehavior};

    fn link(id: &str, name: &str, url: &str, icon: Option<&str>) -> Quicklink {
        Quicklink {
            id: id.to_string(),
            name: name.to_string(),
            url: url.to_string(),
            icon: icon.map(str::to_string),
        }
    }

    #[test]
    fn commands_preserve_order_ids_templates_and_actions() {
        let links = vec![
            link("one", "Search", "https://example.test/?q={query}&x=1", None),
            link("two", "Plain", "https://example.org/", Some("note")),
        ];
        let commands = quicklink_commands(&links);
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "quicklink:add",
                "quicklink:remove",
                "quicklink:one",
                "quicklink:two",
            ]
        );

        let add = &commands[0];
        assert_eq!(add.label, "Add Quick Link");
        assert_eq!(
            add.description.as_deref(),
            Some("Save a URL or templated search")
        );
        assert_eq!(add.icon, "plus");
        assert_eq!(add.source, None);
        assert_eq!(add.folder_name.as_deref(), Some("Quick Links"));
        assert_eq!(add.keywords, vec!["quicklink", "bookmark", "url", "add"]);
        assert_eq!(add.action_label.as_deref(), Some("Add Quick Link"));
        assert_eq!(add.root_step, Some(RootStepFactory::QuicklinkAddName));

        let remove = &commands[1];
        assert_eq!(remove.label, "Remove Quick Link");
        assert_eq!(remove.icon, "trash");
        assert_eq!(remove.action_label.as_deref(), Some("Open"));
        assert_eq!(remove.root_step, Some(RootStepFactory::QuicklinkRemove));

        let search = &commands[2];
        assert_eq!(search.label, "Search");
        assert_eq!(
            search.description.as_deref(),
            Some("https://example.test/?q={query}&x=1")
        );
        assert_eq!(search.icon, "quicklink");
        assert_eq!(search.source, Some(CommandSource::Quicklink));
        assert_eq!(search.folder_name.as_deref(), Some("Quick Links"));
        assert_eq!(
            search.keywords,
            vec![
                "Search".to_string(),
                "https://example.test/?q={query}&x=1".to_string()
            ]
        );
        assert_eq!(search.action_label.as_deref(), Some("Search"));
        assert_eq!(search.action, None);
        assert_eq!(search.data, CommandData::Quicklink(links[0].clone()));
        assert_eq!(
            search.root_step,
            Some(RootStepFactory::QuicklinkInput {
                quicklink: Box::new(links[0].clone())
            })
        );

        let plain = &commands[3];
        assert_eq!(plain.icon, "note");
        assert_eq!(plain.action_label.as_deref(), Some("Open"));
        assert_eq!(
            plain.action,
            Some(CommandAction::OpenUrl {
                url: "https://example.org/".to_string()
            })
        );
        assert_eq!(plain.root_step, None);
    }

    #[test]
    fn template_queries_trim_with_ecmascript_whitespace_rules() {
        assert_eq!(
            expand_quicklink_template("https://example.test/?q={query}", "\u{feff} a b \u{3000}"),
            "https://example.test/?q=a%20b"
        );
        assert_eq!(
            expand_quicklink_template("https://example.test/?q={query}", "\u{0085}x"),
            "https://example.test/?q=%C2%85x"
        );
    }

    #[test]
    fn empty_list_only_emits_add_command() {
        let commands = quicklink_commands(&[]);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].id, "quicklink:add");
    }

    #[test]
    fn template_expansion_matches_encode_uri_component_and_first_replacement() {
        assert_eq!(
            expand_quicklink_template("https://example.test/?q={query}", "  a b/c?d=e&f  "),
            "https://example.test/?q=a%20b%2Fc%3Fd%3De%26f"
        );
        assert_eq!(
            expand_quicklink_template("https://example.test/{query}/{query}", "x y"),
            "https://example.test/x%20y/{query}"
        );
        assert_eq!(
            expand_quicklink_template("https://example.test/?q=café", "x"),
            "https://example.test/?q=café"
        );
        assert_eq!(
            expand_quicklink_template("https://example.test/?q={query}", "東京"),
            "https://example.test/?q=%E6%9D%B1%E4%BA%AC"
        );
        assert!(quicklink_has_template("https://x/{query}"));
        assert!(!quicklink_has_template("https://x/{QUERY}"));
    }

    #[test]
    fn template_input_step_opens_encoded_url_and_empty_query_pops() {
        let quicklink = link("search", "Search", "https://example.test/?q={query}", None);
        let step = ProviderStep::quicklink_input(quicklink.clone());
        assert_eq!(step.id, "quicklink:input:search");
        assert_eq!(step.label, "Search");
        assert_eq!(step.placeholder, "Type query for Search...");
        assert!(step.capabilities().has_commit_query);
        assert_eq!(
            step.on_select(&PaletteItem::default(), &mut MemoryHost::new())
                .unwrap(),
            ProviderStepResult::Done
        );

        let mut host = MemoryHost::new();
        assert_eq!(
            step.on_commit_query("   ", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert!(host.requests.is_empty());

        assert_eq!(
            step.on_commit_query("  a b  ", &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::OpenUrl {
                url: "https://example.test/?q=a%20b".to_string()
            }]
        );
    }

    #[test]
    fn direct_link_action_opens_url_and_root_activation_closes() {
        let mut host = MemoryHost::new();
        let commands = quicklink_commands(&[link("plain", "Plain", "https://example.org/", None)]);
        let command = &commands[2];
        assert_eq!(
            command.activation(),
            RootActivation::Action(CommandAction::OpenUrl {
                url: "https://example.org/".to_string()
            })
        );
        assert_eq!(
            command.activate(&mut host).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::OpenUrl {
                url: "https://example.org/".to_string()
            }]
        );
    }

    #[test]
    fn add_steps_replace_and_append_with_synthetic_id_then_refresh_and_toast() {
        let mut host = MemoryHost::new();
        host.quicklinks = vec![link("keep", "Keep", "https://keep.test/", None)];

        let name_step = ProviderStep::quicklink_add_name();
        assert_eq!(
            name_step.on_commit_query("   ", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(host.requests.is_empty());

        let result = name_step
            .on_commit_query("  New Link  ", &mut host)
            .unwrap();
        let ProviderStepResult::Replace(url_step) = result else {
            panic!("expected url replacement step");
        };
        assert_eq!(url_step.id, "quicklink:add:url");
        assert_eq!(url_step.label, "Add Quick Link URL");
        assert_eq!(
            url_step.placeholder,
            "URL with optional {query} placeholder..."
        );
        assert!(url_step.capabilities().has_commit_query);

        assert_eq!(
            url_step.on_commit_query("  ", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(
            url_step
                .on_commit_query("  https://new.test/?q={query}  ", &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.quicklinks,
            vec![
                link("keep", "Keep", "https://keep.test/", None),
                link(
                    "synthetic-id-1",
                    "New Link",
                    "https://new.test/?q={query}",
                    None
                ),
            ]
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadQuicklinks,
                HostRequest::NewId,
                HostRequest::WriteQuicklinks(host.quicklinks.clone()),
                HostRequest::RefreshCommands,
                HostRequest::Toast {
                    message: "Quick link saved".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn remove_step_loads_items_and_requires_confirmation() {
        let links = vec![
            link("quick-1", "Search", "https://example.com", None),
            link("quick-2", "Keep", "https://example.org", Some("note")),
        ];
        let mut host = MemoryHost::new();
        host.quicklinks = links.clone();
        let step = ProviderStep::quicklink_remove();
        assert_eq!(step.id, "quicklink:remove");
        assert_eq!(step.label, "Remove Quick Link");
        assert_eq!(step.placeholder, "Select a quick link to remove...");
        assert!(step.capabilities().has_load);

        let items = step.load(&mut host).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_str(), "quicklink:remove:quick-1");
        assert_eq!(items[0].label, "Search");
        assert_eq!(items[0].sublabel.as_deref(), Some("https://example.com"));
        assert_eq!(items[0].icon, "quicklink");
        assert_eq!(items[0].action_label.as_deref(), Some("Remove Quick Link"));
        assert_eq!(items[1].icon, "note");

        // Cancellation leaves the store untouched and stays.
        host.queue_confirm(false);
        let before = host.requests.len();
        assert_eq!(
            step.on_select(&items[0], &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(host.quicklinks, links);
        assert_eq!(&host.requests[before], &HostRequest::ReadQuicklinks);
        assert_eq!(
            &host.requests[before + 1],
            &HostRequest::Confirm(ConfirmOptions {
                key: Some("delete-quicklink".to_string()),
                message: "Delete \"Search\"?".to_string(),
                detail: Some("This quick link cannot be recovered.".to_string()),
                confirm_label: Some("Delete".to_string()),
                cancel_label: None,
                danger: true,
            })
        );

        // Confirmed deletion filters the store, refreshes and replaces the step.
        host.queue_confirm(true);
        let result = step.on_select(&items[0], &mut host).unwrap();
        let ProviderStepResult::Replace(replacement) = result else {
            panic!("expected self-replacing remove step");
        };
        assert_eq!(replacement.id, "quicklink:remove");
        assert_eq!(replacement.behavior, StepBehavior::QuicklinkRemove);
        assert_eq!(host.quicklinks, vec![links[1].clone()]);
        assert_eq!(
            host.requests[host.requests.len() - 3..],
            [
                HostRequest::WriteQuicklinks(vec![links[1].clone()]),
                HostRequest::RefreshCommands,
                HostRequest::Toast {
                    message: "Quick link deleted".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn removal_missing_item_and_suppressed_confirmation_follow_reference() {
        let mut host = MemoryHost::new();
        host.quicklinks = vec![link("quick-1", "Search", "https://example.com", None)];
        let step = ProviderStep::quicklink_remove();
        let item = PaletteItem {
            id: "quicklink:remove:missing".into(),
            label: "Missing".to_string(),
            icon: "trash".to_string(),
            data: ItemPayload::Text("missing".to_string()),
            ..PaletteItem::default()
        };
        let before = host.requests.len();
        assert_eq!(
            step.on_select(&item, &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        // Only ReadQuicklinks happened; no confirmation for a missing link.
        assert_eq!(host.requests[before..], [HostRequest::ReadQuicklinks]);

        host.suppress_confirm("delete-quicklink");
        let items = step.load(&mut host).unwrap();
        let result = step.on_select(&items[0], &mut host).unwrap();
        assert!(result.is_replace());
        assert!(host.quicklinks.is_empty());
    }

    #[test]
    fn write_failure_propagates_without_refresh_or_toast() {
        let mut host = MemoryHost::new();
        host.quicklinks = vec![link("quick-1", "Search", "https://example.com", None)];
        host.queue_confirm(true);
        host.fail(
            &HostRequest::WriteQuicklinks(Vec::new()),
            "synthetic write failure",
        );
        let step = ProviderStep::quicklink_remove();
        let items = step.load(&mut host).unwrap();
        assert_eq!(
            step.on_select(&items[0], &mut host).unwrap_err(),
            "synthetic write failure"
        );
        assert_eq!(host.quicklinks.len(), 1);
        assert!(host.requests.iter().all(|request| !matches!(
            request,
            HostRequest::RefreshCommands | HostRequest::Toast { .. }
        )));
    }
}
