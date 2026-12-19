//! Passive display of subscriptions: badges, the sidebar filter, the preview
//! header and the read-only messages.

use std::path::PathBuf;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use uuid::Uuid;

use crate::config::{AppConfig, TuiDensitySetting};
use crate::domain::{Snippet, SubscriptionRecord};
use crate::filesystem::Library;
use crate::filesystem::io::write_snippet_manifest;
use crate::service::{CreateOptions, create_snippet};
use crate::subscribe::{CachedState, Problem, StateStore, SubState, digest};
use crate::tui::app::{App, Effect};
use crate::tui::command::CommandId;
use crate::tui::modal::Modal;
use crate::tui::state::{Pane, SidebarItem, StatusLevel};

const URL: &str = "https://github.com/o/r/blob/main/skills/x/SKILL.md";
const BODY: &str = "hello\n";

struct Fixture {
    _temporary: tempfile::TempDir,
    library: Library,
}

impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Subscribe.sniplib"), None).unwrap();
        Self {
            _temporary: temporary,
            library,
        }
    }

    fn plain(&self, title: &str, folder: &str, tags: &[&str]) -> Snippet {
        create_snippet(
            &self.library,
            &CreateOptions {
                title: title.to_owned(),
                folder: (!folder.is_empty()).then(|| folder.to_owned()),
                tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
                language: "markdown".to_owned(),
                content: BODY.to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap()
    }

    /// A snippet whose record makes it evaluate to `state`.
    fn subscribed(&self, title: &str, folder: &str, tags: &[&str], state: SubState) -> Snippet {
        let snippet = self.plain(title, folder, tags);
        let mut manifest = snippet.manifest.clone();
        manifest.fragments[0].subscription = Some(SubscriptionRecord {
            url: URL.to_owned(),
            digest: if state == SubState::Edited {
                digest(b"something else")
            } else {
                digest(BODY.as_bytes())
            },
            ..SubscriptionRecord::default()
        });
        write_snippet_manifest(&snippet.package_path.join("snippet.toml"), &manifest).unwrap();
        self.cache(&snippet, state);
        self.library.load_snippet(&snippet.package_path).unwrap()
    }

    fn cache(&self, snippet: &Snippet, state: SubState) {
        let mut cached = CachedState::for_url(URL);
        cached.checked_at = Some("2026-01-01T00:00:00Z".to_owned());
        match state {
            SubState::Update => cached.upstream_digest = Some(digest(b"newer")),
            SubState::Problem => cached.problem = Some(Problem::Gone),
            SubState::Current | SubState::Edited => {}
        }
        StateStore::new(self.library.root())
            .save(snippet.loaded_fragments[0].id, &cached)
            .unwrap();
    }

    fn app(&self) -> App {
        App::new(self.library.clone(), &AppConfig::default()).unwrap()
    }
}

fn select(app: &mut App, id: Uuid) {
    let index = app
        .visible
        .iter()
        .position(|row| row.snippet_id == id)
        .expect("snippet is visible");
    app.list_state.select(Some(index));
    app.selected_id = Some(id);
    app.focus = Pane::List;
}

fn screen(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

/// The list rows on their own, so the other panes cannot satisfy a match.
fn list_rows(app: &App, width: u16) -> Vec<String> {
    use ratatui::widgets::{List, Widget};

    let items = crate::tui::snippet_list::items(app, width);
    let height = app.visible.len() as u16 * app.density.row_height();
    let area = ratatui::layout::Rect::new(0, 0, width, height);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    List::new(items).render(area, &mut buffer);
    (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect()
}

fn column(row: &str, needle: &str) -> usize {
    let at = row
        .find(needle)
        .unwrap_or_else(|| panic!("{needle}: {row:?}"));
    row[..at].chars().count()
}

fn status(app: &App) -> (&str, StatusLevel) {
    let status = app.status.as_ref().expect("a status message");
    (&status.text, status.level)
}

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn one_of_each(fixture: &Fixture) -> [(Snippet, SubState, &'static str); 4] {
    [
        (SubState::Current, "S✓"),
        (SubState::Update, "S↓"),
        (SubState::Edited, "S+"),
        (SubState::Problem, "S!"),
    ]
    .map(|(state, glyph)| {
        let snippet = fixture.subscribed(&format!("{state:?}"), "", &[], state);
        (snippet, state, glyph)
    })
}

#[test]
fn each_state_has_its_own_badge_and_colour() {
    let fixture = Fixture::new();
    let snippets = one_of_each(&fixture);
    let plain = fixture.plain("Plain", "", &[]);
    let app = fixture.app();

    assert!(!app.subscriptions.contains_key(&plain.id));
    for (snippet, state, glyph) in &snippets {
        let badge = &app.subscriptions[&snippet.id];
        assert_eq!(badge.state, *state);
        assert_eq!(
            (badge.place.as_str(), badge.path.as_str()),
            ("o/r", "skills/x/SKILL.md")
        );
        let spans = super::glyph(*state, app.theme);
        assert_eq!(format!("{}{}", spans[0].content, spans[1].content), *glyph);
        let color = match state {
            SubState::Current => app.theme.success,
            SubState::Update => app.theme.accent,
            SubState::Edited => app.theme.warning,
            SubState::Problem => app.theme.error,
        };
        assert_eq!(spans[0].style.fg, Some(app.theme.subscribe));
        assert_eq!(spans[1].style.fg, Some(color));
    }
}

#[test]
fn badges_share_one_column_in_both_densities() {
    let fixture = Fixture::new();
    let snippets = one_of_each(&fixture);
    let plain = fixture.plain("Plain", "", &[]);
    let mut app = fixture.app();

    for density in [TuiDensitySetting::Compact, TuiDensitySetting::Comfortable] {
        app.density = density;
        app.refresh_visible();
        let rows = list_rows(&app, 60);
        let height = usize::from(density.row_height());
        let mut columns = Vec::new();
        for (snippet, _, glyph) in &snippets {
            let index = app
                .visible
                .iter()
                .position(|row| row.snippet_id == snippet.id)
                .unwrap();
            // Compact rows carry the badge on their only line, comfortable
            // rows at the end of the second.
            columns.push(column(&rows[index * height + height - 1], glyph));
        }
        assert!(
            columns.windows(2).all(|pair| pair[0] == pair[1]),
            "{density:?}: {rows:#?}"
        );

        let index = app
            .visible
            .iter()
            .position(|row| row.snippet_id == plain.id)
            .unwrap();
        let plain_rows = rows[index * height..(index + 1) * height].concat();
        assert!(!plain_rows.contains('S'), "{plain_rows:?}");
        if density == TuiDensitySetting::Compact {
            // The slot is reserved: dates line up with and without a badge.
            // Two cells of badge, then the date's own leading space.
            let dated = columns[0] + 3;
            let date: String = rows[index].chars().skip(dated).take(6).collect();
            assert!(date.chars().all(|c| c.is_ascii_digit()), "{rows:#?}");
        } else {
            assert_eq!(columns[0], 58, "flush right: {rows:#?}");
        }
    }
}

#[test]
fn badges_follow_refresh_rescan_and_delete() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    let mut app = fixture.app();
    select(&mut app, snippet.id);
    app.preview_scroll = 7;

    fixture.cache(&snippet, SubState::Update);
    assert_eq!(app.subscriptions[&snippet.id].state, SubState::Current);
    app.refresh_subscription(snippet.id);
    assert_eq!(app.subscriptions[&snippet.id].state, SubState::Update);
    assert_eq!(app.selected_id, Some(snippet.id));
    assert_eq!(app.preview_scroll, 7);

    std::fs::write(&snippet.loaded_fragments[0].absolute_path, "local\n").unwrap();
    app.rescan().unwrap();
    assert_eq!(app.subscriptions[&snippet.id].state, SubState::Edited);

    app.apply_snippet_delete(snippet.id);
    assert!(app.subscriptions.is_empty());
}

#[test]
fn subscribed_row_sits_below_published_and_counts_subscriptions() {
    let fixture = Fixture::new();
    fixture.subscribed("Skill", "", &[], SubState::Current);
    fixture.plain("Plain", "", &[]);
    let app = fixture.app();

    let published = app
        .sidebar
        .rows
        .iter()
        .position(|row| row.item == SidebarItem::Published)
        .unwrap();
    let row = &app.sidebar.rows[published + 1];
    assert_eq!(row.item, SidebarItem::Subscribed);
    assert_eq!(row.label, "Subscribed");
    assert_eq!(row.count, 1);
}

#[test]
fn subscribed_filter_toggles_and_combines() {
    let fixture = Fixture::new();
    let tagged = fixture.subscribed("Alpha", "Code", &["cli"], SubState::Current);
    let other = fixture.subscribed("Beta", "Notes", &[], SubState::Current);
    fixture.plain("Gamma", "Code", &["cli"]);
    let mut app = fixture.app();
    let ids = |app: &App| {
        let mut ids = app
            .visible
            .iter()
            .map(|row| row.snippet_id)
            .collect::<Vec<_>>();
        ids.sort();
        ids
    };
    let mut both = vec![tagged.id, other.id];
    both.sort();

    app.sidebar.list_state.select(
        app.sidebar
            .rows
            .iter()
            .position(|row| row.item == SidebarItem::Subscribed),
    );
    app.focus = Pane::Sidebar;
    press(&mut app, KeyCode::Enter);
    assert!(app.filter.subscribed);
    assert_eq!(app.focus, Pane::Sidebar);
    assert_eq!(ids(&app), both);

    app.filter.folder = Some("Code".to_owned());
    app.refresh_visible();
    assert_eq!(ids(&app), [tagged.id]);
    app.filter.folder = None;
    app.filter.tag = Some("cli".to_owned());
    app.refresh_visible();
    assert_eq!(ids(&app), [tagged.id]);
    app.filter.tag = None;
    app.search.query = "hello".to_owned();
    app.refresh_visible();
    assert_eq!(ids(&app), both);
    app.search.query.clear();

    press(&mut app, KeyCode::Enter);
    assert!(!app.filter.subscribed);
    assert_eq!(app.visible.len(), 3);

    app.run_command(CommandId::LibraryToggleSubscribedFilter);
    assert!(app.filter.subscribed);
    assert_eq!(status(&app).0, "showing subscribed snippets only");
    app.run_command(CommandId::LibraryTogglePublishedFilter);
    assert!(app.filter.published && !app.filter.subscribed);
    app.run_command(CommandId::LibraryToggleSubscribedFilter);
    assert!(app.filter.subscribed && !app.filter.published);
    app.run_command(CommandId::LibraryClearFilter);
    assert!(app.filter.is_empty());
}

#[test]
fn subscribed_row_marks_updates_and_running_checks_when_wide_enough() {
    let fixture = Fixture::new();
    fixture.subscribed("Alpha", "", &[], SubState::Update);
    fixture.subscribed("Beta", "", &[], SubState::Update);
    fixture.subscribed("Gamma", "", &[], SubState::Current);
    let mut app = fixture.app();
    // Only the sidebar's cells: list rows carry `S↓` badges of their own.
    let row = |app: &mut App, width| {
        let rows = screen(app, width, 30);
        let sidebar = usize::from(app.layout.sidebar.width);
        rows.into_iter()
            .map(|row| row.chars().take(sidebar).collect::<String>())
            .find(|row| row.contains("Subscribed"))
            .unwrap()
    };

    let wide = row(&mut app, 140);
    assert!(wide.ends_with("↓2 3│"), "{wide:?}");
    app.subscription_check_running = true;
    let running = row(&mut app, 140);
    assert!(running.ends_with("… 3│"), "{running:?}");
    assert!(!running.contains('↓'), "{running:?}");

    app.subscription_check_running = false;
    // The sidebar is 24 cells unless the terminal itself is narrower.
    let narrow = row(&mut app, 19);
    assert!(narrow.ends_with(" 3│"), "{narrow:?}");
    assert!(!narrow.contains('↓'), "{narrow:?}");
}

#[test]
fn preview_header_tags_the_title_and_shortens_the_path_last() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &["cli"], SubState::Current);
    let plain = fixture.plain("Plain", "", &[]);
    let mut app = fixture.app();
    select(&mut app, snippet.id);
    let source_row = |app: &mut App, width| {
        screen(app, width, 30)
            .into_iter()
            .find(|row| row.contains("o/r  "))
    };

    let wide = source_row(&mut app, 160).unwrap();
    assert!(wide.contains("o/r  skills/x/SKILL.md"), "{wide:?}");
    assert!(wide.contains("checked "), "{wide:?}");
    assert!(wide.contains(" ago"), "{wide:?}");
    for gone in ["source", "GitHub", "·"] {
        let header = wide.rsplit('│').nth(1).unwrap();
        assert!(!header.contains(gone), "{gone}: {header:?}");
    }
    assert!(
        screen(&mut app, 160, 30)
            .iter()
            .any(|row| row.contains("[sub] Skill"))
    );

    let narrow = source_row(&mut app, 75).unwrap();
    assert!(narrow.contains("o/r  "), "{narrow:?}");
    assert!(narrow.contains("SKILL.md"), "{narrow:?}");
    assert!(!narrow.contains("checked"), "{narrow:?}");

    let long = "A very long title that cannot fit the preview of a narrow terminal";
    let long = fixture.subscribed(long, "", &[], SubState::Current);
    let mut narrow_app = fixture.app();
    select(&mut narrow_app, long.id);
    let rows = screen(&mut narrow_app, 75, 30);
    let title = rows
        .iter()
        .find(|row| row.contains("[sub] A very"))
        .unwrap();
    assert!(title.contains('…') && title.contains("S✓"), "{title:?}");

    screen(&mut app, 160, 30);
    let subscribed_fragments = app.layout.preview_fragments;
    let subscribed_content = app.layout.preview_content;
    select(&mut app, plain.id);
    assert_eq!(source_row(&mut app, 160), None);
    // The plain snippet has no tags row and no source row.
    assert_eq!(app.layout.preview_fragments.y + 1, subscribed_fragments.y);
    assert_eq!(app.layout.preview_content.y + 2, subscribed_content.y);

    // The fragment line is still where a click lands.
    select(&mut app, snippet.id);
    screen(&mut app, 160, 30);
    let area = app.layout.preview_fragments;
    app.handle_mouse(ratatui::crossterm::event::MouseEvent {
        kind: ratatui::crossterm::event::MouseEventKind::Down(
            ratatui::crossterm::event::MouseButton::Left,
        ),
        column: area.x,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.fragments_expanded);
}

#[test]
fn a_check_that_never_ran_says_so() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    StateStore::new(fixture.library.root()).remove(snippet.loaded_fragments[0].id);
    let mut app = fixture.app();
    select(&mut app, snippet.id);

    let rows = screen(&mut app, 160, 30);
    assert!(rows.iter().any(|row| row.contains("not checked yet")));
}

#[test]
fn editing_subscribed_content_is_refused_before_the_editor() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    let mut app = fixture.app();
    select(&mut app, snippet.id);
    let selector = app.catalog.citation_prefix(snippet.id);
    let refusal = format!("read-only subscription; detach: snip subscribe detach {selector}");

    let effects = app.run_command(CommandId::SnippetEditContent);
    assert!(effects.is_empty());
    assert_eq!(status(&app), (refusal.as_str(), StatusLevel::Error));

    // A lock does not replace the advice: `--force` cannot edit this either.
    app.run_command(CommandId::SnippetToggleLock);
    app.status = None;
    assert!(app.run_command(CommandId::SnippetEditContent).is_empty());
    assert_eq!(status(&app).0, refusal);
    app.run_command(CommandId::SnippetToggleLock);

    // Prose beside the content stays editable.
    for command in [CommandId::SnippetEditNote, CommandId::SnippetEditReadme] {
        assert!(matches!(
            app.run_command(command).as_slice(),
            [Effect::SpawnEditor { .. }]
        ));
    }
}

