#![cfg(feature = "tui")]

use std::process::Command as ProcessCommand;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::style::{Color, Modifier};
use snip::git::GitAction;
use snip::git::{Branch, RepoState, Status, Unavailable};
use snip::service::{
    CreateOptions, EditOptions, FragmentAddOptions, add_fragment, create_snippet, edit_snippet,
    remove_fragment,
};
use snip::tui::app::types::FragmentGrab;
use snip::tui::app::{App, Effect};
use snip::tui::command::{CommandId, registry};
use snip::tui::editor::{EditOutcome, EditTarget, force_save};
use snip::tui::event::AppEvent;
use snip::tui::highlight::Highlighter;
use snip::tui::icons::IconMode;
use snip::tui::modal::{InputModal, Modal, ModalAction};
use snip::tui::preview::PreviewTarget;
use snip::tui::state::{Pane, SidebarItem, SortMode};
use snip::tui::theme::{Appearance, TuiTheme};
use snip::{
    AppConfig, EditorCwdSetting, GitConfig, Library, TuiConfig, TuiDensitySetting, TuiThemeSetting,
};
use tempfile::TempDir;

fn fixture() -> (TempDir, Library, uuid::Uuid, uuid::Uuid) {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("Tui.sniplib");
    let library = Library::init(&root, Some("TUI fixture")).unwrap();
    let first = create_snippet(
        &library,
        &CreateOptions {
            title: "Alpha Rust".to_owned(),
            folder: Some("Code/Rust".to_owned()),
            tags: vec!["dev".to_owned()],
            language: "rust".to_owned(),
            content: "fn alpha() {}\n".to_owned(),
            note: Some("**Rust** note".to_owned()),
            pinned: true,
            ..CreateOptions::default()
        },
    )
    .unwrap();
    let second = create_snippet(
        &library,
        &CreateOptions {
            title: "Beta Shell".to_owned(),
            folder: Some("Code/Shell".to_owned()),
            tags: vec!["ops".to_owned()],
            language: "bash".to_owned(),
            content: "echo searchable needle\n".to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap();
    (temporary, library, first.id, second.id)
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn git_available() -> bool {
    ProcessCommand::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn git_ok(path: &std::path::Path, arguments: &[&str]) {
    let status = ProcessCommand::new("git")
        .args(["-c", "init.defaultBranch=main"])
        .args(arguments)
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", path.join(".empty-gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(status.success(), "git {} failed", arguments.join(" "));
}

fn init_git_repo(path: &std::path::Path) {
    git_ok(path, &["init"]);
    git_ok(path, &["config", "user.name", "snip CI"]);
    git_ok(path, &["config", "user.email", "ci@example.invalid"]);
}

fn commit_all(path: &std::path::Path, message: &str) {
    git_ok(path, &["add", "-A"]);
    git_ok(path, &["commit", "-m", message]);
}

struct TuiPullPair {
    _temporary: TempDir,
    a: std::path::PathBuf,
    library: Library,
}

impl TuiPullPair {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let a = temporary.path().join("A.sniplib");
        let b = temporary.path().join("B.sniplib");
        let bare = temporary.path().join("origin.git");
        let library_a = Library::init(&a, Some("TUI pull")).unwrap();
        create_snippet(
            &library_a,
            &CreateOptions {
                title: "Initial".to_owned(),
                language: "text".to_owned(),
                content: "initial\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        init_git_repo(&a);
        commit_all(&a, "initial");
        git_ok(
            temporary.path(),
            &["init", "--bare", bare.to_str().unwrap()],
        );
        git_ok(&a, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_ok(&a, &["push", "-u", "origin", "main"]);
        git_ok(
            temporary.path(),
            &["clone", bare.to_str().unwrap(), b.to_str().unwrap()],
        );
        git_ok(&b, &["config", "user.name", "snip CI"]);
        git_ok(&b, &["config", "user.email", "ci@example.invalid"]);
        let library = Library::open(&b).unwrap();
        Self {
            _temporary: temporary,
            a,
            library,
        }
    }

    fn push_remote_snippet(&self, title: &str) {
        create_snippet(
            &Library::open(&self.a).unwrap(),
            &CreateOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: "remote\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        commit_all(&self.a, "remote snippet");
        git_ok(&self.a, &["push"]);
    }
}

fn row_text(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer.cell((x, y)).unwrap().symbol())
        .collect()
}

fn row_text_from(buffer: &ratatui::buffer::Buffer, y: u16, x_start: u16) -> String {
    (x_start..buffer.area.width)
        .map(|x| buffer.cell((x, y)).unwrap().symbol())
        .collect()
}

fn text_x(buffer: &ratatui::buffer::Buffer, y: u16, needle: &str) -> Option<u16> {
    let row = row_text(buffer, y).chars().collect::<Vec<_>>();
    let needle = needle.chars().collect::<Vec<_>>();
    row.windows(needle.len())
        .position(|window| window == needle)
        .map(|index| index as u16)
}

fn text_column(value: &str, needle: &str) -> u16 {
    let byte_index = value.find(needle).expect("text should contain needle");
    value[..byte_index].chars().count() as u16
}

fn text_column_from_end(value: &str, needle: &str) -> u16 {
    let byte_index = value.rfind(needle).expect("text should contain needle");
    value[..byte_index].chars().count() as u16
}

fn right_count_column(value: &str) -> Option<u16> {
    let characters = value.chars().collect::<Vec<_>>();
    let slash = characters.iter().rposition(|character| *character == '/')?;
    let start = characters[..slash]
        .iter()
        .rposition(|character| !character.is_ascii_digit())
        .map_or(0, |index| index + 1);
    Some(start as u16)
}

fn replace_modal_input(app: &mut App, value: &str) {
    let Some(Modal::Input(input)) = app.modal.as_mut() else {
        panic!("expected input modal");
    };
    input.value = value.to_owned();
    input.cursor = value.chars().count();
}

fn select_sidebar_item(app: &mut App, item: SidebarItem) {
    let index = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == item)
        .unwrap();
    app.sidebar.list_state.select(Some(index));
    app.focus = Pane::Sidebar;
}

fn rendered_luminance(color: Color) -> Option<f64> {
    let [red, green, blue] = match color {
        Color::Rgb(red, green, blue) => [red, green, blue],
        Color::Indexed(index @ 16..=231) => {
            const COMPONENTS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let index = index - 16;
            [
                COMPONENTS[usize::from(index / 36)],
                COMPONENTS[usize::from(index % 36 / 6)],
                COMPONENTS[usize::from(index % 6)],
            ]
        }
        Color::Indexed(index @ 232..=255) => {
            let value = 8 + 10 * (index - 232);
            [value, value, value]
        }
        _ => return None,
    };
    let channel = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue))
}

fn rendered_contrast(foreground: Color, background: Color) -> Option<f64> {
    let foreground = rendered_luminance(foreground)?;
    let background = rendered_luminance(background)?;
    Some((foreground.max(background) + 0.05) / (foreground.min(background) + 0.05))
}

#[test]
fn sidebar_toggle_reclaims_space_without_persisting_or_rerouting_clicks() {
    let (temporary, library, _first_id, _second_id) = fixture();
    let config_path = temporary.path().join("config.toml");
    let config_bytes = b"[tui]\ndensity = \"comfortable\"\n";
    std::fs::write(&config_path, config_bytes).unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.config_path = config_path.clone();

    let code_folder = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == SidebarItem::Folder("Code".to_owned()))
        .unwrap();
    app.sidebar.list_state.select(Some(code_folder));
    app.filter.folder = Some("Code".to_owned());
    app.refresh_visible();

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let shown_list_width = app.layout.list.width;

    app.handle_key(key(KeyCode::Char('S')));
    assert!(!app.show_sidebar);
    assert_eq!(app.focus, Pane::List);
    assert_eq!(std::fs::read(&config_path).unwrap(), config_bytes);

    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(app.layout.list.width > shown_list_width);
    assert!(app.layout.sidebar.is_empty());

    app.focus = Pane::Preview;
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.focus, Pane::List);
    app.handle_key(key(KeyCode::Char('h')));
    assert_eq!(app.focus, Pane::List);

    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        8,
        app.layout.list.y + 1,
    ));
    assert_eq!(app.focus, Pane::List);
    assert_eq!(app.filter.folder.as_deref(), Some("Code"));
    assert!(app.selected_id.is_some());
}

#[test]
fn command_palette_fuzzy_match_and_recent_order() {
    let (temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.config_path = temporary.path().join("config.toml");
    app.palette.open();
    app.refresh_palette();
    app.palette.input.value = "gp".to_owned();
    app.palette.input.cursor = 2;
    app.refresh_palette();
    assert!(
        app.palette
            .matches
            .iter()
            .take(3)
            .any(|matched| matched.id == CommandId::GitPush)
    );
    app.palette.input.value = "commit".to_owned();
    app.palette.input.cursor = 6;
    app.refresh_palette();
    let commit = app
        .palette
        .matches
        .iter()
        .position(|matched| matched.id == CommandId::GitCommit)
        .unwrap();
    let message = app
        .palette
        .matches
        .iter()
        .position(|matched| matched.id == CommandId::GitCommitWithMessage)
        .unwrap();
    assert!(commit < message);
    app.palette.input.value = "push".to_owned();
    app.palette.input.cursor = 4;
    app.refresh_palette();
    assert_eq!(app.palette.matches[0].id, CommandId::GitPush);
    app.run_command(CommandId::ViewCycleSort);
    app.run_command(CommandId::ViewToggleDensity);
    app.palette.open();
    app.refresh_palette();
    assert_eq!(app.palette.matches[0].id, CommandId::ViewToggleDensity);
    assert_eq!(app.palette.matches[1].id, CommandId::ViewCycleSort);
}

#[test]
fn view_preference_toggles_only_write_the_injected_config() {
    let (temporary, library, _first, _second) = fixture();
    let config_path = temporary.path().join("config.toml");
    let config = AppConfig {
        tui: Some(TuiConfig {
            density: TuiDensitySetting::Comfortable,
            line_numbers: true,
            simplified_ui: false,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    config.save_to(&config_path).unwrap();
    let mut app = App::new(library, &config).unwrap();
    app.config_path = config_path.clone();

    app.run_command(CommandId::ViewToggleDensity);
    app.run_command(CommandId::ViewToggleLineNumbers);
    app.run_command(CommandId::ViewToggleSimplifiedUi);

    let saved = AppConfig::load_from(&config_path).unwrap();
    let tui = saved
        .tui
        .expect("view preferences should persist TUI config");
    assert_eq!(tui.density, TuiDensitySetting::Compact);
    assert!(!tui.line_numbers);
    assert!(tui.simplified_ui);
    assert!(app.simplified_ui);
}

#[test]
fn git_setting_toggles_only_write_the_injected_config() {
    let (temporary, library, _first, _second) = fixture();
    snip::git::init(library.root()).unwrap();
    let config_path = temporary.path().join("config.toml");
    let config = AppConfig {
        git: Some(GitConfig::default()),
        ..AppConfig::default()
    };
    config.save_to(&config_path).unwrap();
    let mut app = App::new(library, &config).unwrap();
    app.config_path = config_path.clone();

    app.run_command(CommandId::GitToggleAutoPull);

    let saved = AppConfig::load_from(&config_path).unwrap();
    assert!(
        saved
            .git
            .expect("Git settings should persist through the injected config")
            .auto_pull
    );
}

#[test]
fn command_palette_disabled_commands_report_status() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = None;
    assert!(app.run_command(CommandId::SnippetEditContent).is_empty());
    assert_eq!(
        app.status.as_ref().unwrap().level,
        snip::tui::state::StatusLevel::Error
    );
    assert_eq!(app.status.as_ref().unwrap().text, "no snippet selected");
}

#[test]
fn command_palette_handles_input_and_executes_selected_command() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char(':')));
    assert!(app.palette.open);
    for character in "copy id".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    assert!(
        app.palette
            .matches
            .iter()
            .any(|entry| entry.id == CommandId::CopySnippetId)
    );
    let effects = app.handle_key(key(KeyCode::Enter));
    assert!(!app.palette.open);
    assert!(matches!(
        effects.as_slice(),
        [Effect::CopyToClipboard { .. }]
    ));
}

#[test]
fn command_palette_resets_selection_when_the_query_changes() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char(':')));
    for character in "git".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    for _ in 0..3 {
        app.handle_key(key(KeyCode::Down));
    }
    assert_eq!(app.palette.selected, 3);
    app.handle_key(key(KeyCode::Char('p')));
    assert_eq!(app.palette.selected, 0);
    assert_eq!(app.palette.scroll, 0);
    assert_eq!(app.palette.matches[0].id, CommandId::GitPush);
}

#[test]
fn command_palette_shows_position_only_when_results_overflow() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char(':')));
    let backend = TestBackend::new(60, 12);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let palette_count = registry().iter().filter(|command| command.palette).count();
    let first_count = format!("1/{palette_count}");
    assert!((0..12).any(|row| row_text(terminal.backend().buffer(), row).contains(&first_count)));
    for _ in 0..3 {
        app.handle_key(key(KeyCode::Down));
    }
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let selected_count = format!("4/{palette_count}");
    assert!(
        (0..12).any(|row| row_text(terminal.backend().buffer(), row).contains(&selected_count))
    );
    app.palette.input.value = "copy id".to_owned();
    app.palette.input.cursor = "copy id".chars().count();
    app.refresh_palette();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(!(0..12).any(|row| row_text(terminal.backend().buffer(), row).contains("1/1")));
}

#[test]
fn picker_prefers_common_language_aliases_and_the_uncategorized_root() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    for (query, expected) in [("yml", "YAML"), ("ts", "TypeScript"), ("js", "JavaScript")] {
        app.handle_key(key(KeyCode::Char('f')));
        for character in query.chars() {
            app.handle_key(key(KeyCode::Char(character)));
        }
        let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
            panic!("expected language picker");
        };
        assert_eq!(picker.filtered()[0].label, expected, "query: {query}");
        app.handle_key(key(KeyCode::Esc));
    }
    app.handle_key(key(KeyCode::Char('m')));
    for character in "unc".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    assert_eq!(picker.filtered()[0].label, snip::UNCATEGORIZED);
}

#[test]
fn language_picker_matches_cli_language_resolution() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    for language in snip::language::all() {
        for query in language.aliases.iter().copied().chain(language.extension) {
            if query.is_empty() {
                continue;
            }
            let expected = snip::language::info(query).unwrap().canonical_name;
            app.handle_key(key(KeyCode::Char('f')));
            let Some(Modal::Picker(picker)) = app.modal.as_mut() else {
                panic!("expected language picker");
            };
            picker.set_filter(query);
            assert_eq!(picker.filtered()[0].label, expected, "query: {query}");
            app.handle_key(key(KeyCode::Esc));
        }
    }
}

#[test]
fn command_palette_opens_over_help_and_filters_hidden_commands() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char('?')));
    assert!(app.show_help);
    app.handle_key(key(KeyCode::Char(':')));
    assert!(app.palette.open);

    let hidden = std::collections::HashSet::from([CommandId::GitPush]);
    app.palette
        .refresh(&hidden, &app.keymap, app.gui_editor_cmd.as_deref());
    assert!(
        !app.palette
            .matches
            .iter()
            .any(|matched| matched.id == CommandId::GitPush)
    );
}

#[test]
fn command_palette_uses_the_rendered_viewport_on_short_terminals() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char(':')));
    let backend = TestBackend::new(60, 12);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.palette.visible_rows, 7);
    for _ in 0..8 {
        app.handle_key(key(KeyCode::Down));
    }
    assert_eq!(app.palette.selected, 8);
    assert_eq!(app.palette.scroll, 2);
    assert!(
        (app.palette.scroll..app.palette.scroll + app.palette.visible_rows)
            .contains(&app.palette.selected)
    );
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert!(
        row_text(buffer, 11).contains("j/k"),
        "palette must not clear the bottom bar"
    );
}

#[test]
fn command_palette_reclamps_scroll_after_a_terminal_resize() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char(':')));
    let mut large = Terminal::new(TestBackend::new(80, 40)).unwrap();
    large
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.palette.visible_rows, 10);
    for _ in 0..9 {
        app.handle_key(key(KeyCode::Down));
    }
    assert_eq!((app.palette.selected, app.palette.scroll), (9, 0));

    let mut small = Terminal::new(TestBackend::new(60, 10)).unwrap();
    small
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.palette.visible_rows, 5);
    assert_eq!(app.palette.scroll, 5);
    assert!(
        (app.palette.scroll..app.palette.scroll + app.palette.visible_rows)
            .contains(&app.palette.selected)
    );
}

