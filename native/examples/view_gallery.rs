//! Standalone gallery for the Default view components.
//!
//! Usage: `cargo run --example view_gallery -- [scene] [--auto-close=ms]`
//! Scenes: main, list, grid, detail, form, states, slider, actions, confirm,
//! toasts, hud, icons.

#![allow(dead_code)]

#[path = "../src/input.rs"]
mod input;
#[path = "../src/theme.rs"]
mod theme;
#[path = "../src/views/mod.rs"]
mod views;

use std::{collections::HashMap, rc::Rc, sync::Arc, time::Duration};

use commandeer_core::{
    palette::{
        ActionItem, ConfirmFocus, ConfirmOptions, FormField, FormFieldOption, FormFieldType,
        FormValue, LivePreview, PaletteAccessory, PaletteItem, PaletteMetadata,
    },
    ranking::{get_highlight_positions, highlight_segments},
};
use commandeer_engine::ViewModelRow;
use gpui::{
    Bounds, Context, Entity, Render, ScrollHandle, SharedString, UniformListScrollHandle, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};

use theme::{FONT_FAMILY, PaletteTheme};
use views::{
    ActionCallback, BASE_WIDTH, DetailContent, DetailFileInfo, FooterNavigation, FooterProps,
    FormView, HeaderLayout, IconMap, PaletteLayout, ResolveCallback, ResultsLayout,
    RowSelectCallback, ToastKind, ToastMessage, result_row::RowDisplays,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    Main,
    List,
    Grid,
    Detail,
    Form,
    States,
    Slider,
    Actions,
    Confirm,
    Toasts,
    Hud,
    Icons,
}

impl Scene {
    fn parse(input: Option<&str>) -> Self {
        match input.unwrap_or("main").to_ascii_lowercase().as_str() {
            "main" => Self::Main,
            "list" => Self::List,
            "grid" => Self::Grid,
            "detail" => Self::Detail,
            "form" => Self::Form,
            "states" => Self::States,
            "slider" => Self::Slider,
            "actions" => Self::Actions,
            "confirm" => Self::Confirm,
            "toasts" => Self::Toasts,
            "hud" => Self::Hud,
            "icons" => Self::Icons,
            other => {
                eprintln!("Unknown scene {other:?}; using main");
                Self::Main
            }
        }
    }
}

fn item(id: &str, label: &str, icon: &str, sublabel: Option<&str>) -> PaletteItem {
    let mut item = PaletteItem::new(id, label, icon);
    item.sublabel = sublabel.map(str::to_owned);
    item
}

fn root_items() -> Vec<PaletteItem> {
    let mut items = vec![
        item("app:code", "Visual Studio Code", "app", Some("Application")),
        item(
            "app:terminal",
            "Windows Terminal",
            "window",
            Some("Application"),
        ),
        item(
            "app:explorer",
            "File Explorer",
            "folder",
            Some("Application"),
        ),
        item("app:settings", "Settings", "settings", None),
        item("app:calc", "Calculator", "calculator", Some("Application")),
        item("app:notepad", "Notepad", "note", Some("Application")),
        item("app:paint", "Paint", "edit", Some("Application")),
        item("app:camera", "Camera", "camera", Some("Application")),
    ];
    items[0].running = true;
    items[2].is_folder = true;
    items[3].accessories = vec![PaletteAccessory {
        text: Some("System".into()),
        icon: Some("pin".into()),
        color: None,
    }];
    items
}

