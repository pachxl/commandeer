//! Notes provider: add/remove steps, copy action and detail Markdown.
//!
//! Ported from `src/providers/notes.ts` at reference commit `91a4244`.

use commandeer_core::palette::{CommandSource, ConfirmOptions, ItemPayload, PaletteItem};
use commandeer_core::ranking::js_trim;
use commandeer_services::Note;

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, CommandData, ProviderCommand, ProviderStep, ProviderStepResult, RootStepFactory,
    ToastTone,
};
use crate::util::{item_string, utf16_slice_lossy};

/// Port of `note.content.slice(0, 80).replace(/\n/g, ' ')` (UTF-16 slice,
/// only LF replaced; CR is preserved).
pub fn note_preview(content: &str) -> String {
    utf16_slice_lossy(content, 80).replace('\n', " ")
}

fn note_command(note: &Note) -> ProviderCommand {
    let preview = note_preview(&note.content);
    let mut command = ProviderCommand::new(format!("note:{}", note.id), note.title.clone(), "note");
    command.description = Some(preview);
    command.source = Some(CommandSource::Note);
    command.folder_name = Some("Notes".to_string());
    command.keywords = vec![note.title.clone(), note.content.clone()];
    command.action_label = Some("Copy to clipboard".to_string());
    command.data = CommandData::Note(note.clone());
    command.detail_markdown = Some(note.content.clone());
    command.action = Some(CommandAction::CopyText {
        text: note.content.clone(),
        success_toast: Some("Note copied".to_string()),
    });
    command
}

/// Port of `loadNoteCommands`: add, optional remove (only when notes exist),
/// then stored note commands in order.
pub fn note_commands(notes: &[Note]) -> Vec<ProviderCommand> {
    let mut commands = Vec::new();

    let mut add = ProviderCommand::new("note:add", "Add Note", "plus");
    add.description = Some("Save a new text note".to_string());
    add.folder_name = Some("Notes".to_string());
    add.keywords = vec!["note".to_string(), "add".to_string(), "memo".to_string()];
    add.action_label = Some("Add Note".to_string());
    add.root_step = Some(RootStepFactory::NoteAddTitle);
    commands.push(add);

    if !notes.is_empty() {
        let mut remove = ProviderCommand::new("note:remove", "Remove Note", "trash");
        remove.description = Some("Delete a saved note".to_string());
        remove.folder_name = Some("Notes".to_string());
        remove.keywords = vec![
            "note".to_string(),
            "remove".to_string(),
            "delete".to_string(),
        ];
        remove.action_label = Some("Open".to_string());
        remove.root_step = Some(RootStepFactory::NoteRemove);
        commands.push(remove);
    }

    commands.extend(notes.iter().map(note_command));
    commands
}

pub(crate) fn commit_note_add_title(query: &str) -> Result<ProviderStepResult, String> {
    let title = js_trim(query);
    if title.is_empty() {
        return Ok(ProviderStepResult::Stay);
    }
    Ok(ProviderStepResult::Replace(ProviderStep::note_add_content(
        title.to_string(),
    )))
}

pub(crate) fn commit_note_add_content(
    title: &str,
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let content = js_trim(query);
    if content.is_empty() {
        return Ok(ProviderStepResult::Stay);
    }
    let all = host.read_notes()?;
    let id = host.new_id()?;
    let next = Note {
        id,
        title: title.to_string(),
        content: content.to_string(),
    };
    let mut notes = Vec::with_capacity(all.len() + 1);
    notes.push(next);
    notes.extend(all);
    host.write_notes(notes)?;
    host.refresh_commands();
    host.toast("Note saved", ToastTone::Success);
    Ok(ProviderStepResult::Pop)
}

pub(crate) fn load_note_remove(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let notes = host.read_notes()?;
    Ok(notes
        .into_iter()
        .map(|note| PaletteItem {
            id: format!("note:remove:{}", note.id).into(),
            label: note.title.clone(),
            sublabel: Some(note_preview(&note.content)),
            icon: "trash".to_string(),
            data: ItemPayload::Text(note.id),
            action_label: Some("Remove Note".to_string()),
            ..PaletteItem::default()
        })
        .collect())
}