#[test]
fn command_palette_renders_one_result_on_an_extremely_short_terminal() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char(':')));
    let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.palette.visible_rows, 1);
    let rendered = (0..5)
        .map(|row| row_text(terminal.backend().buffer(), row))
        .collect::<String>();
    assert!(rendered.contains("New Snippet"));
}

#[test]
fn git_commands_explain_when_the_git_binary_is_missing() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.git.repo = None;
    app.git.unavailable = Some(Unavailable::BinaryMissing);
    assert!(app.run_command(CommandId::GitPush).is_empty());
    assert_eq!(app.status.as_ref().unwrap().text, "git not found in PATH");
}

#[test]
fn git_commands_explain_when_repository_probe_fails() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.git.repo = None;
    app.git.unavailable = Some(Unavailable::ProbeFailed {
        message: "permission denied".to_owned(),
    });
    assert!(app.run_command(CommandId::GitPush).is_empty());
    assert_eq!(
        app.status.as_ref().unwrap().text,
        "git could not inspect this repository"
    );
}

#[test]
fn navigation_recursive_filter_and_search_work_headlessly() {
    let (_temporary, library, first_id, second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    assert_eq!(app.visible[0].snippet_id, first_id, "pinned snippets lead");

    let code_row = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == SidebarItem::Folder("Code".to_owned()))
        .unwrap();
    app.sidebar.list_state.select(Some(code_row));
    app.handle_key(key(KeyCode::Enter));
    app.focus = Pane::Sidebar;
    assert_eq!(
        app.sidebar.selected().map(|row| &row.item),
        Some(&SidebarItem::Folder("Code".to_owned()))
    );
    assert_eq!(app.visible.len(), 2, "moving applies the folder filter");

    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.focus, Pane::Sidebar);
    assert_eq!(
        app.sidebar.selected().map(|row| &row.item),
        Some(&SidebarItem::Folder("Code/Rust".to_owned()))
    );
    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.visible[0].snippet_id, first_id);

    let code_row = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == SidebarItem::Folder("Code".to_owned()))
        .unwrap();
    app.sidebar.list_state.select(Some(code_row));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.focus, Pane::List);
    assert_eq!(app.visible.len(), 2, "folder filters include descendants");

    app.handle_key(key(KeyCode::Char('/')));
    for ch in "needle".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.visible[0].snippet_id, second_id);
    assert_eq!(
        app.visible[0].excerpt.as_deref(),
        Some("echo searchable needle")
    );
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.focus, Pane::List);
}

#[test]
fn search_stays_in_the_editor_until_accepted_then_remains_visible_and_highlighted() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let late_match = create_snippet(
        &library,
        &CreateOptions {
            title: "Late match".to_owned(),
            language: "text".to_owned(),
            content:
                "This prefix is deliberately too long for the results pane before homebrew-core\n"
                    .to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();

    app.handle_key(key(KeyCode::Char('/')));
    for ch in "BREW".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Up));

    assert!(app.search.active);
    assert_eq!(app.search.query, "BREW");
    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.visible[0].snippet_id, late_match.id);

    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(row_text(terminal.backend().buffer(), 29).contains("BREW"));

    app.handle_key(key(KeyCode::Enter));
    assert!(!app.search.active);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    let buffer = terminal.backend().buffer();
    assert!(row_text(buffer, 0).contains("/BREW"));
    assert!(!row_text(buffer, 29).contains("BREW"));
    let (match_x, match_y) = (app.layout.list.y..app.layout.list.bottom())
        .find_map(|y| text_x(buffer, y, "brew").map(|x| (x, y)))
        .expect("the matching excerpt should be visible in the results list");
    assert!(
        buffer
            .cell((match_x, match_y))
            .unwrap()
            .modifier
            .contains(Modifier::UNDERLINED)
    );
}

#[test]
fn rescan_preserves_selection_by_uuid_after_external_change() {
    let (_temporary, library, _first_id, second_id) = fixture();
    let mut app = App::new(library.clone(), &AppConfig::default()).unwrap();
    let index = app
        .visible
        .iter()
        .position(|row| row.snippet_id == second_id)
        .unwrap();
    app.list_state.select(Some(index));
    app.selected_id = Some(second_id);
    let snippet = app.selected_snippet().unwrap().clone();

    edit_snippet(
        &library,
        &second_id.to_string(),
        &EditOptions {
            content: Some("echo externally changed\n".to_owned()),
            if_hash: Some(snippet.fingerprint),
            ..EditOptions::default()
        },
    )
    .unwrap();
    app.rescan().unwrap();
    assert_eq!(app.selected_id, Some(second_id));
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[0].content,
        "echo externally changed\n"
    );
}

#[test]
fn edit_effect_captures_hash_and_conflict_can_force_save() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library.clone(), &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.list_state.select(Some(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id)
            .unwrap(),
    ));
    app.focus = Pane::List;
    let original_hash = app.selected_snippet().unwrap().fingerprint.clone();
    let effects = app.handle_key(key(KeyCode::Char('e')));
    let Effect::SpawnEditor { mut request, cwd } = effects.into_iter().next().unwrap() else {
        panic!("expected editor effect");
    };
    assert_eq!(cwd, None);
    assert_eq!(request.expected, original_hash);
    request.edited = Some("fn forced() {}\n".to_owned());

    edit_snippet(
        &library,
        &first_id.to_string(),
        &EditOptions {
            content: Some("fn agent() {}\n".to_owned()),
            if_hash: Some(original_hash),
            ..EditOptions::default()
        },
    )
    .unwrap();
    app.handle_editor_outcome(EditOutcome::Conflict(request));
    assert!(matches!(
        app.modal,
        Some(Modal::Confirm(ref modal)) if matches!(modal.action, ModalAction::ForceEdit(_))
    ));
    let effects = app.handle_key(key(KeyCode::Char('y')));
    let Effect::ForceSave(request) = effects.into_iter().next().unwrap() else {
        panic!("expected force-save effect");
    };
    force_save(&library, &request).unwrap();
    app.rescan().unwrap();
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[0].content,
        "fn forced() {}\n"
    );
}

#[test]
fn three_pane_ui_draws_titles_preview_and_status() {
    let (temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.config_path = temporary.path().join("config.toml");
    app.theme = TuiTheme::default_for(Appearance::Light);
    app.theme_source = snip::theme::load("light-default").unwrap();
    app.highlighter = Highlighter::new(&app.theme_source).unwrap();
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Library"));
    assert!(rendered.contains("Snippets"));
    assert!(rendered.contains("Preview"));
    assert!(rendered.contains("Alpha Rust"));
    assert!(rendered.contains("snip"));
    assert!(rendered.contains("TUI fixture › All snippets"));
    assert!(rendered.contains("↓ modified"));
    assert!(rendered.contains("#1/2"));
    assert!(rendered.contains("fragment"));
    assert!(!rendered.contains("fragment 1/1"));
    assert!(rendered.contains("j/k"));
    assert!(rendered.contains(" cmd"));
    assert!(rendered.contains('/'));
    assert!(rendered.contains("Alpha Rust"));
    assert!(rendered.contains("rs"));
    assert!(rendered.contains("1│ fn alpha() {}"));
    let buffer = terminal.backend().buffer();
    let bottom = row_text(buffer, 29);
    assert!(bottom.starts_with(' '));
    assert!(bottom.ends_with(' '));
    assert!(bottom.find("j/k").unwrap() < 10);
    assert!(
        bottom.rfind("create").unwrap() > 60,
        "pane-specific actions should be grouped on the right"
    );
    let nav_key_x = text_column(&bottom, "j/k");
    assert_eq!(
        buffer.cell((nav_key_x, 29)).unwrap().bg,
        app.theme.pill_primary
    );
    let nav_join_x = nav_key_x + 3;
    assert_eq!(buffer.cell((0, 29)).unwrap().symbol(), " ");
    assert_eq!(buffer.cell((0, 29)).unwrap().bg, app.theme.pill_primary);
    assert_eq!(buffer.cell((99, 29)).unwrap().bg, app.theme.pill_secondary);
    assert_eq!(buffer.cell((nav_join_x, 29)).unwrap().symbol(), "\u{e0b4}");
    assert_eq!(
        buffer.cell((nav_join_x, 29)).unwrap().fg,
        app.theme.pill_primary
    );
    assert_eq!(
        buffer.cell((nav_join_x, 29)).unwrap().bg,
        app.theme.pill_secondary
    );
    let action_x = text_column_from_end(&bottom, "create");
    assert_eq!(
        buffer.cell((action_x, 29)).unwrap().bg,
        app.theme.pill_secondary
    );
    let top = row_text(buffer, 0);
    assert!(top.starts_with(' '));
    assert!(top.ends_with(' '));
    let brand_x = text_column(&top, "snip");
    let breadcrumb_x = text_column(&top, "TUI fixture");
    let counts_x = text_column_from_end(&top, "#1/2");
    assert_eq!(
        buffer.cell((brand_x, 0)).unwrap().bg,
        app.theme.pill_primary
    );
    assert_eq!(
        buffer.cell((breadcrumb_x, 0)).unwrap().bg,
        app.theme.pill_secondary
    );
    assert_eq!(
        buffer.cell((counts_x, 0)).unwrap().bg,
        app.theme.pill_primary
    );
    assert_eq!(buffer.cell((0, 0)).unwrap().symbol(), " ");
    assert_eq!(buffer.cell((0, 0)).unwrap().bg, app.theme.pill_primary);
    assert_eq!(buffer.cell((99, 0)).unwrap().bg, app.theme.pill_primary);
    let brand_join_x = brand_x + 5;
    assert_eq!(buffer.cell((brand_join_x, 0)).unwrap().symbol(), "\u{e0b4}");
    assert_eq!(
        buffer.cell((brand_join_x, 0)).unwrap().fg,
        app.theme.pill_primary
    );
    assert_eq!(
        buffer.cell((brand_join_x, 0)).unwrap().bg,
        app.theme.pill_secondary
    );
    assert_eq!(buffer.cell((0, 1)).unwrap().symbol(), "╭");
    assert_eq!(buffer.cell((24, 1)).unwrap().symbol(), "╭");
    assert_eq!(buffer.cell((0, 1)).unwrap().fg, app.theme.accent);
    assert_eq!(buffer.cell((24, 1)).unwrap().fg, app.theme.border);
    assert_eq!(buffer.cell((3, 2)).unwrap().bg, app.theme.selection_bg);
    assert_eq!(buffer.cell((26, 1)).unwrap().symbol(), "S");
    assert_eq!(
        buffer.cell((26, 2)).unwrap().symbol(),
        "r",
        "the badge starts directly below the S in Snippets"
    );
    assert_eq!(buffer.cell((26, 2)).unwrap().bg, app.theme.retained_bg);
    assert_ne!(
        buffer.cell((26, 3)).unwrap().bg,
        app.theme.retained_bg,
        "a retained selection only highlights the title row"
    );
    assert_eq!(buffer.cell((30, 2)).unwrap().symbol(), "A");
    assert_eq!(buffer.cell((30, 3)).unwrap().symbol(), "[");
    assert_eq!(buffer.cell((27, 3)).unwrap().symbol(), "★");
    assert!(row_text_from(buffer, 3, 30).starts_with("[Code > Rust]"));
    assert_eq!(
        buffer.cell((2, 13)).unwrap().symbol(),
        "#",
        "top-level tags should not inherit the folder icon gutter"
    );
    assert_eq!(buffer.cell((2, 1)).unwrap().symbol(), "L");
    assert_eq!(buffer.cell((2, 9)).unwrap().symbol(), "▾");
    assert_eq!(buffer.cell((2, 12)).unwrap().symbol(), "T");
    assert_eq!(buffer.cell((3, 12)).unwrap().symbol(), "a");
    assert_eq!(buffer.cell((2, 13)).unwrap().symbol(), "#");
    assert_eq!(buffer.cell((3, 13)).unwrap().symbol(), " ");
    assert_eq!(buffer.cell((56, 1)).unwrap().symbol(), "P");
    assert_eq!(buffer.cell((56, 2)).unwrap().symbol(), "A");
    assert_eq!(buffer.cell((56, 3)).unwrap().symbol(), "C");
    assert_eq!(buffer.cell((58, 4)).unwrap().symbol(), "f");
    assert_eq!(buffer.cell((56, 5)).unwrap().symbol(), "#");
    let preview_bottom = row_text_from(buffer, 28, 54);
    assert!(preview_bottom.contains("Rust"));
    assert!(preview_bottom.contains("1 line"));

    let metadata = row_text_from(buffer, 3, 54);
    let fragment = row_text_from(buffer, 4, 54);
    let tags = row_text_from(buffer, 5, 54);
    assert!(metadata.contains("Code/Rust · "));
    assert!(!metadata.contains("#dev"));
    assert!(
        fragment.contains("fragment · Fragment"),
        "unexpected fragment row: {fragment:?}"
    );
    assert!(!fragment.contains("  rs"));
    assert!(
        tags.contains("#dev"),
        "preview tags belong on their own row"
    );
    let title_x = 54 + fragment.find("Fragment").unwrap() as u16;
    assert_ne!(
        buffer.cell((title_x, 4)).unwrap().bg,
        app.theme.selection_bg,
        "the active title should not use a filled selection chip"
    );
    assert!(row_text_from(buffer, 2, 54).contains("★ pinned"));
    let preview_start = app.layout.preview_content.y;
    let note_y = (preview_start..preview_start + 12)
        .find(|&y| row_text(buffer, y).contains("Note"))
        .expect("fixture note header should be visible");
    let note_content_y = (note_y + 1..preview_start + 12)
        .find(|&y| row_text(buffer, y).contains("Rust note"))
        .expect("fixture note content should be visible");
    assert_eq!(buffer.cell((56, note_y)).unwrap().symbol(), "N");
    assert_eq!(buffer.cell((56, note_content_y)).unwrap().symbol(), "R");
    assert_eq!(
        buffer.cell((55, note_y)).unwrap().symbol(),
        " ",
        "note prose should align with the Preview title, not the code gutter"
    );
    let preview = (preview_start..preview_start + 12)
        .map(|y| row_text(buffer, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(preview.contains("Note"));
    assert!(!preview.contains("Note  ─"));
    assert!(preview.find("Rust note").unwrap() < preview.find("fn alpha() {}").unwrap());

    app.handle_key(key(KeyCode::Tab));
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer.cell((0, 1)).unwrap().fg, app.theme.border);
    assert_eq!(buffer.cell((24, 1)).unwrap().fg, app.theme.accent);
    assert_eq!(buffer.cell((25, 2)).unwrap().symbol(), " ");
    assert_eq!(buffer.cell((25, 2)).unwrap().bg, app.theme.selection_bg);
    assert_eq!(buffer.cell((26, 3)).unwrap().bg, app.theme.selection_bg);

    app.handle_key(key(KeyCode::Char('N')));
    assert!(!app.show_line_numbers);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!rendered.contains("1│ fn alpha() {}"));
    assert!(rendered.contains("fn alpha() {}"));
    let buffer = terminal.backend().buffer();
    let code_y = app.layout.preview_content.y + 3;
    assert_eq!(app.layout.preview_content.x, 56);
    assert_eq!(buffer.cell((55, code_y)).unwrap().symbol(), " ");
    assert_eq!(buffer.cell((56, code_y)).unwrap().symbol(), "f");

    app.handle_key(key(KeyCode::Char('?')));
    let backend = TestBackend::new(120, 56);
    let mut help_terminal = Terminal::new(backend).unwrap();
    help_terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = help_terminal.backend().buffer();
    let rendered = buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("GLOBAL ("));
    assert!(rendered.contains("Help › Snippet list"));
    assert!(rendered.contains("· Sort: Key ↑"));
}