fn list_items() -> Vec<PaletteItem> {
    let mut items = Vec::new();
    let names = [
        ("Search the web for \"code\"", "search"),
        ("Visual Studio Code", "app"),
        ("Visual Studio Code Insiders", "app"),
        ("Code Blocks", "snippet"),
        ("Encode File", "lock"),
        ("Barcode Generator", "scale"),
        ("Decode Text", "note"),
        ("Source Control", "quicklink"),
        ("Open Folder", "folder"),
        ("Run Script", "script"),
        ("Calculator", "calculator"),
        ("Clipboard History", "copy"),
        ("System Stats", "cpu"),
        ("Volume Mixer", "volume"),
        ("Take Screenshot", "camera"),
        ("Toggle Game Mode", "gamepad"),
        ("Settings", "settings"),
        ("Lock Screen", "lock"),
        ("Sleep", "moon"),
        ("Restart", "refresh"),
        ("Power Off", "power"),
        ("Log Out", "logout"),
        ("Empty Recycle Bin", "trash"),
        ("New Note", "plus"),
        ("Edit Snippet", "edit"),
        ("Save Bookmark", "bookmark"),
        ("Pin Window", "pin"),
        ("Show Desktop", "monitor"),
        ("Layout Grid", "layout"),
        ("Keyboard Shortcuts", "keyboard"),
    ];
    for (index, (label, icon)) in names.iter().enumerate() {
        let mut row = item(&format!("cmd:{index}"), label, icon, None);
        if index % 4 == 1 {
            row.sublabel = Some("Application".into());
        }
        if index == 2 {
            row.running = true;
        }
        if index == 7 {
            row.is_folder = true;
        }
        if index == 10 {
            row.accessories = vec![PaletteAccessory {
                text: Some("Pinned".into()),
                icon: Some("pin".into()),
                color: None,
            }];
        }
        if index == 12 {
            row.accessories = vec![
                PaletteAccessory {
                    text: Some("Hot".into()),
                    icon: None,
                    color: Some("#9ece6a".into()),
                },
                PaletteAccessory {
                    text: Some("CPU".into()),
                    icon: Some("cpu".into()),
                    color: None,
                },
            ];
        }
        items.push(row);
    }
    items
}

fn grid_items() -> Vec<PaletteItem> {
    let entries = [
        ("Settings", "settings", Some("System")),
        ("Files", "folder", Some("Utility")),
        ("Terminal", "window", Some("Dev")),
        ("Editor", "edit", Some("Dev")),
        ("Browser", "quicklink", Some("Web")),
        ("Notes", "note", Some("Utility")),
        ("Music", "volume", Some("Media")),
        ("Photos", "camera", Some("Media")),
        ("Games", "gamepad", None),
        ("Stats", "chart", None),
        ("Security", "lock", None),
        ("Network", "monitor", None),
        ("Typography Preview", "layout", Some("Font")),
        ("Screenshot Tool", "camera", Some("Capture")),
        ("Clipboard", "copy", None),
        ("Clock", "clock", None),
    ];
    entries
        .iter()
        .enumerate()
        .map(|(index, (label, icon, sub))| item(&format!("grid:{index}"), label, icon, *sub))
        .collect()
}

fn detail_items() -> Vec<PaletteItem> {
    vec![
        item(
            "file:theme",
            "Tokyo Night.json",
            "file",
            Some("JSON · 2.1 KB"),
        ),
        item(
            "file:readme",
            "README.md",
            "file",
            Some("Markdown · 4.8 KB"),
        ),
        item("file:logo", "logo.png", "file", Some("PNG · 48 KB")),
    ]
}

fn demo_detail() -> DetailContent {
    DetailContent {
        title: "Tokyo Night.json".into(),
        color: Some("#7aa2f7".into()),
        font_family: Some("Consolas".into()),
        detail_markdown: Some(
            "# Tokyo Night\n\nA clean, dark theme with **bold** accents and `inline code`.\n\n- Background `#1a1b26`\n- Accent `#7aa2f7`\n- [Documentation](https://example.com)\n\n> Designed for long sessions.\n\n```json\n{ \"name\": \"Tokyo Night\" }\n```".into(),
        ),
        preview_text: Some("{\n  \"name\": \"Tokyo Night\",\n  \"accent\": \"#7aa2f7\"\n}".into()),
        preview_is_markdown: false,
        preview_error: false,
        metadata: vec![
            PaletteMetadata {
                label: "Kind".into(),
                value: "Theme".into(),
            },
            PaletteMetadata {
                label: "Modified".into(),
                value: "Today".into(),
            },
        ],
        file_info: Some(DetailFileInfo {
            is_dir: false,
            size: 2150,
            modified: Some("12/19/2026, 9:41:00 PM".into()),
            path: Some("C:\\Users\\alex\\AppData\\Roaming\\commandeer\\themes\\tokyo-night.json".into()),
        }),
        ..Default::default()
    }
}