#[test]
fn copying_subscribed_content_still_works() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    let mut app = fixture.app();
    select(&mut app, snippet.id);

    assert!(matches!(
        app.run_command(CommandId::CopyContent).as_slice(),
        [Effect::CopyToClipboard { text, .. }] if text == BODY
    ));
}

#[test]
fn the_gui_editor_opens_with_a_local_edit_notice() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    let plain = fixture.plain("Plain", "", &[]);
    let mut app = fixture.app();

    select(&mut app, snippet.id);
    assert!(matches!(
        app.run_command(CommandId::SnippetOpenGui).as_slice(),
        [Effect::OpenInGuiEditor {
            notice: Some("changes will count as local edits"),
            ..
        }]
    ));
    select(&mut app, plain.id);
    assert!(matches!(
        app.run_command(CommandId::SnippetOpenGui).as_slice(),
        [Effect::OpenInGuiEditor { notice: None, .. }]
    ));
}

fn rename(app: &mut App) {
    app.run_command(CommandId::SnippetRename);
    press(app, KeyCode::Char('x'));
    press(app, KeyCode::Enter);
}

fn move_to(app: &mut App, folder: &str) {
    app.run_command(CommandId::SnippetMove);
    let Some(Modal::Picker(picker)) = app.modal.as_mut() else {
        panic!("expected the folder picker");
    };
    picker.selected = picker
        .items()
        .iter()
        .position(|item| item.value == folder)
        .unwrap();
    press(app, KeyCode::Enter);
}