#[test]
fn simplified_ui_draws_square_caps_without_removing_standard_unicode() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            simplified_ui: true,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    app.theme = TuiTheme::default_for(Appearance::Light);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    let buffer = terminal.backend().buffer();
    let rendered = buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!rendered.contains('\u{e0b4}'));
    assert!(!rendered.contains('\u{e0b6}'));
    assert!(rendered.contains('╭'));
    assert!(rendered.contains('▾'));
    assert!(rendered.contains('★'));

    let bottom = row_text(buffer, 29);
    let nav_join_x = text_column(&bottom, "j/k") + 3;
    assert_eq!(buffer.cell((nav_join_x, 29)).unwrap().symbol(), " ");
    assert_eq!(
        buffer.cell((nav_join_x, 29)).unwrap().bg,
        app.theme.pill_primary
    );

    let top = row_text(buffer, 0);
    let brand_join_x = text_column(&top, "snip") + 5;
    assert_eq!(buffer.cell((brand_join_x, 0)).unwrap().symbol(), " ");
    assert_eq!(
        buffer.cell((brand_join_x, 0)).unwrap().bg,
        app.theme.pill_primary
    );
}

#[test]
fn every_builtin_theme_renders_legible_text_in_every_focus_state() {
    let temporary = tempfile::tempdir().unwrap();
    let library =
        Library::init(&temporary.path().join("Contrast.sniplib"), Some("Contrast")).unwrap();
    let first = create_snippet(
        &library,
        &CreateOptions {
            title: "Contrast fixture".to_owned(),
            folder: Some("Code/Contrast".to_owned()),
            tags: vec!["legibility".to_owned()],
            language: "text".to_owned(),
            content: "plain text\n".to_owned(),
            note: Some("plain note".to_owned()),
            pinned: true,
            ..CreateOptions::default()
        },
    )
    .unwrap();
    for title in ["output-contract", "severity-rubric"] {
        add_fragment(
            &library,
            &first.id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: "first\nsecond\n".to_owned(),
                note: Some("fragment note".to_owned()),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.fragments_expanded = true;
    app.preview_target = PreviewTarget::Fragment(1);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();

    for (name, _) in snip::theme::builtin::THEMES {
        app.theme_source = snip::theme::load(name).unwrap();
        app.theme = TuiTheme::from(&app.theme_source);
        app.highlighter = Highlighter::new(&app.theme_source).unwrap();
        for focus in [Pane::Sidebar, Pane::List, Pane::Preview] {
            app.focus = focus;
            terminal
                .draw(|frame| snip::tui::ui::draw(frame, &mut app))
                .unwrap();
            let buffer = terminal.backend().buffer();
            assert_eq!(app.layout.fragment_rows.len(), 3);
            for y in 0..buffer.area.height {
                for x in 0..buffer.area.width {
                    let cell = buffer.cell((x, y)).unwrap();
                    // Syntax palettes have their own contrast contract. This regression
                    // covers the UI theme roles surrounding the preview, not source code.
                    let syntax_content = x >= app.layout.preview_content.x
                        && x < app.layout.preview_content.right()
                        && y >= app.layout.preview_content.y
                        && y < app.layout.preview_content.bottom();
                    // Powerline caps are same-colour decorative joins, not text.
                    if cell.symbol().trim().is_empty()
                        || matches!(cell.symbol(), "\u{e0b4}" | "\u{e0b6}")
                        || syntax_content
                    {
                        continue;
                    }
                    let Some(value) = rendered_contrast(cell.fg, cell.bg) else {
                        continue;
                    };
                    let graphic = cell
                        .symbol()
                        .chars()
                        .all(|character| ('\u{2500}'..='\u{257f}').contains(&character));
                    // Match the generator floors: body text 4.5, structural rules 3.0,
                    // and deliberately quieter unfocused borders 2.5.
                    let floor = if graphic && cell.fg == app.theme.border {
                        2.5
                    } else if graphic {
                        3.0
                    } else {
                        4.5
                    };
                    assert!(
                        value >= floor,
                        "theme {name}, focus {focus:?}, cell ({x}, {y}) {:?}: {:?} on {:?} is {value:.2} below {floor:.1}",
                        cell.symbol(),
                        cell.fg,
                        cell.bg
                    );
                }
            }
        }
    }
}

#[test]
fn preview_omits_the_tags_row_when_a_snippet_has_no_tags() {
    let (_temporary, library, _first_id, second_id) = fixture();
    let catalog = library.scan().unwrap();
    let snippet = library
        .resolve_snippet(&catalog, &second_id.to_string())
        .unwrap();
    edit_snippet(
        &library,
        &second_id.to_string(),
        &EditOptions {
            tags: Some(Vec::new()),
            if_hash: Some(snippet.fingerprint.clone()),
            ..EditOptions::default()
        },
    )
    .unwrap();

    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let index = app
        .visible
        .iter()
        .position(|row| row.snippet_id == second_id)
        .unwrap();
    app.list_state.select(Some(index));
    app.selected_id = Some(second_id);

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    assert_eq!(
        app.layout.preview_content.y,
        app.layout.preview_fragments.y + 2,
        "a tagless preview has metadata, a rule, then content—without a blank tags row"
    );
}

#[test]
fn arrows_sort_and_mouse_use_the_rendered_layout() {
    let (_temporary, library, first_id, second_id) = fixture();
    create_snippet(
        &library,
        &CreateOptions {
            title: "Aardvark".to_owned(),
            folder: Some("Code/Shell".to_owned()),
            language: "text".to_owned(),
            content: String::new(),
            ..CreateOptions::default()
        },
    )
    .unwrap();
    add_fragment(
        &library,
        &first_id.to_string(),
        &FragmentAddOptions {
            title: "helper.sh".to_owned(),
            language: "bash".to_owned(),
            content: "echo helper\n".to_owned(),
            ..FragmentAddOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();

    app.sort = SortMode::Title;
    app.refresh_visible();
    assert_eq!(app.visible[0].snippet_id, first_id, "pinned remains first");
    let second_title = app
        .catalog
        .snippets
        .iter()
        .find(|snippet| snippet.id == app.visible[1].snippet_id)
        .map(|snippet| snippet.title.as_str());
    assert_eq!(second_title, Some("Aardvark"));
    app.handle_key(key(KeyCode::Char('s')));
    assert_eq!(app.sort, SortMode::Modified);

    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.focus, Pane::List);
    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.focus, Pane::Preview);
    app.handle_key(key(KeyCode::Left));
    assert_eq!(app.focus, Pane::List);
    app.handle_key(key(KeyCode::Left));
    assert_eq!(app.focus, Pane::Sidebar);

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    // Row 9: the sidebar now leads with All / Uncategorized / Trash, then the
    // Filters and Folders headers, before the first folder.
    let _ = app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 8, 9));
    assert_eq!(app.focus, Pane::Sidebar);
    assert_eq!(app.filter.folder.as_deref(), Some("Code"));

    let _ = app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 4));
    assert_eq!(app.focus, Pane::List);
    assert!(app.selected_id.is_some());
    let _ = app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 4));
    assert_eq!(app.focus, Pane::Preview, "second click drills into preview");

    app.selected_id = Some(first_id);
    app.list_state.select(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id),
    );
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    app.fragments_expanded = true;
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let row = app
        .layout
        .fragment_rows
        .iter()
        .find_map(|(y, target)| (*target == PreviewTarget::Fragment(1)).then_some(*y))
        .unwrap();
    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        app.layout.preview_fragments.x,
        row,
    ));
    assert_eq!(app.preview_target, PreviewTarget::Fragment(1));
    let _ = app.handle_mouse(mouse(
        MouseEventKind::ScrollDown,
        app.layout.preview_content.x,
        app.layout.preview_content.y,
    ));
    assert_eq!(app.preview_scroll, 3);
    assert!(
        app.catalog
            .snippets
            .iter()
            .any(|snippet| snippet.id == second_id)
    );
}

#[test]
fn the_fragment_list_costs_one_row_collapsed_and_grows_when_expanded() {
    let (_temporary, library, first_id, _second_id) = fixture();
    for title in ["output-contract", "severity-rubric"] {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "markdown".to_owned(),
                content: "first\nsecond\n".to_owned(),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();

    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.layout.preview_fragments.height, 1);

    app.fragments_expanded = true;
    app.preview_target = PreviewTarget::Fragment(1);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.layout.preview_fragments.height, 4);
    let header = row_text(terminal.backend().buffer(), app.layout.preview_fragments.y);
    assert!(header.contains("[ / ] switch"));
    assert!(!header.contains("collapse"));
    let selected_y = app
        .layout
        .fragment_rows
        .iter()
        .find_map(|(y, target)| (*target == PreviewTarget::Fragment(1)).then_some(*y))
        .unwrap();
    let last_y = app
        .layout
        .fragment_rows
        .iter()
        .find_map(|(y, target)| (*target == PreviewTarget::Fragment(2)).then_some(*y))
        .unwrap();
    assert!(row_text(terminal.backend().buffer(), selected_y).contains("├>"));
    assert!(row_text(terminal.backend().buffer(), last_y).contains("└─"));
}

#[test]
fn equals_and_minus_control_fragments_only_in_the_preview_pane() {
    let (_temporary, library, first_id, _second_id) = fixture();
    add_fragment(
        &library,
        &first_id.to_string(),
        &FragmentAddOptions {
            title: "second".to_owned(),
            language: "text".to_owned(),
            content: "second\n".to_owned(),
            ..FragmentAddOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    select_sidebar_item(&mut app, SidebarItem::Folder("Code".to_owned()));
    let folder_was_expanded = app.sidebar.expanded.contains("Code");

    app.handle_key(key(KeyCode::Char(' ')));
    assert!(!app.fragments_expanded);
    assert_ne!(app.sidebar.expanded.contains("Code"), folder_was_expanded);

    app.focus = Pane::Preview;
    app.handle_key(key(KeyCode::Char(' ')));
    assert!(!app.fragments_expanded);
    app.handle_key(key(KeyCode::Char('=')));
    assert!(app.fragments_expanded);
    app.handle_key(key(KeyCode::Char('=')));
    assert!(app.fragments_expanded);
    app.handle_key(key(KeyCode::Char('-')));
    assert!(!app.fragments_expanded);
}

#[test]
fn a_single_fragment_can_expand_but_an_empty_preview_cannot_toggle() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::Preview;
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let old_fragment_area = app.layout.preview_fragments;
    assert!(row_text(terminal.backend().buffer(), old_fragment_area.y).contains("+ fragment"));

    app.handle_key(key(KeyCode::Char('=')));
    assert!(app.fragments_expanded);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.layout.preview_fragments.height, 2);
    assert!(
        row_text(terminal.backend().buffer(), app.layout.preview_fragments.y)
            .contains("- fragment  1")
    );
    assert_eq!(app.layout.fragment_rows.len(), 1);
    assert_eq!(app.layout.fragment_rows[0].1, PreviewTarget::Fragment(0));

    app.handle_key(key(KeyCode::Char('-')));
    assert!(!app.fragments_expanded);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        old_fragment_area.x,
        old_fragment_area.y,
    ));
    assert!(app.fragments_expanded);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        app.layout.preview_fragments.x,
        app.layout.preview_fragments.y,
    ));
    assert!(!app.fragments_expanded);

    app.selected_id = None;
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(
        app.layout.preview_fragments,
        ratatui::layout::Rect::default()
    );
    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        old_fragment_area.x,
        old_fragment_area.y,
    ));
    assert!(!app.fragments_expanded);
}

#[test]
fn clicking_a_fragment_row_selects_it_and_clicking_the_header_collapses() {
    let (_temporary, library, first_id, _second_id) = fixture();
    for title in ["output-contract", "severity-rubric"] {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "markdown".to_owned(),
                content: "content\n".to_owned(),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.fragments_expanded = true;
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let row = app
        .layout
        .fragment_rows
        .iter()
        .find_map(|(y, target)| (*target == PreviewTarget::Fragment(2)).then_some(*y))
        .unwrap();

    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        app.layout.preview_fragments.x,
        row,
    ));
    assert_eq!(app.preview_target, PreviewTarget::Fragment(2));
    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        app.layout.preview_fragments.x,
        app.layout.preview_fragments.y,
    ));
    assert!(!app.fragments_expanded);
}

#[test]
fn the_expanded_list_scrolls_to_keep_the_selected_fragment_visible() {
    let (_temporary, library, first_id, _second_id) = fixture();
    for index in 2..=20 {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: format!("fragment-{index}"),
                language: "text".to_owned(),
                content: format!("line {index}\n"),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.preview_target = PreviewTarget::Fragment(19);
    app.fragments_expanded = true;
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    assert!(
        app.layout
            .fragment_rows
            .iter()
            .any(|(_, target)| *target == PreviewTarget::Fragment(19))
    );
}

#[test]
fn preview_drag_selection_copies_text_without_line_number_gutter() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    // The fixture renders note title, note, footer, then `1│ fn alpha() {}`.
    let x = app.layout.preview_content.x;
    let y = app.layout.preview_content.y + 3;
    let _ = app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x + 3, y));
    assert!(
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x + 3, y,))
            .is_empty(),
        "a plain click must not copy a single character"
    );
    let _ = app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
    let _ = app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x + 10, y));
    let effects = app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x + 10, y));
    let Effect::CopyToClipboard { text, label } = &effects[0] else {
        panic!("expected automatic clipboard effect");
    };
    assert_eq!(text, "fn alpha");
    assert_eq!(label, "selection");
    assert!(!text.contains('1'));
    assert!(!text.contains('│'));

    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_ne!(buffer.cell((x, y)).unwrap().bg, app.theme.selection_bg);
    assert_eq!(buffer.cell((x + 3, y)).unwrap().bg, app.theme.selection_bg);
}

#[test]
fn preview_expands_tabs_but_copy_content_preserves_source_tabs() {
    let temporary = tempfile::tempdir().unwrap();
    let library = Library::init(&temporary.path().join("Tabs.sniplib"), None).unwrap();
    create_snippet(
        &library,
        &CreateOptions {
            title: "Tabs".to_owned(),
            language: "makefile".to_owned(),
            content: "\tfoo\n".to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let backend = TestBackend::new(100, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    let x = app.layout.preview_content.x;
    let y = app.layout.preview_content.y;
    assert!(row_text_from(terminal.backend().buffer(), y, x).starts_with("1│     foo"));

    let _ = app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
    let _ = app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x + 10, y));
    let effects = app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x + 10, y));
    let Effect::CopyToClipboard { text, label } = &effects[0] else {
        panic!("expected automatic clipboard effect");
    };
    assert_eq!(text, "    foo");
    assert_eq!(label, "selection");

    let effects = app.run_command(CommandId::CopyContent);
    let Effect::CopyToClipboard { text, label } = &effects[0] else {
        panic!("expected content clipboard effect");
    };
    assert_eq!(text, "\tfoo\n");
    assert_eq!(label, "fragment");
}

#[test]
fn help_overlay_accepts_mouse_wheel_scrolling() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char('?')));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    let _ = app.handle_mouse(mouse(MouseEventKind::ScrollDown, 40, 12));
    assert_eq!(app.help.selected, 3);
    let _ = app.handle_mouse(mouse(MouseEventKind::ScrollUp, 40, 12));
    assert_eq!(app.help.selected, 0);
}

#[test]
fn help_panel_renders_at_compact_standard_and_wide_sizes() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char('?')));

    for (width, height) in [(80, 24), (120, 40), (200, 60)] {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| snip::tui::ui::draw(frame, &mut app))
            .unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(
            rendered.contains("Help ›"),
            "missing help title at {width}x{height}"
        );
        assert!(
            rendered.contains("Sort: Key ↑"),
            "missing sort label at {width}x{height}"
        );
    }
}

#[test]
fn help_chrome_tracks_scope_and_sort_without_overlapping_at_eighty_columns() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::Preview;
    app.handle_key(key(KeyCode::Char('?')));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();

    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows = (0..buffer.area.height)
        .map(|y| row_text(buffer, y))
        .collect::<Vec<_>>();
    assert!(
        rows.iter()
            .any(|row| row.contains("Help › Preview · Sort: Key ↑"))
    );
    let footer = rows
        .iter()
        .find(|row| row.contains("[a] All modes"))
        .expect("context help footer");
    assert!(footer.contains("[s] Sort by action"));
    assert!(footer.contains("[/] Filter"));
    let filter_end = text_column(footer, "Filter") + "Filter".chars().count() as u16;
    let count_start =
        right_count_column(footer).unwrap_or_else(|| panic!("missing count in footer: {footer}"));
    assert!(filter_end < count_start, "{footer}");

    app.handle_key(key(KeyCode::Char('a')));
    app.handle_key(key(KeyCode::Char('s')));
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows = (0..buffer.area.height)
        .map(|y| row_text(buffer, y))
        .collect::<Vec<_>>();
    assert!(
        rows.iter()
            .any(|row| row.contains("Help › All modes · Sort: Action ↑"))
    );
    let footer = rows
        .iter()
        .find(|row| row.contains("[a] Preview only"))
        .expect("all-modes help footer");
    assert!(footer.contains("[s] Sort by key"));
    assert!(footer.contains("[/] Filter"));
    let filter_end = text_column(footer, "Filter") + "Filter".chars().count() as u16;
    let count_start =
        right_count_column(footer).unwrap_or_else(|| panic!("missing count in footer: {footer}"));
    assert!(filter_end < count_start, "{footer}");
}