fn form_fields() -> Vec<FormField> {
    vec![
        FormField {
            id: "name".into(),
            label: "Script Name".into(),
            field_type: FormFieldType::Text,
            placeholder: Some("My Script".into()),
            description: None,
            default_value: Some(FormValue::Text("Open Project".into())),
            options: Vec::new(),
        },
        FormField {
            id: "roots".into(),
            label: "Roots".into(),
            field_type: FormFieldType::Textarea,
            placeholder: Some("C:\\Users\\you\\Desktop\\nD:\\Projects".into()),
            description: Some("Blank lines and duplicates are ignored. Ctrl+Enter saves.".into()),
            default_value: Some(FormValue::Text(
                "C:\\Users\\alex\\Desktop\nD:\\Projects".into(),
            )),
            options: Vec::new(),
        },
        FormField {
            id: "mode".into(),
            label: "Run Mode".into(),
            field_type: FormFieldType::Dropdown,
            placeholder: None,
            description: None,
            default_value: None,
            options: vec![
                FormFieldOption {
                    label: "Background".into(),
                    value: "background".into(),
                },
                FormFieldOption {
                    label: "Minimized".into(),
                    value: "minimized".into(),
                },
                FormFieldOption {
                    label: "Normal window".into(),
                    value: "normal".into(),
                },
            ],
        },
        FormField {
            id: "enabled".into(),
            label: "Enabled".into(),
            field_type: FormFieldType::Checkbox,
            placeholder: Some("Enable scheduled run".into()),
            description: None,
            default_value: Some(FormValue::Bool(true)),
            options: Vec::new(),
        },
    ]
}

fn action_items() -> Vec<ActionItem> {
    vec![
        ActionItem {
            id: "open".into(),
            label: "Open file".into(),
            shortcut: Some("↵".into()),
            icon: Some("file".into()),
            has_handler: true,
            submenu: Vec::new(),
        },
        ActionItem {
            id: "reveal".into(),
            label: "Reveal in File Explorer".into(),
            shortcut: Some("R".into()),
            icon: Some("folder".into()),
            has_handler: true,
            submenu: Vec::new(),
        },
        ActionItem {
            id: "copy".into(),
            label: "Copy…".into(),
            shortcut: Some("C".into()),
            icon: Some("copy".into()),
            has_handler: false,
            submenu: vec![ActionItem {
                id: "copy-path".into(),
                label: "Copy Full Path".into(),
                shortcut: None,
                icon: Some("copy".into()),
                has_handler: true,
                submenu: Vec::new(),
            }],
        },
        ActionItem {
            id: "pin".into(),
            label: "Pin to top".into(),
            shortcut: Some("P".into()),
            icon: Some("pin".into()),
            has_handler: true,
            submenu: Vec::new(),
        },
        ActionItem {
            id: "delete".into(),
            label: "Delete".into(),
            shortcut: Some("Del".into()),
            icon: Some("trash".into()),
            has_handler: true,
            submenu: Vec::new(),
        },
    ]
}