#[test]
fn moving_or_renaming_a_subscribed_snippet_mentions_symlinks() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    let plain = fixture.plain("Plain", "Code", &[]);
    let mut app = fixture.app();

    select(&mut app, snippet.id);
    rename(&mut app);
    assert_eq!(status(&app).0, "snippet renamed · update symlinks to it");
    select(&mut app, snippet.id);
    move_to(&mut app, "Code");
    assert_eq!(status(&app).0, "snippet moved · update symlinks to it");

    select(&mut app, plain.id);
    rename(&mut app);
    assert_eq!(status(&app).0, "snippet renamed");
    // The subscription survived both changes and is still tracked.
    assert_eq!(app.subscriptions[&snippet.id].state, SubState::Current);
}

#[test]
fn renaming_a_folder_that_holds_a_subscription_mentions_symlinks() {
    let fixture = Fixture::new();
    fixture.subscribed("Skill", "Code/Skills", &[], SubState::Current);
    fixture.plain("Plain", "Notes", &[]);
    let mut app = fixture.app();
    let rename_folder = |app: &mut App, path: &str| {
        app.sidebar.list_state.select(
            app.sidebar
                .rows
                .iter()
                .position(|row| row.item == SidebarItem::Folder(path.to_owned())),
        );
        app.focus = Pane::Sidebar;
        app.run_command(CommandId::FolderRename);
        press(app, KeyCode::Char('x'));
        press(app, KeyCode::Enter);
    };

    rename_folder(&mut app, "Code");
    assert_eq!(status(&app).0, "folder renamed · update symlinks to it");
    rename_folder(&mut app, "Notes");
    assert_eq!(status(&app).0, "folder renamed");
}

#[test]
fn notes_and_tags_leave_a_subscription_alone() {
    let fixture = Fixture::new();
    let snippet = fixture.subscribed("Skill", "", &[], SubState::Current);
    let mut app = fixture.app();
    select(&mut app, snippet.id);

    app.run_command(CommandId::SnippetTogglePin);
    assert_eq!(status(&app).0, "snippet updated");
    assert_eq!(app.subscriptions[&snippet.id].state, SubState::Current);
    let path: PathBuf = snippet.loaded_fragments[0].absolute_path.clone();
    assert_eq!(
        app.catalog.get(snippet.id).unwrap().loaded_fragments[0].absolute_path,
        path
    );
}