#[test]
fn help_filter_consumes_input_until_it_is_left() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char('?')));
    app.handle_key(key(KeyCode::Char('/')));
    app.handle_key(key(KeyCode::Char('q')));
    assert!(app.show_help);
    assert!(app.help.filtering);
    assert_eq!(app.help.filter.value, "q");

    app.handle_key(key(KeyCode::Esc));
    assert!(app.show_help);
    assert!(!app.help.filtering);
    assert!(app.help.filter.value.is_empty());
    app.handle_key(key(KeyCode::Char('q')));
    assert!(!app.show_help);
}

#[test]
fn wrapped_code_rows_keep_a_blank_line_number_gutter() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let catalog = library.scan().unwrap();
    let snippet = library
        .resolve_snippet(&catalog, &first_id.to_string())
        .unwrap();
    edit_snippet(
        &library,
        &first_id.to_string(),
        &EditOptions {
            content: Some(format!("value=\"{}\"\necho done\n", "a".repeat(70))),
            if_hash: Some(snippet.fingerprint.clone()),
            ..EditOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    let buffer = terminal.backend().buffer();
    let x = app.layout.preview_content.x;
    let first = app.layout.preview_content.y + 3;
    assert_eq!(buffer.cell((x, first)).unwrap().symbol(), "1");
    assert_eq!(buffer.cell((x + 1, first)).unwrap().symbol(), "│");
    for continuation in [first + 1, first + 2] {
        assert_eq!(buffer.cell((x, continuation)).unwrap().symbol(), " ");
        assert_eq!(buffer.cell((x + 1, continuation)).unwrap().symbol(), "│");
    }
    assert_eq!(buffer.cell((x, first + 3)).unwrap().symbol(), "2");
}

#[test]
fn snippet_metadata_mutations_flow_through_modals() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library.clone(), &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('r')));
    replace_modal_input(&mut app, "Renamed Rust");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.selected_snippet().unwrap().title, "Renamed Rust");

    app.handle_key(key(KeyCode::Char('t')));
    replace_modal_input(&mut app, "dev, cli");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.selected_snippet().unwrap().tags, ["dev", "cli"]);

    app.handle_key(key(KeyCode::Char('m')));
    let Some(Modal::Picker(picker)) = app.modal.as_mut() else {
        panic!("expected folder picker");
    };
    picker.selected = picker
        .filtered()
        .iter()
        .position(|folder| folder.value == "Code/Shell")
        .unwrap();
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.selected_snippet().unwrap().folder, "Code/Shell");

    let pinned = app.selected_snippet().unwrap().pinned;
    app.handle_key(key(KeyCode::Char('P')));
    assert_eq!(app.selected_snippet().unwrap().pinned, !pinned);
    app.handle_key(key(KeyCode::Char('L')));
    assert!(app.selected_snippet().unwrap().locked);
    app.handle_key(key(KeyCode::Char('r')));
    assert!(app.modal.is_none());
    assert!(app.status.as_ref().unwrap().text.contains("locked"));
    app.handle_key(key(KeyCode::Char('L')));
    assert!(!app.selected_snippet().unwrap().locked);

    app.handle_key(key(KeyCode::Char('d')));
    assert!(matches!(app.modal, Some(Modal::Confirm(_))));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(
        !app.catalog
            .snippets
            .iter()
            .any(|snippet| snippet.id == first_id)
    );
    assert_eq!(snip::service::trash_entries(&library).unwrap().len(), 1);
}

#[test]
fn git_panel_key_routing_badge_and_missing_binary_gate_work() {
    let temporary = tempfile::tempdir().unwrap();
    let library = Library::init(
        &temporary.path().join("Git panel.sniplib"),
        Some("Git panel"),
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    assert!(matches!(
        app.git.unavailable,
        Some(Unavailable::NotARepository)
    ));

    let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
    app.show_help = true;
    app.handle_key(ctrl_g);
    assert!(app.git.open);
    assert!(!app.show_help);
    app.handle_key(key(KeyCode::Esc));

    app.trash.open = true;
    app.handle_key(ctrl_g);
    assert!(app.git.open);
    assert!(!app.trash.open);

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("This library is not a git repository."));
    assert!(rendered.contains("git init"));
    assert!(rendered.contains("initialize"));
    assert!(matches!(
        app.handle_key(key(KeyCode::Char('i'))).as_slice(),
        [Effect::RunGit(GitAction::Init)]
    ));
    snip::git::init(app.library.root()).unwrap();
    app.reprobe_git();
    assert!(app.git.repo.is_some());
    assert!(app.git.unavailable.is_none());

    app.handle_key(key(KeyCode::Char('r')));
    assert!(app.git.open, "refresh is swallowed by the Git panel");
    app.handle_key(key(KeyCode::Esc));
    assert!(!app.git.open);

    app.git.unavailable = None;
    app.git.status = Some(Status {
        branch: Branch::Named {
            name: "main".to_owned(),
        },
        upstream: Some("origin/main".to_owned()),
        ahead: 1,
        behind: 0,
        staged: 0,
        unstaged: 2,
        untracked: 0,
        conflicted: Vec::new(),
        state: RepoState::Clean,
        head_oid: Some("abcdef123".to_owned()),
        last_commit: None,
        upstream_commit: None,
    });
    app.git.auto_commit_interval = 15;
    app.git.auto_push = true;
    app.git.auto_pull = true;
    app.git.backup_on_quit = true;
    app.git.last_commit_error = Some("previous commit failure".to_owned());
    app.git.last_push_error = Some("previous push failure".to_owned());
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let top = row_text(terminal.backend().buffer(), 0);
    assert!(top.contains("git:main +2 ^1"));

    app.git.open = true;
    app.handle_key(key(KeyCode::Char('a')));
    assert!(app.git.auto_backup_paused);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(row_text(terminal.backend().buffer(), 0).contains("[auto paused]"));
    app.handle_key(key(KeyCode::Char('a')));
    assert!(!app.git.auto_backup_paused);

    // Manual git operations are now dispatched as background tasks.
    // Set up a sender so spawn_git_operation can fire the thread.
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);

    // Helper: drain the background result and restore synthetic status so the
    // next keypress still sees the values we control.
    let drain = |app: &mut App, receiver: &mpsc::Receiver<AppEvent>, status: Status| {
        let AppEvent::GitFinished(result) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected GitFinished");
        };
        assert!(result.manual);
        app.handle_git_task(result);
        app.git.status = Some(status);
    };
    let base_status = || Status {
        branch: Branch::Named {
            name: "main".to_owned(),
        },
        upstream: Some("origin/main".to_owned()),
        ahead: 1,
        behind: 0,
        staged: 0,
        unstaged: 2,
        untracked: 0,
        conflicted: Vec::new(),
        state: RepoState::Clean,
        head_oid: Some("abcdef123".to_owned()),
        last_commit: None,
        upstream_commit: None,
    };

    // backup with unstaged changes
    assert!(app.handle_key(key(KeyCode::Char('b'))).is_empty());
    assert!(app.git.operation_queued);
    drain(&mut app, &receiver, base_status());

    // backup with nothing to commit but ahead > 0
    let mut no_dirty = base_status();
    no_dirty.unstaged = 0;
    app.git.status = Some(no_dirty.clone());
    assert!(app.handle_key(key(KeyCode::Char('b'))).is_empty());
    assert!(app.git.operation_queued);
    drain(&mut app, &receiver, base_status());

    // backup with ahead=0 and nothing dirty — still dispatched (backup() handles as no-op)
    let mut nothing = base_status();
    nothing.unstaged = 0;
    nothing.ahead = 0;
    app.git.status = Some(nothing);
    assert!(app.handle_key(key(KeyCode::Char('b'))).is_empty());
    assert!(app.git.operation_queued);
    drain(&mut app, &receiver, base_status());

    // commit
    assert!(app.handle_key(key(KeyCode::Char('c'))).is_empty());
    assert!(app.git.operation_queued);
    drain(&mut app, &receiver, base_status());

    // push
    assert!(app.handle_key(key(KeyCode::Char('p'))).is_empty());
    assert!(app.git.operation_queued);
    drain(&mut app, &receiver, base_status());

    // custom commit message via modal
    app.handle_key(key(KeyCode::Char('C')));
    let Some(Modal::Input(message)) = app.modal.as_ref() else {
        panic!("custom Git message should open an input modal");
    };
    assert!(message.value.starts_with("snip backup:"));
    replace_modal_input(&mut app, "custom backup");
    assert!(app.handle_key(key(KeyCode::Enter)).is_empty());
    assert!(app.git.operation_queued);
    drain(&mut app, &receiver, base_status());

    app.git.push_in_flight = true;
    app.git.push_attempted_at = Some(Instant::now() - Duration::from_secs(181));
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(row_text(terminal.backend().buffer(), 0).contains(">>"));
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("WORKTREE"));
    assert!(rendered.contains("AUTOMATION"));
    assert!(rendered.contains("commit every 15 min"));
    assert!(rendered.contains("push after commit"));
    assert!(rendered.contains("pull on start"));
    assert!(rendered.contains("background push stalled"));
    assert!(rendered.contains("previous commit failure"));
    assert!(rendered.contains("previous push failure"));
    assert!(rendered.contains("origin/main"));
    assert!(rendered.contains("backup"));
    assert!(rendered.contains("message"));

    for width in [58, 50, 40] {
        let backend = TestBackend::new(width, 32);
        let mut narrow_console = Terminal::new(backend).unwrap();
        narrow_console
            .draw(|frame| snip::tui::ui::draw(frame, &mut app))
            .unwrap();
        let rendered = narrow_console
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        for action in ["backup", "fetch", "on quit", "message", "close"] {
            assert!(
                rendered.contains(action),
                "{action} footer action was clipped at {width} columns"
            );
        }
    }
    app.git.open = false;

    let narrow_backend = TestBackend::new(59, 24);
    let mut narrow = Terminal::new(narrow_backend).unwrap();
    narrow
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    assert!(!row_text(narrow.backend().buffer(), 0).contains("git:main"));

    let status = app.git.status.as_mut().unwrap();
    status.state = RepoState::Merging;
    status.conflicted = vec!["one/snippet.toml".to_owned(), "two/snippet.toml".to_owned()];
    app.git.open = true;
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("conflicts in 2 files"));
    assert!(
        rendered.contains("refresh"),
        "dynamic height must keep the footer visible in attention states"
    );
    app.git.open = false;

    app.git.status = None;
    app.git.unavailable = Some(Unavailable::ProbeFailed {
        message: "cannot execute git".to_owned(),
    });
    app.handle_key(ctrl_g);
    assert!(app.git.open);
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Git could not inspect this library."));
    assert!(rendered.contains("cannot execute git"));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

    app.git.status = None;
    app.git.unavailable = Some(Unavailable::BinaryMissing);
    app.handle_key(ctrl_g);
    assert!(!app.git.open);
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("git not found in PATH")
    );
}

fn link_gist(app: &mut App, snippet_id: uuid::Uuid) {
    let snippet = app
        .catalog
        .snippets
        .iter()
        .find(|snippet| snippet.id == snippet_id)
        .expect("snippet should be in the catalog");
    let description = snippet.title.clone();
    let payload = snip::gist::payload::build(
        snippet,
        &description,
        &snip::gist::PayloadOptions {
            include_notes: false,
            include_readme: true,
        },
    )
    .unwrap();
    let digest = snip::gist::payload::digest(&payload);
    let record = snip::domain::RemoteRecord {
        kind: "gist".to_owned(),
        host: "github.com".to_owned(),
        id: "5b0e0062eb8e9654adad7bb1d81cc75f".to_owned(),
        url: "https://gist.github.com/octocat/5b0e0062eb8e9654adad7bb1d81cc75f".to_owned(),
        public: false,
        description: Some(description),
        files: payload.files.keys().cloned().collect(),
        include_notes: false,
        include_readme: true,
        pushed_at: Some("2026-08-01T10:00:00Z".to_owned()),
        pushed_digest: Some(digest),
        extra: toml::Table::new(),
    };
    let manifest_path = snippet.package_path.join("snippet.toml");
    let mut manifest: toml::Value =
        toml::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    if manifest.get("remotes").is_none() {
        manifest
            .as_table_mut()
            .unwrap()
            .insert("remotes".to_owned(), toml::Value::Array(vec![]));
    }
    let remotes = manifest.get_mut("remotes").unwrap().as_array_mut().unwrap();
    remotes.push(toml::Value::try_from(&record).unwrap());
    std::fs::write(manifest_path, toml::to_string(&manifest).unwrap()).unwrap();
}

fn ctrl_s() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)
}

#[test]
fn gist_panel_opens_closes_and_renders_state_b_without_spawning() {
    let (_temporary, library, first_id, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);

    assert!(!app.gist.open);
    app.handle_key(ctrl_s());
    assert!(app.gist.open, "Ctrl-s opens the gist panel");

    let backend = TestBackend::new(64, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("not published"));
    assert!(rendered.contains("publish as a secret gist"));
    assert!(rendered.contains("publish as a public gist"));
    assert!(rendered.contains("link an existing gist"));
    assert!(rendered.contains("close"));

    app.handle_key(ctrl_s());
    assert!(!app.gist.open, "Ctrl-s a second time closes the gist panel");
}

#[test]
fn gist_panel_renders_state_c_with_url_and_clean_state() {
    let (_temporary, library, first_id, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    link_gist(&mut app, first_id);
    app.rescan().unwrap();
    app.selected_id = Some(first_id);

    app.handle_key(ctrl_s());
    assert!(app.gist.open);
    let backend = TestBackend::new(64, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("gist.github.com/octocat/5b0e0"));
    assert!(rendered.contains("secret"));
    assert!(rendered.contains("state       clean"));
    assert!(rendered.contains("update the gist"));
    assert!(rendered.contains("copy link"));
    assert!(rendered.contains("open in browser"));
    assert!(rendered.contains("unlink"));
    assert!(rendered.contains("check it still exists"));
    // Visibility is fixed at creation, so the public verb is state B only.
    assert!(!rendered.contains("publish as a public gist"));
}

#[test]
fn gist_and_git_consoles_are_mutually_exclusive() {
    let (_temporary, library, _first, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();

    app.handle_key(ctrl_s());
    assert!(app.gist.open);
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(
        !app.gist.open,
        "Ctrl-g closes the gist panel and opens the git console"
    );
    assert!(app.git.open);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.git.open);

    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(app.git.open);
    app.handle_key(ctrl_s());
    assert!(
        app.gist.open,
        "Ctrl-s opens the gist panel and closes the git console"
    );
    assert!(!app.git.open);
}

#[test]
fn gist_panel_shows_unavailable_state_after_a_failed_binary() {
    let (_temporary, library, first_id, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.gist.unavailable = Some(snip::gist::gh::Unavailable::BinaryMissing);

    app.handle_key(ctrl_s());
    let backend = TestBackend::new(64, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("gh was not found in PATH."));
    assert!(rendered.contains("snip publishes gists through the GitHub CLI."));
    assert!(rendered.contains("gh auth login"));
    assert!(rendered.contains("gh auth refresh -h github.com -s gist"));
}

#[test]
fn gist_commands_refuse_while_a_background_operation_is_in_flight() {
    let (_temporary, library, first_id, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.gist.in_flight = true;
    assert!(app.run_command(CommandId::GistPush).is_empty());
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("a background gist operation is running")
    );
}

#[test]
fn gist_finished_clears_unavailability_and_refreshes_the_catalog() {
    let (_temporary, library, first_id, _second) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.gist.unavailable = Some(snip::gist::gh::Unavailable::NotAuthenticated);
    app.handle_gist_task(snip::tui::event::GistTaskResult {
        action: "push",
        outcome: Ok("gist created".to_owned()),
    });
    assert!(app.gist.unavailable.is_none());
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("gist created")
    );
}

#[test]
fn quit_backup_waits_for_its_git_effect_to_finish() {
    if !git_available() {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("Quit backup.sniplib");
    let library = Library::init(&root, Some("Quit backup")).unwrap();
    init_git_repo(&root);
    let repo = snip::git::probe(library.root()).unwrap();
    snip::git::commit(&repo, "initial").unwrap();

    // Create a genuinely dirty file so refresh_git (called by request_quit)
    // still sees committable changes after re-reading the real status.
    std::fs::write(root.join("dirty.txt"), "uncommitted\n").unwrap();

    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);
    app.git.backup_on_quit = true;
    app.git.unavailable = None;
    app.git.repo = Some(repo);
    app.refresh_git();

    assert!(app.handle_key(key(KeyCode::Char('q'))).is_empty());
    assert!(app.pending_quit);
    assert!(!app.should_quit);
    assert!(app.git.operation_queued);

    let AppEvent::GitFinished(result) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected GitFinished");
    };
    assert!(result.manual);
    app.handle_git_task(result);
    assert!(app.should_quit);
    assert!(!app.git.operation_queued);
}