fn scene_height(scene: Scene) -> f32 {
    match scene {
        Scene::Main | Scene::Confirm => views::content_height(&PaletteLayout {
            header: HeaderLayout::Search {
                preview_has_sublabel: false,
            },
            results: ResultsLayout::List {
                item_count: root_items().len(),
                detail_height: 0.,
            },
            show_footer: true,
            ..Default::default()
        }),
        Scene::List => views::content_height(&PaletteLayout {
            header: HeaderLayout::Search {
                preview_has_sublabel: false,
            },
            results: ResultsLayout::List {
                item_count: list_items().len(),
                detail_height: 0.,
            },
            show_footer: true,
            ..Default::default()
        }),
        Scene::Grid => {
            let items = grid_items();
            let cell_heights = items
                .iter()
                .map(|item| {
                    let lines = if item.label.chars().count() > 12 {
                        2
                    } else {
                        1
                    };
                    views::grid_cell_height(true, item.sublabel.is_some(), lines)
                })
                .collect();
            views::content_height(&PaletteLayout {
                header: HeaderLayout::Search {
                    preview_has_sublabel: false,
                },
                results: ResultsLayout::Grid {
                    columns: 4,
                    cell_heights,
                    detail_height: 0.,
                },
                show_footer: true,
                ..Default::default()
            })
        }
        Scene::Detail => {
            let detail_height = views::detail_pane_height(&demo_detail(), BASE_WIDTH);
            views::content_height(&PaletteLayout {
                header: HeaderLayout::Search {
                    preview_has_sublabel: false,
                },
                results: ResultsLayout::List {
                    item_count: detail_items().len(),
                    detail_height,
                },
                show_footer: true,
                ..Default::default()
            })
        }
        Scene::Form => views::form_view_height(&form_fields()) + views::FOOTER_HEIGHT,
        Scene::States => views::content_height(&PaletteLayout {
            header: HeaderLayout::Search {
                preview_has_sublabel: true,
            },
            show_error: true,
            show_breadcrumb: true,
            show_loading_state: true,
            show_empty_state: true,
            show_footer: true,
            ..Default::default()
        }),
        Scene::Slider => views::SLIDER_HEIGHT + views::FOOTER_HEIGHT,
        Scene::Actions | Scene::Toasts => views::content_height(&PaletteLayout {
            header: HeaderLayout::Search {
                preview_has_sublabel: false,
            },
            results: ResultsLayout::List {
                item_count: 6,
                detail_height: 0.,
            },
            show_footer: true,
            ..Default::default()
        }),
        Scene::Hud => 300.,
        Scene::Icons => 500.,
    }
}

fn view_rows(
    items: Vec<PaletteItem>,
    query: Option<&str>,
) -> (Arc<Vec<ViewModelRow>>, RowDisplays) {
    let query = query.unwrap_or("");
    let rows: Vec<ViewModelRow> = items
        .into_iter()
        .map(|item| {
            let positions = get_highlight_positions(query, &item.label);
            let segments = highlight_segments(&item.label, &positions);
            ViewModelRow {
                item,
                positions,
                segments,
            }
        })
        .collect();
    let rows = Arc::new(rows);
    let displays = views::result_row::row_displays(&rows);
    (rows, displays)
}

struct Gallery {
    scene: Scene,
    theme: PaletteTheme,
    input: Entity<input::TextInput>,
    form: Option<Entity<FormView>>,
    list_scroll: UniformListScrollHandle,
    grid_scroll: ScrollHandle,
    action_scroll: ScrollHandle,
    selected: usize,
    slider_value: f64,
    rows: Arc<Vec<ViewModelRow>>,
    displays: RowDisplays,
    icons: IconMap,
    height: f32,
}

