//! Inline indexed-file lookup helpers.
//!
//! Each dependency that another migration branch is replacing lives behind one
//! small adapter so the merge is a one-line change:
//! - [`inline_file_candidates`] (file index candidate retrieval)
//! - [`rerank_inline_files`] (ranking + Explorer-context boost)
//! - [`inline_file_insert_position`] (root-list insertion policy)

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use commandeer_core::palette::{CommandSource, InlineFileResults, ItemPayload, PaletteItem};
use commandeer_core::ranking::{FileClassifier, MatchClass};

use crate::services::{FileSearchBackend, IndexedFileBatch, IndexedFileCandidate};

/// Bounded candidate page requested from the index for inline file matches.
pub(crate) const INLINE_CANDIDATE_LIMIT: usize = 50;
/// Maximum strong file rows merged into the root list.
pub(crate) const INLINE_VISIBLE_FILES: usize = 3;

/// Adapter: fetch bounded indexed candidates. Never falls back to Everything,
/// walkdir or filesystem scans; `None` means the index is unavailable.
pub(crate) fn inline_file_candidates(
    files: &dyn FileSearchBackend,
    query: &str,
    limit: usize,
    cancel: &Arc<AtomicBool>,
) -> Option<Result<IndexedFileBatch, String>> {
    files.inline_candidates(query, limit, cancel)
}

/// Where late inline file rows go in the root list.
///
/// `local_classes` are the match classes of the visible local rows, best
/// first. Files land after every local row that is a better match; on equal
/// class the local row wins unless the query names a file (extension or path).
/// Before interaction, files may move above weak local rows (fuzzy, secondary
/// or typo matches) but never above an exact, prefix or strong local match, so
/// a confident local answer never moves under the user. Once the user has
/// navigated or pointed, files always go below the selected row.
pub(crate) fn inline_file_insert_position(
    local_classes: &[MatchClass],
    best_file_class: MatchClass,
    file_intent: bool,
    selected_index: usize,
    user_interacted: bool,
) -> usize {
    let by_class = local_classes
        .iter()
        .take_while(|class| {
            if file_intent {
                **class < best_file_class
            } else {
                **class <= best_file_class
            }
        })
        .count();
    let strong_locals = local_classes
        .iter()
        .take_while(|class| **class <= MatchClass::Strong)
        .count();
    let position = by_class.max(strong_locals);
    if user_interacted {
        position.max(selected_index.saturating_add(1))
    } else {
        position
    }
}