#[test]
fn quit_backup_runs_for_a_clean_worktree_with_unpushed_commits() {
    if !git_available() {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("Clean ahead.sniplib");
    let bare = temporary.path().join("origin.git");
    let library = Library::init(&root, Some("Clean ahead")).unwrap();
    init_git_repo(&root);
    let repo = snip::git::probe(library.root()).unwrap();
    snip::git::commit(&repo, "initial").unwrap();
    git_ok(
        temporary.path(),
        &["init", "--bare", bare.to_str().unwrap()],
    );
    git_ok(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_ok(&root, &["push", "-u", "origin", "main"]);

    // Commit on top of the pushed history, then leave the worktree clean:
    // this is the "nothing to commit, but ahead > 0" branch of check_backup,
    // distinct from the dirty-worktree case covered above.
    let mut tags = std::fs::read_to_string(root.join("tags.toml")).unwrap();
    tags.push_str("\n# ahead\n");
    std::fs::write(root.join("tags.toml"), tags).unwrap();
    snip::git::commit(&repo, "ahead of origin").unwrap();

    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);
    app.git.backup_on_quit = true;
    app.git.unavailable = None;
    app.git.repo = Some(repo);
    app.refresh_git();
    let status_before = app.git.status.clone().unwrap();
    assert_eq!(status_before.unstaged, 0);
    assert_eq!(status_before.staged, 0);
    assert_eq!(status_before.untracked, 0);
    assert_eq!(status_before.ahead, 1);

    assert!(app.handle_key(key(KeyCode::Char('q'))).is_empty());
    assert!(app.pending_quit);
    assert!(!app.should_quit);
    assert!(app.git.operation_queued);

    let AppEvent::GitFinished(result) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected GitFinished");
    };
    assert!(result.manual);
    assert!(matches!(
        result.outcome,
        Ok(ref outcome) if outcome.pushed && !outcome.committed
    ));
    // A stale banner from an earlier automatic push failure must not survive a
    // successful manual push.
    app.git.last_push_error = Some("background push failed earlier".to_owned());
    app.handle_git_task(result);
    assert!(app.should_quit);
    assert_eq!(app.git.status.as_ref().unwrap().ahead, 0);
    assert!(app.git.last_push_error.is_none());
}

#[test]
fn auto_commit_honors_interlocks_and_lock_contention() {
    if !git_available() {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("Automatic.sniplib");
    let library = Library::init(&root, Some("Automatic")).unwrap();
    init_git_repo(&root);
    let repo = snip::git::probe(library.root()).unwrap();
    snip::git::commit(&repo, "initial").unwrap();
    let config = AppConfig {
        git: Some(GitConfig {
            auto_commit_interval: 1,
            backup_on_quit: false,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library.clone(), &config).unwrap();

    let tags_path = root.join("tags.toml");
    let mut tags = std::fs::read_to_string(&tags_path).unwrap();
    tags.push_str("\n# automatic\n");
    std::fs::write(&tags_path, tags).unwrap();
    app.refresh_git();
    app.git
        .status
        .as_mut()
        .unwrap()
        .last_commit
        .as_mut()
        .unwrap()
        .timestamp -= 120;

    app.git.operation_queued = true;
    app.tick_auto_backup();
    assert!(snip::git::status(&repo).unwrap().dirty_count() > 0);
    app.git.operation_queued = false;

    app.modal = Some(Modal::Input(InputModal::new(
        "Editing",
        "",
        ModalAction::GitCommit,
    )));
    app.tick_auto_backup();
    assert!(snip::git::status(&repo).unwrap().dirty_count() > 0);
    app.modal = None;

    let library_lock = library.lock().unwrap();
    app.tick_auto_backup();
    assert!(app.git.last_commit_error.is_none());
    assert!(app.status.is_none());
    drop(library_lock);

    app.git.last_push_error = Some("previous push failure".to_owned());
    app.git.auto_attempted_at = None;
    app.tick_auto_backup();
    assert_eq!(snip::git::status(&repo).unwrap().dirty_count(), 0);
    assert!(app.git.last_commit_error.is_none());
    assert_eq!(
        app.git.last_push_error.as_deref(),
        Some("previous push failure")
    );
}

#[test]
fn auto_push_requires_an_opted_in_sender_and_blocks_manual_git_while_running() {
    if !git_available() {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let library = Library::init(
        &temporary.path().join("Push guards.sniplib"),
        Some("Push guards"),
    )
    .unwrap();
    init_git_repo(library.root());
    let repo = snip::git::probe(library.root()).unwrap();
    snip::git::commit(&repo, "initial").unwrap();
    let config = AppConfig {
        git: Some(GitConfig {
            auto_commit_interval: 1,
            auto_push: true,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    app.git.status = Some(Status {
        branch: Branch::Named {
            name: "main".to_owned(),
        },
        upstream: Some("origin/main".to_owned()),
        ahead: 1,
        behind: 0,
        staged: 0,
        unstaged: 0,
        untracked: 0,
        conflicted: Vec::new(),
        state: RepoState::Clean,
        head_oid: Some("abcdef123".to_owned()),
        last_commit: None,
        upstream_commit: None,
    });

    app.tick_auto_backup();
    assert!(!app.git.push_in_flight);
    assert!(app.git.push_attempted_at.is_none());

    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);
    app.git.auto_push = false;
    app.tick_auto_backup();
    assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(app.git.push_attempted_at.is_none());

    app.git.auto_push = true;
    app.git.push_in_flight = true;
    app.tick_auto_backup();
    assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());

    app.git.open = true;
    assert!(app.handle_key(key(KeyCode::Char('p'))).is_empty());
    assert!(app.handle_key(key(KeyCode::Char('C'))).is_empty());
    assert!(app.modal.is_none());
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("a background push is running")
    );

    app.git.open = false;
    app.status = None;
    assert!(app.handle_key(key(KeyCode::Char('q'))).is_empty());
    assert!(app.pending_quit);
    assert!(!app.should_quit);
    assert!(!app.git.operation_queued);
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("finishing background push…")
    );
    app.git.push_in_flight = false;
    assert!(app.handle_key(key(KeyCode::Char('q'))).is_empty());
    assert!(app.should_quit);
}

#[test]
fn manual_pull_key_runs_in_background_and_rescans_the_catalog() {
    if !git_available() {
        return;
    }
    let pair = TuiPullPair::new();
    pair.push_remote_snippet("Pulled into view");
    let mut app = App::new(pair.library, &AppConfig::default()).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);
    app.git.open = true;

    assert!(app.handle_key(key(KeyCode::Char('l'))).is_empty());
    assert!(app.git.pull_in_flight);
    assert!(app.git.operation_queued);
    let AppEvent::GitFinished(result) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected pull result");
    };
    assert!(result.manual);
    assert!(matches!(result.outcome, Ok(ref outcome) if outcome.pulled == 1));
    app.handle_git_task(result);

    assert!(!app.git.pull_in_flight);
    assert!(!app.git.operation_queued);
    assert!(
        app.catalog
            .snippets
            .iter()
            .any(|snippet| snippet.title == "Pulled into view")
    );
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("pulled 1 commit")
    );
}

#[test]
fn startup_auto_pull_reports_changes_and_rescans_the_catalog() {
    if !git_available() {
        return;
    }
    let pair = TuiPullPair::new();
    pair.push_remote_snippet("Automatic arrival");
    let config = AppConfig {
        git: Some(GitConfig {
            auto_pull: true,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(pair.library, &config).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);

    app.spawn_auto_pull();
    assert!(app.git.pull_in_flight);
    let AppEvent::GitFinished(result) = receiver.recv_timeout(Duration::from_secs(15)).unwrap()
    else {
        panic!("expected automatic pull result");
    };
    assert!(!result.manual);
    app.handle_git_task(result);

    assert!(
        app.catalog
            .snippets
            .iter()
            .any(|snippet| snippet.title == "Automatic arrival")
    );
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("pulled 1 commit")
    );
}

#[test]
fn startup_auto_pull_silently_skips_a_dirty_worktree() {
    if !git_available() {
        return;
    }
    let pair = TuiPullPair::new();
    pair.push_remote_snippet("Must wait");
    let tags = pair.library.root().join("tags.toml");
    let mut content = std::fs::read_to_string(&tags).unwrap();
    content.push_str("\n# dirty\n");
    std::fs::write(tags, content).unwrap();
    let config = AppConfig {
        git: Some(GitConfig {
            auto_pull: true,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(pair.library, &config).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);

    app.spawn_auto_pull();
    assert!(!app.git.pull_in_flight);
    assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(app.status.is_none());
}

#[test]
fn pull_in_flight_blocks_git_actions_and_quit_with_pull_specific_messages() {
    let temporary = tempfile::tempdir().unwrap();
    let library = Library::init(
        &temporary.path().join("Pull guard.sniplib"),
        Some("Pull guard"),
    )
    .unwrap();
    init_git_repo(library.root());
    commit_all(library.root(), "initial");
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.git.pull_in_flight = true;
    app.git.open = true;

    assert!(app.handle_key(key(KeyCode::Char('b'))).is_empty());
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("a background pull is running")
    );
    app.git.open = false;
    app.status = None;
    assert!(app.handle_key(key(KeyCode::Char('q'))).is_empty());
    assert!(app.pending_quit);
    assert!(!app.should_quit);
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("finishing background pull…")
    );
}

#[test]
fn background_push_reports_success_and_advances_a_bare_remote() {
    if !git_available() {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("Background push.sniplib");
    let bare = temporary.path().join("origin.git");
    let library = Library::init(&root, Some("Background push")).unwrap();
    init_git_repo(&root);
    let repo = snip::git::probe(&root).unwrap();
    snip::git::commit(&repo, "initial").unwrap();
    git_ok(
        temporary.path(),
        &["init", "--bare", bare.to_str().unwrap()],
    );
    git_ok(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_ok(&root, &["push", "-u", "origin", "main"]);
    let mut tags = std::fs::read_to_string(root.join("tags.toml")).unwrap();
    tags.push_str("\n# ahead\n");
    std::fs::write(root.join("tags.toml"), tags).unwrap();
    snip::git::commit(&repo, "background push target").unwrap();

    let config = AppConfig {
        git: Some(GitConfig {
            auto_commit_interval: 1,
            auto_push: true,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);
    app.tick_auto_backup();
    assert!(app.git.push_in_flight);

    let event = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    let AppEvent::GitFinished(result) = event else {
        panic!("expected background Git result");
    };
    assert!(matches!(
        result.outcome,
        Ok(ref outcome) if outcome.pushed && !outcome.committed
    ));
    app.git.last_commit_error = Some("automatic commit is still failing".to_owned());
    app.status = None;
    app.handle_git_task(result);
    assert!(!app.git.push_in_flight);
    assert_eq!(app.git.status.as_ref().unwrap().ahead, 0);
    assert!(app.status.is_none());
    assert!(app.git.last_push_error.is_none());
    assert_eq!(
        app.git.last_commit_error.as_deref(),
        Some("automatic commit is still failing")
    );

    let remote_head = ProcessCommand::new("git")
        .args([
            "--git-dir",
            bare.to_str().unwrap(),
            "log",
            "-1",
            "--format=%s",
        ])
        .output()
        .unwrap();
    assert!(remote_head.status.success());
    assert_eq!(
        String::from_utf8_lossy(&remote_head.stdout).trim(),
        "background push target"
    );
}

#[test]
fn repeated_background_push_failures_emit_only_one_error_transition() {
    if !git_available() {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("Failed background push.sniplib");
    let bare = temporary.path().join("origin.git");
    let missing = temporary.path().join("missing.git");
    let library = Library::init(&root, Some("Failed background push")).unwrap();
    init_git_repo(&root);
    let repo = snip::git::probe(&root).unwrap();
    snip::git::commit(&repo, "initial").unwrap();
    git_ok(
        temporary.path(),
        &["init", "--bare", bare.to_str().unwrap()],
    );
    git_ok(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_ok(&root, &["push", "-u", "origin", "main"]);
    git_ok(
        &root,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );
    let mut tags = std::fs::read_to_string(root.join("tags.toml")).unwrap();
    tags.push_str("\n# cannot push\n");
    std::fs::write(root.join("tags.toml"), tags).unwrap();
    snip::git::commit(&repo, "unpushable").unwrap();

    let config = AppConfig {
        git: Some(GitConfig {
            auto_commit_interval: 1,
            auto_push: true,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender);

    app.tick_auto_backup();
    let AppEvent::GitFinished(first) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected failed push result");
    };
    assert!(first.outcome.is_err());
    app.handle_git_task(first);
    assert!(
        app.status
            .as_ref()
            .is_some_and(|status| status.text.contains("background push failed"))
    );
    assert!(app.git.last_push_error.is_some());

    app.status = None;
    app.git.push_attempted_at = None;
    app.tick_auto_backup();
    let AppEvent::GitFinished(second) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected repeated failed push result");
    };
    app.handle_git_task(second);
    assert!(app.status.is_none());
    assert!(!app.git.push_in_flight);
}

#[test]
fn sidebar_folder_and_tag_management_reports_service_errors_in_modal() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();

    select_sidebar_item(&mut app, SidebarItem::All);
    app.handle_key(key(KeyCode::Char('n')));
    replace_modal_input(&mut app, "Empty");
    app.handle_key(key(KeyCode::Enter));
    assert!(app.catalog.folders.contains(&"Empty".to_owned()));

    select_sidebar_item(&mut app, SidebarItem::Folder("Empty".to_owned()));
    app.handle_key(key(KeyCode::Char('r')));
    replace_modal_input(&mut app, "Renamed Empty");
    app.handle_key(key(KeyCode::Enter));
    assert!(app.catalog.folders.contains(&"Renamed Empty".to_owned()));

    select_sidebar_item(&mut app, SidebarItem::Folder("Renamed Empty".to_owned()));
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(!app.catalog.folders.contains(&"Renamed Empty".to_owned()));

    select_sidebar_item(&mut app, SidebarItem::Folder("Code/Rust".to_owned()));
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(matches!(
        app.modal,
        Some(Modal::Confirm(ref modal)) if modal.error.as_deref().is_some_and(|error| error.contains("not empty"))
    ));
    app.handle_key(key(KeyCode::Esc));

    select_sidebar_item(&mut app, SidebarItem::Tag("dev".to_owned()));
    app.handle_key(key(KeyCode::Char('r')));
    replace_modal_input(&mut app, "craft");
    app.handle_key(key(KeyCode::Enter));
    assert!(app.modal.is_none(), "rename failed: {:?}", app.modal);
    assert!(
        app.catalog.tags.contains(&"craft".to_owned()),
        "catalog tags: {:?}",
        app.catalog.tags
    );
    select_sidebar_item(&mut app, SidebarItem::Tag("craft".to_owned()));
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(!app.catalog.tags.contains(&"craft".to_owned()));
}

#[test]
fn create_wizard_uses_defaults_and_opens_the_new_fragment_editor() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        default_language: Some("python".to_owned()),
        default_folder: Some("Code/Rust".to_owned()),
        default_tags: vec!["generated".to_owned()],
        editor_cwd: Some(EditorCwdSetting::Snippet),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('n')));
    replace_modal_input(&mut app, "Generated helper");
    app.handle_key(key(KeyCode::Enter));
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    assert_eq!(picker.selected_value().as_deref(), Some("Code/Rust"));
    app.handle_key(key(KeyCode::Enter));
    let Some(Modal::Picker(language)) = app.modal.as_ref() else {
        panic!("expected language picker");
    };
    assert_eq!(language.selected_value().as_deref(), Some("python"));
    assert!(language.allow_custom);
    let effects = app.handle_key(key(KeyCode::Enter));
    let Effect::SpawnEditor { request, cwd } = effects.into_iter().next().unwrap() else {
        panic!("expected editor for newly created snippet");
    };
    assert!(matches!(request.target, EditTarget::Content { .. }));
    assert_eq!(request.original, "");
    assert_eq!(request.suffix, "py");
    let created = app.selected_snippet().unwrap();
    assert_eq!(cwd.as_deref(), Some(created.package_path.as_path()));
    assert_eq!(created.title, "Generated helper");
    assert_eq!(created.folder, "Code/Rust");
    assert_eq!(created.tags, ["generated"]);
}

#[test]
fn fragment_editor_cwd_resolves_content_note_and_readme_directories() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let config = AppConfig {
        editor_cwd: Some(EditorCwdSetting::Fragment),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    app.focus = Pane::List;
    app.selected_id = Some(first_id);
    app.list_state.select(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id),
    );
    let snippet = app.selected_snippet().unwrap();
    let package = snippet.package_path.clone();
    let fragments = snippet.loaded_fragments[0]
        .absolute_path
        .parent()
        .unwrap()
        .to_path_buf();

    let Effect::SpawnEditor { cwd, .. } = app
        .handle_key(key(KeyCode::Char('e')))
        .into_iter()
        .next()
        .unwrap()
    else {
        panic!("expected content editor");
    };
    assert_eq!(cwd.as_deref(), Some(fragments.as_path()));

    let Effect::SpawnEditor { cwd, .. } = app
        .handle_key(key(KeyCode::Char('E')))
        .into_iter()
        .next()
        .unwrap()
    else {
        panic!("expected note editor");
    };
    assert_eq!(cwd.as_deref(), Some(package.join("notes").as_path()));

    let Effect::SpawnEditor { cwd, .. } = app
        .handle_key(key(KeyCode::Char('R')))
        .into_iter()
        .next()
        .unwrap()
    else {
        panic!("expected README editor");
    };
    assert_eq!(cwd.as_deref(), Some(package.as_path()));
}

#[test]
fn fragment_editor_cwd_for_a_missing_note_falls_back_when_notes_directory_is_missing() {
    let (_temporary, library, _first_id, second_id) = fixture();
    let config = AppConfig {
        editor_cwd: Some(EditorCwdSetting::Fragment),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    app.focus = Pane::List;
    app.selected_id = Some(second_id);
    app.list_state.select(
        app.visible
            .iter()
            .position(|row| row.snippet_id == second_id),
    );
    let snippet = app.selected_snippet().unwrap();
    assert!(snippet.loaded_fragments[0].note.is_none());
    let package = snippet.package_path.clone();
    let notes = package.join("notes");

    let Effect::SpawnEditor { cwd, .. } = app
        .handle_key(key(KeyCode::Char('E')))
        .into_iter()
        .next()
        .unwrap()
    else {
        panic!("expected note editor");
    };
    assert_eq!(cwd.as_deref(), Some(notes.as_path()));

    std::fs::remove_dir(&notes).unwrap();
    let Effect::SpawnEditor { cwd, .. } = app
        .handle_key(key(KeyCode::Char('E')))
        .into_iter()
        .next()
        .unwrap()
    else {
        panic!("expected note editor");
    };
    assert_eq!(cwd.as_deref(), Some(package.as_path()));
}

#[test]
fn create_language_picker_accepts_aliases_and_custom_values() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('n')));
    replace_modal_input(&mut app, "Typed helper");
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(key(KeyCode::Enter));
    for character in "ts".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected language picker");
    };
    assert_eq!(picker.selected_value().as_deref(), Some("typescript"));

    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Backspace));
    for character in "my-dsl".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected language picker");
    };
    assert_eq!(picker.selected, 0);
    assert_eq!(picker.selected_value().as_deref(), Some("my-dsl"));
}