impl Gallery {
    fn new(scene: Scene, cx: &mut Context<Self>) -> Self {
        let theme = PaletteTheme::default();
        let input = cx.new(input::TextInput::new);
        let (placeholder, initial) = match scene {
            Scene::Main => ("Search commands…", "vsc"),
            Scene::List => ("Search commands…", "code"),
            Scene::Grid => ("Search commands…", "st"),
            Scene::Detail => ("Search files…", ""),
            _ => ("Search commands…", ""),
        };
        input.update(cx, |input, cx| {
            input.configure(false, placeholder, 15., px(20.), "Search commands");
            input.set_initial_value(initial);
            input.set_colors(
                rgb(0x858ba5).into(),
                theme.accent.into(),
                gpui::rgba(0x7aa2f750).into(),
                cx,
            );
        });

        let selected = match scene {
            Scene::Main => 1,
            Scene::List => 22,
            Scene::Grid => 5,
            Scene::Actions => 1,
            _ => 0,
        };
        let (items, form) = match scene {
            Scene::Main | Scene::Confirm => (root_items(), None),
            Scene::List => (list_items(), None),
            Scene::Grid => (grid_items(), None),
            Scene::Detail => (detail_items(), None),
            Scene::Actions | Scene::Toasts => (list_items().into_iter().take(6).collect(), None),
            Scene::Form => {
                let fields = form_fields();
                let entity = cx.new(|cx| {
                    let mut view = FormView::new(fields, Some("Save Roots".into()), cx);
                    view.set_theme(theme, cx);
                    view
                });
                (Vec::new(), Some(entity))
            }
            Scene::States | Scene::Slider | Scene::Hud | Scene::Icons => (Vec::new(), None),
        };
        let query = match scene {
            Scene::Main => Some("vsc"),
            Scene::List => Some("code"),
            Scene::Grid => Some("st"),
            _ => None,
        };
        let (rows, displays) = view_rows(items, query);
        let icons: IconMap = Rc::new(HashMap::new());
        Self {
            scene,
            theme,
            input,
            form,
            list_scroll: UniformListScrollHandle::new(),
            grid_scroll: ScrollHandle::new(),
            action_scroll: ScrollHandle::new(),
            selected,
            slider_value: 65.0,
            rows,
            displays,
            icons,
            height: scene_height(scene),
        }
    }

    fn selection_callbacks(
        &self,
        cx: &mut Context<Self>,
    ) -> (RowSelectCallback, RowSelectCallback) {
        let entity = cx.entity();
        let select_entity = entity.clone();
        let on_select: RowSelectCallback = Rc::new(move |index, _window, cx| {
            select_entity.update(cx, |this, cx| {
                this.selected = index;
                cx.notify();
            });
        });
        let on_hover: RowSelectCallback = Rc::new(move |index, _window, cx| {
            entity.update(cx, |this, cx| {
                if this.selected != index {
                    this.selected = index;
                    cx.notify();
                }
            });
        });
        (on_select, on_hover)
    }

    fn footer(&self) -> gpui::AnyElement {
        let noop: ActionCallback = Rc::new(|_, _| {});
        views::footer(
            &self.theme,
            &FooterProps {
                selected_icon: Some(SharedString::from("app")),
                primary_action: Some(SharedString::from("Select")),
                actions_hint: false,
                settings_visible: true,
                on_open_settings: Some(noop.clone()),
                mixer_visible: true,
                on_open_mixer: Some(noop.clone()),
                game_mode_enabled: false,
                on_toggle_game_mode: Some(noop),
                navigation: Some(FooterNavigation {
                    title: SharedString::from("Root"),
                    icon: Some(SharedString::from("app")),
                }),
            },
        )
    }