/// Inline file rows must be convincing: a basename match of strong quality,
/// or for multi-word queries a match whose words span basename and parent
/// folders (`phoenix readme`). Loose fuzzy, typo and single-word path-only
/// matches stay in the dedicated file view.
fn inline_class_allowed(class: MatchClass, multiword: bool) -> bool {
    class <= MatchClass::Strong || (multiword && class == MatchClass::Secondary)
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn trim_trailing_separator(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
}

fn basename(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn parent_components(path: &str) -> Vec<&str> {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    if parts.len() <= 1 {
        return Vec::new();
    }
    parts[..parts.len() - 1].to_vec()
}

/// Explorer-context boost: files under the captured folder rank ahead of
/// otherwise equal results, with direct children boosted most.
fn explorer_boost(path: &str, explorer_folder: Option<&str>) -> f64 {
    let Some(folder) = explorer_folder else {
        return 1.0;
    };
    let path_norm = normalize_path(path);
    let folder_norm = normalize_path(trim_trailing_separator(folder));
    if folder_norm.is_empty() {
        return 1.0;
    }
    let prefix = format!("{folder_norm}/");
    let Some(rest) = path_norm.strip_prefix(&prefix) else {
        return 1.0;
    };
    if rest.is_empty() {
        return 1.0;
    }
    let depth = rest.matches('/').count();
    if depth == 0 { 1.5 } else { 1.2 }
}

/// Minimal trailing parent path that distinguishes duplicate basenames among
/// the displayed rows.
fn distinguishing_sublabels(paths: &[String]) -> Vec<Option<String>> {
    let names: Vec<String> = paths
        .iter()
        .map(|path| basename(path).to_ascii_lowercase())
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in &names {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    let mut sublabels = vec![None; paths.len()];
    for (index, path) in paths.iter().enumerate() {
        if counts.get(names[index].as_str()).copied().unwrap_or(0) <= 1 {
            continue;
        }
        let components = parent_components(path);
        if components.is_empty() {
            continue;
        }
        // Find the shortest suffix of parent components that is unique among
        // rows sharing this basename.
        let same_name: Vec<usize> = names
            .iter()
            .enumerate()
            .filter(|(_, name)| **name == names[index])
            .map(|(i, _)| i)
            .collect();
        let max_depth = same_name
            .iter()
            .map(|&i| parent_components(&paths[i]).len())
            .max()
            .unwrap_or(0);
        let mut chosen = None;
        for depth in 1..=max_depth.min(components.len()) {
            let suffix = &components[components.len() - depth..];
            let candidate = suffix.join("/");
            let unique = same_name.iter().all(|&other| {
                if other == index {
                    return true;
                }
                let other_components = parent_components(&paths[other]);
                if other_components.len() < depth {
                    return false;
                }
                let other_suffix = &other_components[other_components.len() - depth..];
                !other_suffix.join("/").eq_ignore_ascii_case(&candidate)
            });
            if unique {
                chosen = Some(candidate);
                break;
            }
        }
        sublabels[index] = chosen.or_else(|| Some(components.join("/")));
    }
    sublabels
}

/// Adapter: rerank indexed candidates, apply the Explorer-context boost,
/// dedupe identical paths and keep at most three strong file rows plus a
/// "more plausible matches" flag.
pub(crate) fn rerank_inline_files(
    batch: &IndexedFileBatch,
    query: &str,
    explorer_folder: Option<&str>,
) -> InlineFileResults {
    let mut candidates = Vec::with_capacity(batch.items.len());
    let mut seen = std::collections::HashSet::new();
    for candidate in &batch.items {
        let normalized = normalize_path(&candidate.path);
        if normalized.is_empty() || !seen.insert(normalized) {
            continue;
        }
        candidates.push(candidate.clone());
    }
    if candidates.is_empty() {
        return InlineFileResults {
            query: query.to_owned(),
            items: Vec::new(),
            has_more: false,
            best_class: None,
        };
    }
    // A path names folders as well as the file, like a multi-word query.
    let multiword = query.split_whitespace().nth(1).is_some() || query.contains(['/', '\\']);
    let mut classifier = FileClassifier::new(query);
    let mut scored: Vec<(usize, MatchClass, f64)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            let name = basename(&candidate.path);
            let (class, score) = classifier.classify(&name, &candidate.path)?;
            inline_class_allowed(class, multiword).then(|| {
                let boost = explorer_boost(&candidate.path, explorer_folder);
                (index, class, score * boost)
            })
        })
        .collect();
    // Class first, then score (Explorer context only reorders within a
    // class), then the index's deterministic filename order.
    scored.sort_by(|left, right| {
        left.1
            .cmp(&right.1)
            .then_with(|| right.2.total_cmp(&left.2))
            .then_with(|| left.0.cmp(&right.0))
    });
    let best_class = scored.first().map(|(_, class, _)| *class);
    let plausible_total = scored.len();
    let selected: Vec<&IndexedFileCandidate> = scored
        .iter()
        .take(INLINE_VISIBLE_FILES)
        .map(|(index, _, _)| &candidates[*index])
        .collect();
    let paths: Vec<String> = selected
        .iter()
        .map(|candidate| candidate.path.clone())
        .collect();
    let sublabels = distinguishing_sublabels(&paths);
    let items = selected
        .iter()
        .enumerate()
        .map(|(index, candidate)| PaletteItem {
            id: format!("file:{}", candidate.path).into(),
            label: basename(&candidate.path),
            sublabel: sublabels[index].clone(),
            icon: "file".into(),
            icon_path: Some(candidate.path.clone()),
            action_label: Some("Open".into()),
            source: Some(CommandSource::File),
            data: ItemPayload::Text(candidate.path.clone()),
            ..PaletteItem::default()
        })
        .collect();
    InlineFileResults {
        query: query.to_owned(),
        items,
        has_more: plausible_total > INLINE_VISIBLE_FILES
            || (batch.truncated && plausible_total > 0),
        best_class,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(path: &str) -> IndexedFileCandidate {
        IndexedFileCandidate {
            path: path.into(),
            modified: 0,
            size: 0,
        }
    }

    #[test]
    fn rerank_dedupes_caps_and_labels_duplicate_basenames() {
        let batch = IndexedFileBatch {
            items: vec![
                candidate("C:/work/a/report.pdf"),
                candidate("C:/work/a/report.pdf"),
                candidate("C:/archive/report.pdf"),
                candidate("C:/work/b/report.pdf"),
                candidate("C:/other/report.pdf"),
            ],
            truncated: false,
        };
        let result = rerank_inline_files(&batch, "report", None);
        assert_eq!(result.items.len(), 3);
        assert!(result.has_more);
        let ids: Vec<_> = result.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        assert!(result.items.iter().all(|item| item.label == "report.pdf"));
        assert!(
            result
                .items
                .iter()
                .all(|item| item.sublabel.as_deref().is_some())
        );
    }

    #[test]
    fn explorer_boost_prefers_direct_child_over_nested_copy() {
        let batch = IndexedFileBatch {
            items: vec![
                candidate("C:/elsewhere/report.pdf"),
                candidate("C:/Explorer/deep/report.pdf"),
                candidate("C:/Explorer/report.pdf"),
            ],
            truncated: false,
        };
        let result = rerank_inline_files(&batch, "report.pdf", Some("C:/Explorer"));
        assert_eq!(result.items[0].id.as_str(), "file:C:/Explorer/report.pdf");
        assert_eq!(
            result.items[1].id.as_str(),
            "file:C:/Explorer/deep/report.pdf"
        );
        assert_eq!(result.items[2].sublabel.as_deref(), Some("elsewhere"));
    }

    #[test]
    fn pasted_paths_reach_the_inline_list() {
        let batch = IndexedFileBatch {
            items: vec![candidate("C:/Docs/report.pdf")],
            truncated: false,
        };
        for query in ["C:/Docs/report.pdf", "C:\\Docs\\report.pdf", "Docs\\report"] {
            assert_eq!(
                rerank_inline_files(&batch, query, None).items.len(),
                1,
                "{query}"
            );
        }
    }

    #[test]
    fn rerank_returns_the_winning_class_with_results() {
        let batch = IndexedFileBatch {
            items: vec![
                candidate("C:/work/zzz-report.txt"),
                candidate("C:/work/report.pdf"),
            ],
            truncated: false,
        };
        let exact = rerank_inline_files(&batch, "report.pdf", None);
        assert_eq!(exact.best_class, Some(MatchClass::Exact));
        let prefix = rerank_inline_files(&batch, "repo", None);
        assert_eq!(prefix.best_class, Some(MatchClass::Prefix));
        let empty = rerank_inline_files(&batch, "zzzzzz", None);
        assert!(empty.items.is_empty());
        assert_eq!(empty.best_class, None);
    }

    #[test]
    fn insert_position_respects_local_matches_and_interaction() {
        use MatchClass::*;
        // No local rows: files lead, unless the user already moved.
        assert_eq!(inline_file_insert_position(&[], Exact, true, 0, false), 0);
        assert_eq!(inline_file_insert_position(&[], Exact, true, 1, true), 2);
        // A strong local answer is never displaced by a late file.
        assert_eq!(
            inline_file_insert_position(&[Prefix, Fuzzy, Fuzzy], Exact, true, 0, false),
            1
        );
        // Weak local rows yield to an exact file named by extension.
        assert_eq!(
            inline_file_insert_position(&[Fuzzy, Secondary], Exact, true, 0, false),
            0
        );
        // Equal class: the local row wins without file intent.
        assert_eq!(
            inline_file_insert_position(&[Strong, Fuzzy], Strong, false, 0, false),
            1
        );
        // After interaction, files go below the selected row.
        assert_eq!(
            inline_file_insert_position(&[Fuzzy, Fuzzy, Fuzzy], Exact, true, 2, true),
            3
        );
    }
}