#[test]
fn edit_language_keeps_manifest_file_badge_and_preview_in_sync() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    let old_path = app.selected_snippet().unwrap().loaded_fragments[0]
        .absolute_path
        .clone();

    app.handle_key(key(KeyCode::Char('f')));
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected language picker");
    };
    assert_eq!(picker.current_value.as_deref(), Some("rust"));
    assert_eq!(picker.selected_value().as_deref(), Some("rust"));
    for character in "python".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    app.handle_key(key(KeyCode::Enter));

    let snippet = app.selected_snippet().unwrap();
    let fragment = &snippet.loaded_fragments[0];
    assert_eq!(fragment.language, "python");
    assert_eq!(fragment.file, "fragments/001-Alpha Rust.py");
    assert!(fragment.absolute_path.exists());
    assert!(!old_path.exists());
    assert_eq!(snip::tui::icons::language_badge(&fragment.language), "py");

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("fragment · Fragment"));
    assert!(rendered.contains("py"));
}

#[test]
fn edit_language_only_changes_the_current_fragment() {
    let (_temporary, library, first_id, _second_id) = fixture();
    add_fragment(
        &library,
        &first_id.to_string(),
        &FragmentAddOptions {
            title: "Helper".to_owned(),
            language: "bash".to_owned(),
            content: "echo helper\n".to_owned(),
            ..FragmentAddOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::Preview;
    app.preview_target = PreviewTarget::Fragment(1);

    app.handle_key(key(KeyCode::Char('f')));
    for character in "typescript".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    app.handle_key(key(KeyCode::Enter));

    let snippet = app.selected_snippet().unwrap();
    assert_eq!(snippet.loaded_fragments[0].language, "rust");
    assert_eq!(
        snippet.loaded_fragments[0].file,
        "fragments/001-Alpha Rust.rs"
    );
    assert_eq!(snippet.loaded_fragments[1].language, "typescript");
    assert_eq!(snippet.loaded_fragments[1].file, "fragments/002-Helper.ts");
    assert_eq!(snip::tui::icons::snippet_badge(snippet), "mix");
}

#[test]
fn edit_language_refuses_locked_snippets() {
    let (_temporary, library, first_id, _second_id) = fixture();
    edit_snippet(
        &library,
        &first_id.to_string(),
        &EditOptions {
            locked: Some(true),
            ..EditOptions::default()
        },
    )
    .unwrap();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('f')));

    assert!(app.modal.is_none());
    assert!(app.status.as_ref().unwrap().text.contains("locked"));
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[0].language,
        "rust"
    );
}

#[test]
fn edit_language_accepts_a_custom_value_without_an_extension() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('f')));
    for character in "my-dsl".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    app.handle_key(key(KeyCode::Enter));

    let fragment = &app.selected_snippet().unwrap().loaded_fragments[0];
    assert_eq!(fragment.language, "my-dsl");
    assert_eq!(fragment.file, "fragments/001-Alpha Rust");
    assert!(fragment.absolute_path.exists());
    assert_eq!(snip::tui::icons::language_badge(&fragment.language), "?");
}

#[test]
fn list_and_preview_share_the_same_bottom_bar_actions() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let render = |app: &mut App| {
        let backend = TestBackend::new(140, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| snip::tui::ui::draw(frame, app))
            .unwrap();
        row_text(terminal.backend().buffer(), 23)
    };

    app.focus = Pane::List;
    let list = render(&mut app);
    app.focus = Pane::Preview;
    let preview = render(&mut app);

    assert_eq!(list, preview);
    for action in ["create", "edit", "tags", "rename", "move", "copy", "path"] {
        assert!(
            list.contains(action),
            "missing {action} from full bottom bar"
        );
    }
    assert!(!list.contains("language"));
    assert!(!list.contains("vscode"));
}

#[test]
fn tui_config_controls_theme_sort_and_density() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            theme: TuiThemeSetting::Light,
            sort: SortMode::Title,
            density: TuiDensitySetting::Compact,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let app = App::new(library, &config).unwrap();
    assert_eq!(app.theme.appearance, Appearance::Light);
    assert_eq!(app.sort, SortMode::Title);
    assert_eq!(app.density, TuiDensitySetting::Compact);
    assert_eq!(app.icon_mode, IconMode::Ascii);
    assert!(!app.simplified_ui);
}

#[test]
fn tui_config_controls_simplified_ui() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            simplified_ui: true,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let app = App::new(library, &config).unwrap();
    assert!(app.simplified_ui);

    let legacy: TuiConfig = toml::from_str("theme = \"light\"\n").unwrap();
    assert!(!legacy.simplified_ui);
}

#[test]
fn tui_config_controls_line_numbers() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    // The default has to stay on: it is the behaviour every release before the
    // setting existed shipped, and configs written then carry no such field.
    let app = App::new(library, &AppConfig::default()).unwrap();
    assert!(app.show_line_numbers);

    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            line_numbers: false,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let app = App::new(library, &config).unwrap();
    assert!(!app.show_line_numbers);
}

#[test]
fn tui_config_defaults_line_numbers_on_when_absent() {
    let config: TuiConfig = toml::from_str("theme = \"light\"\n").unwrap();
    assert!(config.line_numbers);
}

#[test]
fn compact_density_keeps_pinned_state_visible() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            density: TuiDensitySetting::Compact,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(
        rendered.contains("★"),
        "compact rows must expose pinned state"
    );
}

#[test]
fn note_and_readme_editor_targets_save_markdown() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library.clone(), &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    app.selected_id = Some(first_id);
    app.list_state.select(Some(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id)
            .unwrap(),
    ));

    let effects = app.handle_key(key(KeyCode::Char('E')));
    let Effect::SpawnEditor {
        request: mut note,
        cwd: _,
    } = effects.into_iter().next().unwrap()
    else {
        panic!("expected note editor");
    };
    assert!(matches!(note.target, EditTarget::Note { .. }));
    assert_eq!(note.suffix, "md");
    note.edited = Some("updated **note**\n".to_owned());
    force_save(&library, &note).unwrap();
    app.rescan().unwrap();
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[0]
            .note_content
            .as_deref(),
        Some("updated **note**\n")
    );

    let effects = app.handle_key(key(KeyCode::Char('R')));
    let Effect::SpawnEditor {
        request: mut readme,
        cwd: _,
    } = effects.into_iter().next().unwrap()
    else {
        panic!("expected readme editor");
    };
    assert_eq!(readme.target, EditTarget::Readme);
    assert_eq!(readme.suffix, "md");
    readme.edited = Some("# README\n".to_owned());
    force_save(&library, &readme).unwrap();
    app.rescan().unwrap();
    assert_eq!(
        app.selected_snippet().unwrap().readme.as_deref(),
        Some("# README\n")
    );
}
#[test]
fn v_key_emits_open_in_gui_editor_effect() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let config = AppConfig {
        vscode_cmd: Some("code-insiders".to_owned()),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    app.focus = Pane::List;
    app.selected_id = Some(first_id);
    app.list_state.select(Some(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id)
            .unwrap(),
    ));

    assert_eq!(app.gui_editor_cmd.as_deref(), Some("code-insiders"));

    let effects = app.handle_key(key(KeyCode::Char('v')));
    let Effect::OpenInGuiEditor { path, .. } = effects.into_iter().next().unwrap() else {
        panic!("expected OpenInGuiEditor effect");
    };

    let snippet = app.selected_snippet().unwrap();
    let expected_path = &snippet.loaded_fragments[0].absolute_path;
    assert_eq!(&path, expected_path);
}

#[test]
fn trash_overlay_restores_and_purges_entries() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    app.handle_key(key(KeyCode::Char('T')));
    assert!(app.trash.open);
    assert_eq!(app.trash.entries.len(), 1);
    app.handle_key(key(KeyCode::Char('u')));
    assert!(
        app.catalog
            .snippets
            .iter()
            .any(|snippet| snippet.id == first_id)
    );
    assert!(app.trash.entries.is_empty());

    app.handle_key(key(KeyCode::Esc));
    app.selected_id = Some(first_id);
    app.list_state.select(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id),
    );
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    app.handle_key(key(KeyCode::Char('T')));
    app.handle_key(key(KeyCode::Char('x')));
    assert!(matches!(app.modal, Some(Modal::Confirm(_))));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(app.trash.entries.is_empty());
}

#[test]
fn trash_overlay_uses_its_border_color_for_bottom_bar_shortcuts() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.handle_key(key(KeyCode::Char('T')));
    app.focus = Pane::List;

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();

    let buffer = terminal.backend().buffer();
    let bottom = row_text(buffer, 29);
    let restore_x = text_column_from_end(&bottom, "restore");
    assert_eq!(
        buffer.cell((restore_x - 3, 29)).unwrap().bg,
        app.theme.accent_alt
    );
}

#[cfg(unix)]
#[test]
fn external_editor_command_saves_through_optimistic_service() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let catalog = library.scan().unwrap();
    let snippet = library
        .resolve_snippet(&catalog, &first_id.to_string())
        .unwrap();
    let fragment = &snippet.loaded_fragments[0];
    let request = snip::tui::editor::EditRequest {
        snippet_id: snippet.id,
        target: EditTarget::Content {
            fragment_id: fragment.id,
        },
        expected: snippet.fingerprint.clone(),
        original: fragment.content.clone(),
        edited: None,
        suffix: "rs".to_owned(),
    };
    let outcome = snip::tui::editor::run_external_edit(
        &library,
        request,
        None,
        Some("sh -c 'printf \"fn editor_saved() {}\\n\" > \"$1\"' sh"),
    )
    .unwrap();
    assert!(matches!(outcome, EditOutcome::Saved));
    let saved = library.scan().unwrap();
    assert_eq!(
        library
            .resolve_snippet(&saved, &first_id.to_string())
            .unwrap()
            .loaded_fragments[0]
            .content,
        "fn editor_saved() {}\n"
    );
}

/// What the default `quote` style produces on this platform: POSIX single quotes,
/// or double quotes on Windows.
fn shell_quoted(path: &str) -> String {
    if cfg!(windows) {
        format!("\"{path}\"")
    } else {
        format!("'{path}'")
    }
}

fn copied(effects: &[Effect]) -> (String, String) {
    let [Effect::CopyToClipboard { text, label }] = effects else {
        panic!("expected one copy effect, got {effects:?}");
    };
    (text.clone(), label.clone())
}

#[test]
fn copy_path_copies_the_fragment_file_or_the_package_directory() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let snippet = app.selected_snippet().unwrap();
    let fragment_path = snippet.loaded_fragments[0]
        .absolute_path
        .display()
        .to_string();
    let package = snippet.package_path.join("").display().to_string();

    app.preview_target = PreviewTarget::Fragment(0);
    let (text, label) = copied(&app.handle_key(key(KeyCode::Char('p'))));
    // The fixture's titles contain spaces, so the default style quotes them.
    assert_eq!(text, shell_quoted(&fragment_path));
    assert_eq!(label, "snippet path, quoted");

    app.preview_target = PreviewTarget::Readme;
    let (text, _) = copied(&app.handle_key(key(KeyCode::Char('p'))));
    assert_eq!(text, shell_quoted(&package));
    assert!(package.ends_with(std::path::MAIN_SEPARATOR));
}

#[test]
fn copy_path_quotes_per_setting_and_the_raw_command_ignores_it() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut config = AppConfig::default();
    let mut app = App::new(library, &config).unwrap();
    // "Alpha Rust" has a space, so its package path needs quoting.
    app.preview_target = PreviewTarget::Readme;
    let package = app
        .selected_snippet()
        .unwrap()
        .package_path
        .join("")
        .display()
        .to_string();
    let (text, label) = copied(&app.handle_key(key(KeyCode::Char('p'))));
    assert!(package.contains(' ') || text == package);
    if package.contains(' ') {
        assert_eq!(text, shell_quoted(&package));
        assert_eq!(label, "snippet path, quoted");
        let (raw, raw_label) = copied(&app.run_command(CommandId::CopyManagedPathRaw));
        assert_eq!(raw, package);
        assert_eq!(raw_label, "snippet path");
    }
    config.tui = Some(snip::config::TuiConfig {
        copy_path_style: snip::config::CopyPathStyle::Raw,
        ..Default::default()
    });
    let (_t2, library2, _a, _b) = fixture();
    let mut raw_app = App::new(library2, &config).unwrap();
    raw_app.preview_target = PreviewTarget::Readme;
    let expected = raw_app
        .selected_snippet()
        .unwrap()
        .package_path
        .join("")
        .display()
        .to_string();
    assert_eq!(
        copied(&raw_app.handle_key(key(KeyCode::Char('p')))).0,
        expected
    );
}