    fn palette_frame(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let (on_select, on_hover) = self.selection_callbacks(cx);
        let frame = div()
            .relative()
            .flex()
            .flex_col()
            .w(px(BASE_WIDTH))
            .h(px(self.height))
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(FONT_FAMILY)
            .overflow_hidden();

        match self.scene {
            Scene::Main | Scene::List | Scene::Actions | Scene::Confirm | Scene::Toasts => {
                let columns = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .child(views::search_bar(
                        &theme,
                        self.input.clone(),
                        false,
                        None,
                        true,
                    ))
                    .child(views::results_list(
                        Arc::clone(&self.rows),
                        Rc::clone(&self.displays),
                        self.selected,
                        theme,
                        self.icons.clone(),
                        on_select,
                        on_hover,
                        &self.list_scroll,
                        true,
                    ))
                    .child(self.footer());
                let mut frame = frame.child(columns);
                if self.scene == Scene::Actions {
                    frame = frame.child(views::action_panel(
                        &theme,
                        &action_items(),
                        1,
                        None,
                        None,
                        Rc::new(|_, _, _| {}),
                        Rc::new(|_, _, _| {}),
                        &self.action_scroll,
                    ));
                }
                if self.scene == Scene::Confirm {
                    let toggle: ActionCallback = Rc::new(|_, _| {});
                    let resolve: ResolveCallback = Rc::new(|_, _, _| {});
                    frame = frame.child(views::confirm_overlay(
                        &theme,
                        &ConfirmOptions {
                            key: Some("delete-files".into()),
                            message: "Delete 1,234 files?".into(),
                            detail: Some("This cannot be undone.".into()),
                            confirm_label: Some("Delete".into()),
                            cancel_label: Some("Cancel".into()),
                            danger: true,
                        },
                        true,
                        ConfirmFocus::Confirm,
                        None,
                        toggle,
                        resolve,
                    ));
                }
                if self.scene == Scene::Toasts {
                    frame = frame.child(views::toasts(
                        &theme,
                        &[
                            ToastMessage {
                                id: 1,
                                message: "Copied to clipboard".into(),
                                kind: ToastKind::Success,
                                timer: None,
                            },
                            ToastMessage {
                                id: 2,
                                message: "Refresh failed: timeout".into(),
                                kind: ToastKind::Error,
                                timer: None,
                            },
                            ToastMessage {
                                id: 3,
                                message: "Refreshed".into(),
                                kind: ToastKind::Info,
                                timer: None,
                            },
                        ],
                        false,
                    ));
                }
                frame.into_any_element()
            }
            Scene::Grid => {
                let grid = views::results_grid(
                    &theme,
                    &self.rows,
                    &self.displays,
                    self.selected,
                    Some(4),
                    &self.icons,
                    on_select,
                    on_hover,
                    &self.grid_scroll,
                    true,
                );
                frame
                    .child(views::search_bar(
                        &theme,
                        self.input.clone(),
                        false,
                        None,
                        true,
                    ))
                    .child(grid)
                    .child(self.footer())
                    .into_any_element()
            }
            Scene::Detail => {
                let detail = if self.selected == 1 {
                    DetailContent {
                        title: "README.md".into(),
                        detail_markdown: Some(
                            "## Usage\n\nRun **Commandeer** from anywhere.\n\n- Press `Ctrl+Space`\n- Type a command\n\n> Tip: type a file name to find files.".into(),
                        ),
                        preview_text: Some("# README\n\nCommandeer is a command palette.".into()),
                        preview_is_markdown: true,
                        metadata: vec![PaletteMetadata {
                            label: "Kind".into(),
                            value: "Markdown".into(),
                        }],
                        ..Default::default()
                    }
                } else {
                    demo_detail()
                };
                let detail_height = views::detail_pane_height(&detail, BASE_WIDTH);
                let list_height = views::results_list_height(self.rows.len());
                let row = div()
                    .flex()
                    .w_full()
                    .h(px(list_height.max(detail_height)))
                    .child(div().flex_1().min_w(px(0.)).child(views::results_list(
                        Arc::clone(&self.rows),
                        Rc::clone(&self.displays),
                        self.selected,
                        theme,
                        self.icons.clone(),
                        on_select,
                        on_hover,
                        &self.list_scroll,
                        true,
                    )))
                    .child(views::detail_pane(&theme, &detail));
                frame
                    .child(views::search_bar(
                        &theme,
                        self.input.clone(),
                        false,
                        None,
                        true,
                    ))
                    .child(row)
                    .child(self.footer())
                    .into_any_element()
            }
            Scene::Form => {
                let form = self.form.clone().expect("form entity");
                frame.child(form).child(self.footer()).into_any_element()
            }
            Scene::States => frame
                .child(views::search_bar(
                    &theme,
                    self.input.clone(),
                    true,
                    Some(&LivePreview {
                        label: "42".into(),
                        sublabel: Some("6 × 7".into()),
                        copy: "42".into(),
                    }),
                    true,
                ))
                .child(views::state_panel(
                    &theme,
                    views::StateKind::Error,
                    "Something went wrong",
                    Some("Permission denied while reading the file."),
                    false,
                    true,
                ))
                .child(views::breadcrumb(
                    &theme,
                    &[
                        "Settings".to_owned(),
                        "Appearance".to_owned(),
                        "Choose Theme".to_owned(),
                    ],
                ))
                .child(views::state_panel(
                    &theme,
                    views::StateKind::Loading,
                    "Loading commands?",
                    Some("This may take a moment on the first load."),
                    false,
                    true,
                ))
                .child(views::state_panel(
                    &theme,
                    views::StateKind::Empty,
                    "No commands matching ?zzz?",
                    Some("Try fewer words or a different spelling."),
                    false,
                    true,
                ))
                .child(self.footer())
                .into_any_element(),
            Scene::Slider => {
                let entity = cx.entity();
                let on_change: views::SliderChangeCallback = Rc::new(move |value, _window, cx| {
                    entity.update(cx, |this, cx| {
                        this.slider_value = value;
                        cx.notify();
                    });
                });
                frame
                    .child(views::slider_input(
                        &theme,
                        SharedString::from("Opacity"),
                        self.slider_value,
                        0.,
                        100.,
                        5.,
                        "eye",
                        on_change,
                        true,
                    ))
                    .child(self.footer())
                    .into_any_element()
            }
            Scene::Hud => frame
                .bg(theme.opaque_background())
                .child(views::hud(
                    &theme,
                    "Copied to clipboard",
                    Some("copy"),
                    false,
                ))
                .into_any_element(),
            Scene::Icons => {
                let mut grid = div().flex().flex_wrap().gap(px(14.)).p(px(16.));
                for name in views::icon_names() {
                    grid = grid.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .w(px(72.))
                            .p(px(6.))
                            .rounded(px(5.))
                            .bg(theme.background_hover)
                            .child(views::icon(name, 22., theme.foreground))
                            .child(
                                div()
                                    .font_family(theme::font_family_mono())
                                    .text_size(px(9.))
                                    .line_height(px(11.))
                                    .text_color(theme.muted)
                                    .child(name.to_owned()),
                            ),
                    );
                }
                frame.child(grid).into_any_element()
            }
        }
    }
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.palette_frame(cx);
        div()
            .size_full()
            .flex()
            .items_start()
            .justify_center()
            .bg(rgb(0x0c0e16))
            .child(frame)
    }
}