pub(crate) fn select_note_remove(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let note_id = item_string(item).map(str::to_owned).or_else(|| {
        item.id
            .as_str()
            .strip_prefix("note:remove:")
            .map(str::to_owned)
    });
    let Some(note_id) = note_id else {
        return Ok(ProviderStepResult::Stay);
    };
    let all = host.read_notes()?;
    let Some(note) = all.iter().find(|note| note.id == note_id).cloned() else {
        return Ok(ProviderStepResult::Stay);
    };
    let confirmed = host.confirm(&ConfirmOptions {
        key: Some("delete-note".to_string()),
        message: format!("Delete \"{}\"?", note.title),
        detail: Some("This note cannot be recovered.".to_string()),
        confirm_label: Some("Delete".to_string()),
        cancel_label: None,
        danger: true,
    })?;
    if !confirmed {
        return Ok(ProviderStepResult::Stay);
    }
    let remaining: Vec<Note> = all
        .into_iter()
        .filter(|candidate| candidate.id != note_id)
        .collect();
    host.write_notes(remaining)?;
    host.refresh_commands();
    host.toast("Note deleted", ToastTone::Success);
    Ok(ProviderStepResult::Replace(ProviderStep::note_remove()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, RootActivation, StepBehavior};

    fn note(id: &str, title: &str, content: &str) -> Note {
        Note {
            id: id.to_string(),
            title: title.to_string(),
            content: content.to_string(),
        }
    }

    #[test]
    fn preview_matches_js_slice_and_lf_replacement() {
        assert_eq!(note_preview("one\ntwo\r\nthree"), "one two\r three");
        assert_eq!(note_preview(&"a".repeat(100)), "a".repeat(80));
        let long = format!("{}\nrest", "b".repeat(80));
        assert_eq!(note_preview(&long), "b".repeat(80));
        let emoji = "🚀".repeat(50);
        assert_eq!(note_preview(&emoji), "🚀".repeat(40));
    }

    #[test]
    fn add_steps_trim_with_ecmascript_whitespace_rules() {
        let mut host = MemoryHost::new();
        let result = commit_note_add_title("\u{feff}  Title\u{00a0}").unwrap();
        let ProviderStepResult::Replace(content_step) = result else {
            panic!("expected content step replacement");
        };
        assert_eq!(content_step.label, "Note Text");
        assert_eq!(
            commit_note_add_content("Title", "\u{feff}\u{3000}", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(host.notes.is_empty());
        // U+0085 is not trimmed by JavaScript String.prototype.trim().
        assert_eq!(
            commit_note_add_title("\u{0085}").unwrap(),
            ProviderStepResult::Replace(ProviderStep::note_add_content("\u{0085}".into()))
        );
    }

    #[test]
    fn commands_preserve_order_ids_metadata_detail_and_copy_action() {
        let notes = vec![
            note("n1", "First", "Line one\nLine two"),
            note("n2", "Second", ""),
        ];
        let commands = note_commands(&notes);
        assert_eq!(
            commands
                .iter()
                .map(|cmd| cmd.id.as_str())
                .collect::<Vec<_>>(),
            vec!["note:add", "note:remove", "note:n1", "note:n2"]
        );

        let add = &commands[0];
        assert_eq!(add.label, "Add Note");
        assert_eq!(add.description.as_deref(), Some("Save a new text note"));
        assert_eq!(add.icon, "plus");
        assert_eq!(add.source, None);
        assert_eq!(add.folder_name.as_deref(), Some("Notes"));
        assert_eq!(add.keywords, vec!["note", "add", "memo"]);
        assert_eq!(add.action_label.as_deref(), Some("Add Note"));
        assert_eq!(add.root_step, Some(RootStepFactory::NoteAddTitle));

        let remove = &commands[1];
        assert_eq!(remove.label, "Remove Note");
        assert_eq!(remove.icon, "trash");
        assert_eq!(remove.keywords, vec!["note", "remove", "delete"]);
        assert_eq!(remove.action_label.as_deref(), Some("Open"));
        assert_eq!(remove.root_step, Some(RootStepFactory::NoteRemove));

        let first = &commands[2];
        assert_eq!(first.label, "First");
        assert_eq!(first.description.as_deref(), Some("Line one Line two"));
        assert_eq!(first.icon, "note");
        assert_eq!(first.source, Some(CommandSource::Note));
        assert_eq!(first.folder_name.as_deref(), Some("Notes"));
        assert_eq!(
            first.keywords,
            vec!["First".to_string(), "Line one\nLine two".to_string()]
        );
        assert_eq!(first.action_label.as_deref(), Some("Copy to clipboard"));
        assert_eq!(first.detail_markdown.as_deref(), Some("Line one\nLine two"));
        assert_eq!(first.data, CommandData::Note(notes[0].clone()));
        assert_eq!(
            first.action,
            Some(CommandAction::CopyText {
                text: "Line one\nLine two".to_string(),
                success_toast: Some("Note copied".to_string()),
            })
        );
        assert_eq!(first.root_step, None);
    }

    #[test]
    fn empty_notes_emit_only_add_command_and_single_note_keeps_remove() {
        let empty = note_commands(&[]);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].id, "note:add");
        let one = note_commands(&[note("n", "Title", "Body")]);
        assert_eq!(one.len(), 3);
        assert_eq!(one[1].id, "note:remove");
    }

    #[test]
    fn add_steps_replace_then_prepend_with_synthetic_id() {
        let mut host = MemoryHost::new();
        host.notes = vec![note("old", "Old", "Existing")];

        let title_step = ProviderStep::note_add_title();
        assert_eq!(title_step.id, "note:add:title");
        assert_eq!(title_step.label, "Add Note");
        assert_eq!(title_step.placeholder, "Title...");
        assert_eq!(
            title_step.on_commit_query("   ", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(host.requests.is_empty());

        let result = title_step
            .on_commit_query("  New Title  ", &mut host)
            .unwrap();
        let ProviderStepResult::Replace(content_step) = result else {
            panic!("expected content step replacement");
        };
        assert_eq!(content_step.id, "note:add:content");
        assert_eq!(content_step.label, "Note Text");
        assert_eq!(content_step.placeholder, "Paste or type the note text...");
        assert!(content_step.capabilities().has_commit_query);
        assert_eq!(
            content_step
                .on_select(&PaletteItem::default(), &mut host)
                .unwrap(),
            ProviderStepResult::Done
        );

        assert_eq!(
            content_step.on_commit_query("  \n  ", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(
            content_step
                .on_commit_query("  Body\nText  ", &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.notes,
            vec![
                note("synthetic-id-1", "New Title", "Body\nText"),
                note("old", "Old", "Existing"),
            ]
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadNotes,
                HostRequest::NewId,
                HostRequest::WriteNotes(host.notes.clone()),
                HostRequest::RefreshCommands,
                HostRequest::Toast {
                    message: "Note saved".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn remove_step_loads_and_requires_confirmation_then_replaces_self() {
        let notes = vec![
            note("note-1", "Private note", "Keep me"),
            note("note-2", "Other", "Body"),
        ];
        let mut host = MemoryHost::new();
        host.notes = notes.clone();
        let step = ProviderStep::note_remove();
        assert_eq!(step.id, "note:remove");
        assert_eq!(step.label, "Remove Note");
        assert_eq!(step.placeholder, "Select a note to remove...");

        let items = step.load(&mut host).unwrap();
        assert_eq!(items[0].id.as_str(), "note:remove:note-1");
        assert_eq!(items[0].label, "Private note");
        assert_eq!(items[0].sublabel.as_deref(), Some("Keep me"));
        assert_eq!(items[0].icon, "trash");
        assert_eq!(items[0].action_label.as_deref(), Some("Remove Note"));

        host.queue_confirm(false);
        assert_eq!(
            step.on_select(&items[0], &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(host.notes, notes);
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Confirm(ConfirmOptions {
                key: Some(key),
                message,
                detail: Some(detail),
                confirm_label: Some(label),
                danger: true,
                ..
            })) if key == "delete-note"
                && message == "Delete \"Private note\"?"
                && detail == "This note cannot be recovered."
                && label == "Delete"
        ));

        host.queue_confirm(true);
        let result = step.on_select(&items[0], &mut host).unwrap();
        let ProviderStepResult::Replace(replacement) = result else {
            panic!("expected self replace");
        };
        assert_eq!(replacement.id, "note:remove");
        assert_eq!(replacement.behavior, StepBehavior::NoteRemove);
        assert_eq!(host.notes, vec![notes[1].clone()]);
        assert_eq!(
            &host.requests[host.requests.len() - 3..],
            &[
                HostRequest::WriteNotes(vec![notes[1].clone()]),
                HostRequest::RefreshCommands,
                HostRequest::Toast {
                    message: "Note deleted".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn missing_note_stays_without_prompt_and_copy_action_writes_clipboard_then_toasts() {
        let mut host = MemoryHost::new();
        let step = ProviderStep::note_remove();
        let item = PaletteItem {
            id: "note:remove:missing".into(),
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
        assert_eq!(host.requests[before..], [HostRequest::ReadNotes]);

        let commands = note_commands(&[note("n1", "Title", "Body")]);
        let command = &commands[2];
        assert_eq!(
            command.activation(),
            RootActivation::Action(CommandAction::CopyText {
                text: "Body".to_string(),
                success_toast: Some("Note copied".to_string()),
            })
        );
        let mut host = MemoryHost::new();
        assert_eq!(
            command.activate(&mut host).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::CopyText {
                    text: "Body".to_string()
                },
                HostRequest::Toast {
                    message: "Note copied".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        let mut failing = MemoryHost::new();
        failing.fail(
            &HostRequest::CopyText {
                text: String::new(),
            },
            "no clipboard",
        );
        assert_eq!(command.activate(&mut failing).unwrap_err(), "no clipboard");
        assert!(
            failing
                .requests
                .iter()
                .all(|request| !matches!(request, HostRequest::Toast { .. }))
        );
    }
}