#[test]
fn capital_y_copies_a_citation_that_names_the_open_fragment() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let prefix = first_id.simple().to_string()[..8].to_owned();
    app.preview_target = PreviewTarget::Readme;
    let (text, label) = copied(&app.handle_key(key(KeyCode::Char('Y'))));
    assert_eq!(
        (text.as_str(), label.as_str()),
        (prefix.as_str(), "citation")
    );
    app.preview_target = PreviewTarget::Fragment(0);
    let (text, _) = copied(&app.handle_key(key(KeyCode::Char('Y'))));
    assert_eq!(text, format!("{prefix}#1"));
    // The full UUID stays reachable from the palette.
    let (text, _) = copied(&app.run_command(CommandId::CopySnippetId));
    assert_eq!(text, first_id.to_string());
}

#[test]
fn sidebar_uncategorized_and_trash_items_work() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    create_snippet(
        &library,
        &CreateOptions {
            title: "Root Snippet".to_owned(),
            folder: None,
            language: "text".to_owned(),
            content: "root content\n".to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap();

    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let uncat_row = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == SidebarItem::Uncategorized)
        .unwrap();
    app.sidebar.list_state.select(Some(uncat_row));
    app.focus = Pane::Sidebar;
    app.handle_key(key(KeyCode::Enter));

    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.selected_snippet().unwrap().title, "Root Snippet");

    let trash_row = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == SidebarItem::Trash)
        .unwrap();
    app.sidebar.list_state.select(Some(trash_row));
    app.focus = Pane::Sidebar;
    app.handle_key(key(KeyCode::Enter));
    assert!(app.trash.open);
}

#[test]
fn picker_filter_accepts_j_and_k_and_navigates_with_arrows() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    snip::service::create_folder(&app.library, "Docker").unwrap();
    app.rescan().unwrap();

    app.handle_key(key(KeyCode::Char('m')));
    for character in "Docker".chars() {
        app.handle_key(key(KeyCode::Char(character)));
    }
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    // `j`/`k` must reach the filter instead of moving the selection.
    assert_eq!(picker.filter(), "Docker");
    assert_eq!(picker.selected_value().as_deref(), Some("Docker"));

    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Down));
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    let after_down = picker.selected;
    assert_eq!(after_down, 1);
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    assert_eq!(picker.selected, 2);
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    app.handle_key(key(KeyCode::Up));
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    assert_eq!(picker.selected, 0);
}

#[test]
fn theme_picker_previews_and_escape_restores_without_rebuilding_the_app() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let original_name = app.theme_name.clone();
    let original_theme = app.theme;

    app.run_command(CommandId::ViewPickTheme);
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected theme picker");
    };
    assert_eq!(
        picker.selected_value().as_deref(),
        Some(original_name.as_str())
    );

    app.handle_key(key(KeyCode::Down));
    assert_ne!(app.theme_name, original_name);
    assert_ne!(app.theme, original_theme);
    assert!(app.theme_preview.is_some());

    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.theme_name, original_name);
    assert_eq!(app.theme, original_theme);
    assert!(app.theme_preview.is_none());
}

#[test]
fn config_colors_survive_a_theme_preview_and_the_escape_that_undoes_it() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut colors = toml::Table::new();
    colors.insert(
        "accent".to_owned(),
        toml::Value::String("#010203".to_owned()),
    );
    let mut tui = TuiConfig {
        theme: TuiThemeSetting::Dark,
        dark_theme: Some("dark-nord".to_owned()),
        ..TuiConfig::default()
    };
    tui.extra
        .insert("colors".to_owned(), toml::Value::Table(colors));
    let config = AppConfig {
        tui: Some(tui),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    let overridden = ratatui::style::Color::Rgb(1, 2, 3);
    assert_eq!(app.theme.accent, overridden);

    // `[tui.colors]` is the last layer, so it has to outlive a theme switch.
    app.run_command(CommandId::ViewPickTheme);
    app.handle_key(key(KeyCode::Down));
    assert_ne!(app.theme_name, "dark-nord");
    assert_eq!(app.theme.accent, overridden);

    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.theme_name, "dark-nord");
    assert_eq!(app.theme.accent, overridden);
}

#[test]
fn theme_picker_enter_persists_the_selected_appearance_slot() {
    let (temporary, library, _first_id, _second_id) = fixture();
    let config_path = temporary.path().join("config.toml");
    let config = AppConfig {
        tui: Some(TuiConfig {
            theme: TuiThemeSetting::Light,
            light_theme: Some("light-default".to_owned()),
            dark_theme: Some("dark-nord".to_owned()),
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    config.save_to(&config_path).unwrap();
    let mut app = App::new(library, &config).unwrap();
    app.config_path = config_path.clone();

    app.run_command(CommandId::ViewPickTheme);
    app.handle_key(key(KeyCode::Down));
    let selected = app.theme_name.clone();
    assert_ne!(selected, "light-default");
    app.handle_key(key(KeyCode::Enter));

    let saved = AppConfig::load_from(&config_path).unwrap();
    let tui = saved
        .tui
        .expect("theme selection should persist TUI config");
    assert_eq!(tui.light_theme.as_deref(), Some(selected.as_str()));
    assert_eq!(tui.dark_theme.as_deref(), Some("dark-nord"));
    assert!(app.theme_preview.is_none());
}

#[test]
fn app_constructs_with_an_unknown_configured_theme_and_uses_the_default() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            theme: TuiThemeSetting::Dark,
            dark_theme: Some("does-not-exist".to_owned()),
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };

    let app = App::new(library, &config).expect("an unknown theme must not prevent startup");

    assert_eq!(app.theme_name, "dark-default");
    assert_eq!(app.theme.appearance, Appearance::Dark);
    assert!(
        app.status
            .as_ref()
            .is_some_and(|status| status.text.contains("unknown theme"))
    );
}

#[test]
fn tick_theme_does_not_replace_an_active_preview() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.run_command(CommandId::ViewPickTheme);
    app.handle_key(key(KeyCode::Down));
    let preview_name = app.theme_name.clone();
    app.theme_checked_at = Instant::now() - Duration::from_secs(10);

    app.tick_theme().unwrap();

    assert_eq!(app.theme_name, preview_name);
    assert!(app.theme_preview.is_some());
}

#[test]
fn cycling_appearance_flips_the_rendered_appearance() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let original = app.theme.appearance;

    app.run_command(CommandId::ViewCycleAppearance);

    let flipped = match original {
        Appearance::Light => Appearance::Dark,
        Appearance::Dark => Appearance::Light,
    };
    assert_eq!(app.theme.appearance, flipped);
    assert_eq!(app.appearance_override, Some(flipped));
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some(match flipped {
            Appearance::Light => "appearance: light (this session)",
            Appearance::Dark => "appearance: dark (this session)",
        })
    );

    app.run_command(CommandId::ViewCycleAppearance);

    assert_eq!(app.theme.appearance, original);
    assert_eq!(app.appearance_override, Some(original));
}

#[test]
fn appearance_override_occupies_the_environment_precedence_slot() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.theme_env = Some("light".to_owned());
    app.run_command(CommandId::ViewClearAppearanceOverride);
    assert_eq!(app.theme.appearance, Appearance::Light);

    app.run_command(CommandId::ViewCycleAppearance);

    assert_eq!(app.appearance_override, Some(Appearance::Dark));
    assert_eq!(app.theme.appearance, Appearance::Dark);

    app.theme_env = Some("dark-nord".to_owned());
    app.run_command(CommandId::ViewClearAppearanceOverride);
    assert_eq!(app.theme_name, "dark-nord");

    app.run_command(CommandId::ViewCycleAppearance);

    assert_eq!(app.theme.appearance, Appearance::Light);
    assert_eq!(app.theme_name, "light-default");
}

#[test]
fn cycling_appearance_never_writes_the_config() {
    for config_exists in [false, true] {
        let (temporary, library, _first_id, _second_id) = fixture();
        let config_path = temporary.path().join("config.toml");
        if config_exists {
            std::fs::write(&config_path, "# preserve exactly\nschema_version = 1\n").unwrap();
        }
        let before = std::fs::read(&config_path).ok();
        let mut app = App::new(library, &AppConfig::default()).unwrap();
        app.config_path = config_path.clone();

        app.run_command(CommandId::ViewCycleAppearance);

        assert_eq!(std::fs::read(&config_path).ok(), before);
    }
}

#[test]
fn tick_theme_does_not_reprobe_during_an_appearance_override() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.run_command(CommandId::ViewCycleAppearance);
    let overridden = app.theme.appearance;
    app.theme_env = Some(match overridden {
        Appearance::Light => "dark".to_owned(),
        Appearance::Dark => "light".to_owned(),
    });
    app.theme_checked_at = Instant::now() - Duration::from_secs(10);

    app.tick_theme().unwrap();

    assert_eq!(app.theme.appearance, overridden);
    assert_eq!(app.appearance_override, Some(overridden));
}

#[test]
fn clearing_appearance_override_reenables_ticks() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.theme_env = Some("light".to_owned());
    app.run_command(CommandId::ViewClearAppearanceOverride);
    app.run_command(CommandId::ViewCycleAppearance);
    assert_eq!(app.theme.appearance, Appearance::Dark);

    app.run_command(CommandId::ViewClearAppearanceOverride);

    assert!(app.appearance_override.is_none());
    assert_eq!(app.theme.appearance, Appearance::Light);
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("appearance override cleared")
    );

    app.theme_env = Some("dark".to_owned());
    app.theme_checked_at = Instant::now() - Duration::from_secs(10);
    app.tick_theme().unwrap();
    assert_eq!(app.theme.appearance, Appearance::Dark);
}

#[test]
fn clearing_appearance_override_respects_an_explicit_theme_setting() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let config = AppConfig {
        tui: Some(TuiConfig {
            theme: TuiThemeSetting::Light,
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    assert_eq!(app.theme.appearance, Appearance::Light);

    app.run_command(CommandId::ViewCycleAppearance);
    assert_eq!(app.theme.appearance, Appearance::Dark);
    app.run_command(CommandId::ViewClearAppearanceOverride);

    assert!(app.appearance_override.is_none());
    assert_eq!(app.theme.appearance, Appearance::Light);
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("appearance override cleared")
    );
}

#[test]
fn config_colors_survive_an_appearance_override() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut colors = toml::Table::new();
    colors.insert(
        "accent".to_owned(),
        toml::Value::String("#010203".to_owned()),
    );
    let mut tui = TuiConfig::default();
    tui.extra
        .insert("colors".to_owned(), toml::Value::Table(colors));
    let config = AppConfig {
        tui: Some(tui),
        ..AppConfig::default()
    };
    let mut app = App::new(library, &config).unwrap();
    let overridden = Color::Rgb(1, 2, 3);
    assert_eq!(app.theme.accent, overridden);

    app.run_command(CommandId::ViewCycleAppearance);

    assert_eq!(app.theme.accent, overridden);
}

#[test]
fn auto_theme_tick_does_not_repin_warnings_when_the_theme_is_unchanged() {
    let (temporary, library, _first_id, _second_id) = fixture();
    let config_path = temporary.path().join("config.toml");
    let config = AppConfig {
        tui: Some(TuiConfig {
            theme: TuiThemeSetting::Dark,
            dark_theme: Some("dark-nord".to_owned()),
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    config.save_to(&config_path).unwrap();
    let mut app = App::new(library, &config).unwrap();
    app.config_path = config_path.clone();

    // Switch to a theme that carries a `computed-foreground` finding through
    // the real picker apply path, so this test tracks the exact post-switch
    // state instead of reconstructing it by hand.
    app.run_command(CommandId::ViewPickTheme);
    let Some(Modal::Picker(picker)) = app.modal.as_mut() else {
        panic!("expected theme picker");
    };
    picker.selected = picker
        .filtered()
        .iter()
        .position(|item| item.value == "dark-onedark")
        .expect("dark-onedark is offered in the dark picker");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.theme_name, "dark-onedark");
    assert!(app.modal.is_none());
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("theme: dark-onedark")
    );

    // The reported bug only fires under the auto resolver; flip to Auto with
    // both slots pinned so resolution stays deterministic on any system.
    app.theme_setting = TuiThemeSetting::Auto;
    app.theme_config.light_theme = Some("dark-onedark".to_owned());
    app.theme_checked_at = Instant::now() - Duration::from_secs(10);

    app.tick_theme().unwrap();

    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("theme: dark-onedark"),
        "a tick that does not change the theme must not repin warnings"
    );
    assert_eq!(app.theme_name, "dark-onedark");
}

#[test]
fn startup_with_a_contrast_fallback_theme_is_silent() {
    // A computed foreground fallback is not an actionable warning: it must not
    // pop a status message over the bottom bar on every startup.
    let (_temporary, library, _first_id, _second_id) = fixture();

    // Precondition: light-solarized still carries the `computed-foreground`
    // finding, so this test fails loudly (rather than silently passing) if the
    // theme is ever adjusted and stops triggering it.
    let finding = snip::theme::validate::check(&snip::theme::load("light-solarized").unwrap())
        .into_iter()
        .find(|check| check.id == "computed-foreground")
        .expect("light-solarized should carry the computed-foreground finding");
    assert_eq!(finding.level, snip::theme::validate::Level::Note);

    let config = AppConfig {
        tui: Some(TuiConfig {
            theme: TuiThemeSetting::Light,
            light_theme: Some("light-solarized".to_owned()),
            ..TuiConfig::default()
        }),
        ..AppConfig::default()
    };
    let app = App::new(library, &config).unwrap();

    assert_eq!(app.theme_name, "light-solarized");
    assert!(
        app.status.is_none(),
        "startup must not surface contrast warnings"
    );
}

#[test]
fn folder_pickers_label_the_library_root_the_way_the_cli_prints_it() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    app.handle_key(key(KeyCode::Char('m')));
    let Some(Modal::Picker(picker)) = app.modal.as_ref() else {
        panic!("expected folder picker");
    };
    // The root reads as `Uncategorized` (as in `snip list`) but submits an empty
    // folder path, so a real folder of that name could never shadow it.
    assert_eq!(picker.items()[0].label, snip::UNCATEGORIZED);
    assert_eq!(picker.items()[0].value, "");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.selected_snippet().unwrap().folder, "");
}

#[test]
fn folder_rename_keeps_the_parent_and_move_reparents() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();

    // `r` mirrors `snip folder rename`: one path component, parent untouched.
    select_sidebar_item(&mut app, SidebarItem::Folder("Code/Rust".to_owned()));
    app.handle_key(key(KeyCode::Char('r')));
    let Some(Modal::Input(input)) = app.modal.as_ref() else {
        panic!("expected rename input");
    };
    assert_eq!(input.value, "Rust", "rename prefills the leaf name only");
    replace_modal_input(&mut app, "Systems/Rust");
    app.handle_key(key(KeyCode::Enter));
    assert!(matches!(
        app.modal,
        Some(Modal::Input(ref modal))
            if modal.error.as_deref().is_some_and(|error| error.contains("one path component"))
    ));
    replace_modal_input(&mut app, "Rustic");
    app.handle_key(key(KeyCode::Enter));
    assert!(app.catalog.folders.contains(&"Code/Rustic".to_owned()));

    // `m` mirrors `snip folder move`: the picked folder becomes the new parent.
    select_sidebar_item(&mut app, SidebarItem::Folder("Code/Rustic".to_owned()));
    app.handle_key(key(KeyCode::Char('m')));
    let Some(Modal::Picker(picker)) = app.modal.as_mut() else {
        panic!("expected folder picker");
    };
    assert!(
        !picker
            .items()
            .iter()
            .any(|item| item.value == "Code/Rustic"),
        "a folder cannot move into itself"
    );
    picker.selected = picker
        .filtered()
        .iter()
        .position(|item| item.value == "Code/Shell")
        .unwrap();
    app.handle_key(key(KeyCode::Enter));
    assert!(
        app.catalog
            .folders
            .contains(&"Code/Shell/Rustic".to_owned()),
        "folders: {:?}",
        app.catalog.folders
    );
}