fn parse_auto_close() -> Option<u64> {
    if let Ok(value) = std::env::var("COMMANDEER_GALLERY_AUTO_CLOSE_MS")
        && let Ok(ms) = value.parse::<u64>()
    {
        return Some(ms);
    }
    std::env::args().find_map(|arg| {
        arg.strip_prefix("--auto-close=")
            .and_then(|ms| ms.parse().ok())
    })
}

fn main() -> anyhow::Result<()> {
    let scene_name = std::env::args()
        .skip(1)
        .find(|arg| !arg.starts_with("--"))
        .or_else(|| {
            std::env::args()
                .skip(1)
                .find_map(|arg| arg.strip_prefix("--scene=").map(str::to_owned))
        });
    let scene = Scene::parse(scene_name.as_deref());
    let auto_close = parse_auto_close();
    let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
    gpui::Application::with_platform(Rc::new(platform))
        .with_assets(views::Assets)
        .run(move |cx| {
            views::bind_keys(cx);
            let height = scene_height(scene).ceil();
            let bounds = Bounds::centered(None, size(px(BASE_WIDTH), px(height)), cx);
            let title = format!("Commandeer View Gallery — {scene:?}");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some(SharedString::from(title)),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |_window, cx| cx.new(|cx| Gallery::new(scene, cx)),
            )
            .detach_and_log_err(cx);
            if let Some(ms) = auto_close {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(ms))
                        .await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
    Ok(())
}