#[test]
fn both_rescan_bindings_work_independently() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library.clone(), &AppConfig::default()).unwrap();

    // A match guard on `F(5) | Char('r')` would apply to both alternatives and
    // silently demand Ctrl-F5, so each binding is checked on its own.
    app.handle_key(key(KeyCode::F(5)));
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("library refreshed"),
        "plain F5 should rescan"
    );

    app.status = None;
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("library refreshed"),
        "Ctrl-r should rescan"
    );

    // Plain `r` must still fall through to rename rather than rescanning.
    app.status = None;
    app.focus = Pane::List;
    app.handle_key(key(KeyCode::Char('r')));
    assert!(matches!(app.modal, Some(Modal::Input(_))), "r opens rename");
}
#[test]
fn ctrl_d_scrolls_list_instead_of_triggering_delete() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    app.list_state.select(Some(0));

    let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_d);

    assert!(
        app.modal.is_none(),
        "Ctrl-d must not trigger delete confirmation modal"
    );
    let expected_selected = app.visible.len().saturating_sub(1);
    assert_eq!(
        app.list_state.selected(),
        Some(expected_selected),
        "Ctrl-d should move selection down (clamped to list end)"
    );

    // Plain `d` must still trigger delete.
    app.handle_key(key(KeyCode::Char('d')));
    assert!(
        matches!(app.modal, Some(Modal::Confirm(_))),
        "plain d must open delete confirmation modal"
    );
}
#[test]
fn paragraph_jump_keys_work_in_preview() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let snippet = create_snippet(
        &library,
        &CreateOptions {
            title: "Multi Paragraph".to_owned(),
            content:
                "para 1 line A\npara 1 line B\n\npara 2 line A\npara 2 line B\n\npara 3 line A"
                    .to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap();

    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;
    app.selected_id = Some(snippet.id);
    app.refresh_visible();
    app.focus = Pane::Preview;

    assert_eq!(app.preview_scroll, 0);

    // Jump forward to first blank line
    app.handle_key(key(KeyCode::Char('}')));
    assert!(
        app.preview_scroll > 0,
        "should jump to first paragraph boundary"
    );
    let first_jump = app.preview_scroll;

    // Jump forward again to second blank line
    app.handle_key(key(KeyCode::Char('}')));
    assert!(
        app.preview_scroll > first_jump,
        "should jump to second paragraph boundary"
    );

    // Jump backward
    app.handle_key(key(KeyCode::Char('{')));
    assert_eq!(
        app.preview_scroll, first_jump,
        "should jump back to first paragraph boundary"
    );

    app.handle_key(key(KeyCode::Char('{')));
    assert_eq!(app.preview_scroll, 0, "should jump back to top");
}
#[test]
fn ctrl_modified_keys_do_not_trigger_plain_actions() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.focus = Pane::List;

    // Ctrl-u should scroll instead of doing any plain 'u' action
    let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_u);
    assert!(app.modal.is_none());

    // Ctrl-n should not open create modal
    let ctrl_n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_n);
    assert!(app.modal.is_none());

    // Ctrl-p should not toggle pin
    let ctrl_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_p);
    assert!(
        app.selected_snippet().unwrap().pinned,
        "Ctrl-p should not toggle pin state from true to false"
    );
}
#[test]
fn digit_keys_jump_to_items_or_fragments_in_panes() {
    let (_temporary, library, first_id, second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();

    // 1. Sidebar Pane navigation
    app.focus = Pane::Sidebar;
    app.handle_key(key(KeyCode::Char('2')));
    assert_eq!(app.sidebar.list_state.selected(), Some(1));

    app.handle_key(key(KeyCode::Char('1')));
    assert_eq!(app.sidebar.list_state.selected(), Some(0));

    app.run_command(CommandId::LibraryClearFilter);

    // 2. List Pane navigation
    app.focus = Pane::List;
    app.handle_key(key(KeyCode::Char('2')));
    assert_eq!(app.selected_id, Some(second_id));
    assert_eq!(app.list_state.selected(), Some(1));

    app.handle_key(key(KeyCode::Char('1')));
    assert_eq!(app.selected_id, Some(first_id));
    assert_eq!(app.list_state.selected(), Some(0));

    // 3. Preview Pane fragment navigation
    // Add a second fragment to second snippet
    add_fragment(
        &app.library,
        &second_id.to_string(),
        &FragmentAddOptions {
            title: "script.sh".to_owned(),
            language: "bash".to_owned(),
            content: "echo second fragment\n".to_owned(),
            ..Default::default()
        },
    )
    .unwrap();
    app.rescan().unwrap();
    app.selected_id = Some(second_id);
    app.refresh_visible();
    app.focus = Pane::Preview;

    assert_eq!(app.preview_target, PreviewTarget::Fragment(0));

    // Jump to 2nd fragment
    app.handle_key(key(KeyCode::Char('2')));
    assert_eq!(app.preview_target, PreviewTarget::Fragment(1));

    // Jump back to 1st fragment
    app.handle_key(key(KeyCode::Char('1')));
    assert_eq!(app.preview_target, PreviewTarget::Fragment(0));
}

fn assert_exclusive_mode_ignores_digit_jump(app: &mut App) {
    app.focus = Pane::List;
    app.list_state.select(Some(0));
    let selected_id = app.selected_id;

    app.handle_key(key(KeyCode::Char('2')));

    assert_eq!(app.list_state.selected(), Some(0));
    assert_eq!(app.selected_id, selected_id);
}

#[test]
fn exclusive_modes_do_not_move_hidden_selection_with_digit_fallback() {
    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut git = App::new(library, &AppConfig::default()).unwrap();
    git.git.open = true;
    assert_exclusive_mode_ignores_digit_jump(&mut git);

    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut gist = App::new(library, &AppConfig::default()).unwrap();
    gist.gist.open = true;
    assert_exclusive_mode_ignores_digit_jump(&mut gist);

    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut help = App::new(library, &AppConfig::default()).unwrap();
    help.show_help = true;
    assert_exclusive_mode_ignores_digit_jump(&mut help);

    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut trash = App::new(library, &AppConfig::default()).unwrap();
    trash.trash.open = true;
    assert_exclusive_mode_ignores_digit_jump(&mut trash);

    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut grab = App::new(library, &AppConfig::default()).unwrap();
    grab.fragment_grab = Some(FragmentGrab {
        origin: 0,
        current: 0,
    });
    assert_exclusive_mode_ignores_digit_jump(&mut grab);

    let (_temporary, library, _first_id, _second_id) = fixture();
    let mut sidebar = App::new(library, &AppConfig::default()).unwrap();
    sidebar.trash.open = true;
    sidebar.focus = Pane::Sidebar;
    sidebar.sidebar.list_state.select(Some(0));
    sidebar.handle_key(key(KeyCode::Char('2')));
    assert_eq!(sidebar.sidebar.list_state.selected(), Some(1));
}

fn command_state(app: &App, id: CommandId) -> snip::tui::command::CommandState {
    let command = registry().iter().find(|command| command.id == id).unwrap();
    (command.state)(app)
}

#[test]
fn fragment_commands_follow_context_and_report_exact_disabled_reasons() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);

    assert_eq!(
        command_state(&app, CommandId::FragmentReorder),
        snip::tui::command::CommandState::Disabled("only one fragment to move")
    );
    assert_eq!(
        command_state(&app, CommandId::FragmentRemove),
        snip::tui::command::CommandState::Disabled("cannot delete the only fragment")
    );

    app.focus = Pane::Preview;
    app.fragments_expanded = false;
    app.handle_key(key(KeyCode::Char('r')));
    assert!(matches!(
        app.modal,
        Some(Modal::Input(ref modal)) if matches!(modal.action, ModalAction::RenameSnippet { .. })
    ));
    app.modal = None;

    app.fragments_expanded = true;
    app.handle_key(key(KeyCode::Char('r')));
    assert!(matches!(
        app.modal,
        Some(Modal::Input(ref modal)) if matches!(modal.action, ModalAction::RenameFragment { .. })
    ));
    app.modal = None;

    app.focus = Pane::List;
    app.handle_key(key(KeyCode::Char('d')));
    assert!(matches!(
        app.modal,
        Some(Modal::Confirm(ref modal)) if matches!(modal.action, ModalAction::DeleteSnippet { .. })
    ));
    app.modal = None;

    edit_snippet(
        &app.library,
        &first_id.to_string(),
        &EditOptions {
            locked: Some(true),
            ..EditOptions::default()
        },
    )
    .unwrap();
    app.rescan().unwrap();
    for id in [
        CommandId::FragmentAdd,
        CommandId::FragmentRename,
        CommandId::FragmentReorder,
        CommandId::FragmentRemove,
    ] {
        assert_eq!(
            command_state(&app, id),
            snip::tui::command::CommandState::Disabled(
                "snippet is locked; use the CLI with --force"
            )
        );
    }
}

#[test]
fn fragment_add_is_immediate_inherits_language_and_skips_title_collisions() {
    let (temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let keymap_path = temporary.path().join("keys.toml");
    std::fs::write(
        &keymap_path,
        "[preview]\n\"snippet.edit-content\" = \"i\"\n",
    )
    .unwrap();
    let (keymap, diagnostics) = snip::keys::Keymap::load_from(&keymap_path).unwrap();
    assert!(diagnostics.is_empty());
    app.keymap = keymap;
    app.selected_id = Some(first_id);
    app.focus = Pane::Preview;
    app.fragments_expanded = true;

    app.handle_key(key(KeyCode::Char('n')));
    assert!(app.modal.is_none());
    let snippet = app.selected_snippet().unwrap();
    assert_eq!(snippet.loaded_fragments.len(), 2);
    assert_eq!(snippet.loaded_fragments[1].title, "Fragment 2");
    assert_eq!(snippet.loaded_fragments[1].language, "rust");
    assert!(snippet.loaded_fragments[1].content.is_empty());
    assert_eq!(app.preview_target, PreviewTarget::Fragment(1));
    assert!(
        app.status
            .as_ref()
            .is_some_and(|status| status.text.contains("press i to edit"))
    );

    remove_fragment(&app.library, &first_id.to_string(), "2", None, false).unwrap();
    app.rescan().unwrap();
    app.preview_target = PreviewTarget::Fragment(0);
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[1].title,
        "Fragment 2"
    );
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[2].title,
        "Fragment 3"
    );
}

#[test]
fn fragment_add_from_the_list_keeps_the_edit_hint() {
    let (_temporary, library, first_id, _second_id) = fixture();
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.focus = Pane::List;

    app.run_command(CommandId::FragmentAdd);

    assert!(
        app.status
            .as_ref()
            .is_some_and(|status| { status.text == "Fragment 2 added; press e to edit" })
    );
}

#[test]
fn fragment_grab_clamps_cancels_without_writes_and_drops_once() {
    let (_temporary, library, first_id, _second_id) = fixture();
    for title in ["Second", "Third"] {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "rust".to_owned(),
                content: format!("{title}\n"),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.focus = Pane::Preview;
    app.fragments_expanded = true;
    let original = app.selected_snippet().unwrap().fingerprint.clone();

    app.handle_key(key(KeyCode::Char('m')));
    app.handle_key(key(KeyCode::Char('k')));
    assert_eq!(app.fragment_grab.unwrap().current, 0);
    app.handle_key(key(KeyCode::Esc));
    assert!(app.fragment_grab.is_none());
    assert!(app.fragments_expanded);
    assert_eq!(app.selected_snippet().unwrap().fingerprint, original);

    app.handle_key(key(KeyCode::Char('m')));
    app.handle_key(key(KeyCode::Char('-')));
    assert!(app.fragment_grab.is_none());
    assert!(app.fragments_expanded);
    app.handle_key(key(KeyCode::Char('-')));
    assert!(!app.fragments_expanded);

    app.fragments_expanded = true;
    app.handle_key(key(KeyCode::Char('m')));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.selected_snippet().unwrap().fingerprint, original);

    app.handle_key(key(KeyCode::Char('m')));
    app.handle_key(key(KeyCode::Char('j')));
    app.handle_key(key(KeyCode::Char('j')));
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.fragment_grab.unwrap().current, 2);
    app.handle_key(key(KeyCode::Enter));
    assert!(app.fragment_grab.is_none());
    assert_eq!(app.preview_target, PreviewTarget::Fragment(2));
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[2].title,
        "Fragment"
    );
}

#[test]
fn fragment_rename_and_delete_use_one_based_selectors_and_clamp_selection() {
    let (_temporary, library, first_id, _second_id) = fixture();
    for title in ["Middle", "Last"] {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: String::new(),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.focus = Pane::Preview;
    app.fragments_expanded = true;
    app.preview_target = PreviewTarget::Fragment(1);

    app.handle_key(key(KeyCode::Char('r')));
    let Some(Modal::Input(modal)) = app.modal.as_mut() else {
        panic!("rename modal")
    };
    assert_eq!(modal.value, "Middle");
    modal.value = "Renamed".to_owned();
    modal.cursor = modal.value.len();
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        app.selected_snippet().unwrap().loaded_fragments[1].title,
        "Renamed"
    );

    app.preview_target = PreviewTarget::Fragment(2);
    app.handle_key(key(KeyCode::Char('d')));
    assert!(matches!(app.modal, Some(Modal::Confirm(_))));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.selected_snippet().unwrap().loaded_fragments.len(), 2);
    assert_eq!(app.preview_target, PreviewTarget::Fragment(1));
}

#[test]
fn fragment_grab_render_moves_the_row_and_shows_cancel_hint() {
    let (temporary, library, first_id, _second_id) = fixture();
    for title in ["Second", "Third"] {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: String::new(),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    let keymap_path = temporary.path().join("keys.toml");
    std::fs::write(
        &keymap_path,
        r#"
            [fragment-grab]
            "nav.down" = "n"
            "nav.up" = "p"
            "grab.drop" = "x"
            "ui.dismiss" = "z"
        "#,
    )
    .unwrap();
    let (keymap, diagnostics) = snip::keys::Keymap::load_from(&keymap_path).unwrap();
    assert!(diagnostics.is_empty());
    app.keymap = keymap;
    app.selected_id = Some(first_id);
    app.focus = Pane::Preview;
    app.fragments_expanded = true;
    app.handle_key(key(KeyCode::Char('m')));
    assert!(app.status.as_ref().is_some_and(|status| {
        status
            .text
            .contains("n / p to move, x to drop, z to cancel")
    }));
    app.handle_key(key(KeyCode::Char('n')));
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let header = row_text(terminal.backend().buffer(), app.layout.preview_fragments.y);
    assert!(header.contains("x drop"));
    assert!(header.contains("z cancel"));
    assert!(!header.contains("Enter"));
    assert!(!header.contains("Esc"));
    let moved_row = row_text(
        terminal.backend().buffer(),
        app.layout.preview_fragments.y + 2,
    );
    assert!(moved_row.contains("Fragment"));
    assert!(moved_row.contains("├>"));
}

#[test]
fn fragment_grab_ignores_list_clicks_and_drops_on_the_original_snippet() {
    let (_temporary, library, first_id, second_id) = fixture();
    for title in ["A2", "A3"] {
        add_fragment(
            &library,
            &first_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: String::new(),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    for title in ["B2", "B3"] {
        add_fragment(
            &library,
            &second_id.to_string(),
            &FragmentAddOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: String::new(),
                ..FragmentAddOptions::default()
            },
        )
        .unwrap();
    }
    let mut app = App::new(library, &AppConfig::default()).unwrap();
    app.selected_id = Some(first_id);
    app.list_state.select(
        app.visible
            .iter()
            .position(|row| row.snippet_id == first_id),
    );
    app.focus = Pane::Preview;
    app.fragments_expanded = true;
    app.handle_key(key(KeyCode::Char('m')));
    app.handle_key(key(KeyCode::Char('j')));
    app.handle_key(key(KeyCode::Char('j')));

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| snip::tui::ui::draw(frame, &mut app))
        .unwrap();
    let second_row = app
        .visible
        .iter()
        .position(|row| row.snippet_id == second_id)
        .unwrap() as u16;
    let _ = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        app.layout.list.x + 1,
        app.layout.list.y + 1 + second_row * app.density.row_height(),
    ));

    assert_eq!(app.selected_id, Some(first_id));
    assert_eq!(app.fragment_grab.unwrap().current, 2);
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        app.selected_snippet()
            .unwrap()
            .loaded_fragments
            .iter()
            .map(|fragment| fragment.title.as_str())
            .collect::<Vec<_>>(),
        vec!["A2", "A3", "Fragment"]
    );
    let second = app
        .catalog
        .snippets
        .iter()
        .find(|snippet| snippet.id == second_id)
        .unwrap();
    assert_eq!(
        second
            .loaded_fragments
            .iter()
            .map(|fragment| fragment.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Fragment", "B2", "B3"]
    );
}
