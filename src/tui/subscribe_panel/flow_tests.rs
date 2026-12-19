//! The panel, the prompts and the background work, against a fake `curl` that
//! serves files from a directory. Nothing here reaches the network.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::{AppConfig, GitConfig, SubscribeConfig};
use crate::domain::{Snippet, UpdateRule};
use crate::filesystem::Library;
use crate::git::{Branch, RepoState, Status, Unavailable};
use crate::service::{CreateOptions, EditOptions, create_snippet, edit_snippet};
use crate::subscribe::ops::{self, Located};
use crate::subscribe::{AddOptions, Fetcher, SubState};
use crate::tui::app::{App, Effect};
use crate::tui::event::AppEvent;
use crate::tui::modal::{Modal, Recognized};
use crate::tui::persist::SessionState;
use crate::tui::preview::PreviewTarget;
use crate::tui::state::{Pane, SortMode, StatusLevel};

/// Serves `www/<last URL segment>`. While `gate` exists, requests hang.
/// `<name>.exit` makes curl itself fail.
const CURL: &str = r#"#!/bin/sh
here=$(dirname "$0")
previous= dump= url= etag=
for argument in "$@"; do
  case "$previous" in
    --dump-header) dump=$argument ;;
    --url) url=$argument ;;
    --header) etag=${argument#If-None-Match: } ;;
  esac
  previous=$argument
done
echo "$url" >> "$here/requests"
while [ -f "$here/gate" ]; do sleep 0.02; done
file="$here/www/${url##*/}"
if [ -f "$file.exit" ]; then exit "$(cat "$file.exit")"; fi
if [ ! -f "$file" ]; then printf 'HTTP/2 404 \r\n\r\n' > "$dump"; exit 0; fi
tag="\"$(cksum < "$file" | tr ' ' -)\""
if [ "$etag" = "$tag" ]; then printf 'HTTP/2 304 \r\n\r\n' > "$dump"; exit 0; fi
printf 'HTTP/2 200 \r\ncontent-type: text/plain\r\netag: %s\r\n\r\n' "$tag" > "$dump"
cat "$file"
"#;

const PATIENCE: Duration = Duration::from_secs(20);

struct World {
    temp: tempfile::TempDir,
    library: Library,
}

struct Session {
    app: App,
    events: Receiver<AppEvent>,
}

impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let library = Library::init(&temp.path().join("Flow.sniplib"), None).unwrap();
        let bin = temp.path().join("bin");
        std::fs::create_dir_all(bin.join("www")).unwrap();
        std::fs::write(bin.join("source"), CURL).unwrap();
        // Written by another process, so that a concurrent fork in this one
        // cannot hold it open and make running it fail (ETXTBSY).
        let installed = Command::new("sh")
            .args(["-c", "cp source curl && chmod 755 curl"])
            .current_dir(&bin)
            .status()
            .unwrap();
        assert!(installed.success());
        Self { temp, library }
    }

    fn bin(&self, name: &str) -> PathBuf {
        self.temp.path().join("bin").join(name)
    }

    fn serve(&self, name: &str, content: &str) {
        std::fs::write(self.bin("www").join(name), content).unwrap();
    }

    fn close_gate(&self) {
        std::fs::write(self.bin("gate"), "").unwrap();
    }

    fn open_gate(&self) {
        std::fs::rename(self.bin("gate"), self.bin("gate.open")).unwrap();
    }

    fn requests(&self) -> usize {
        std::fs::read_to_string(self.bin("requests"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn fetcher(&self) -> Fetcher {
        Fetcher::new(self.bin("curl"), self.bin("no-gh"))
    }

    /// A subscription to `name`, created as the CLI does it.
    fn subscribe(&self, name: &str, content: &str, rule: Option<UpdateRule>) -> Snippet {
        self.serve(name, content);
        let Located::Ready(candidate) =
            ops::fetch_candidate(&self.fetcher(), &url(name), None).unwrap()
        else {
            panic!("not one file");
        };
        let options = AddOptions {
            update: rule,
            ..AddOptions::default()
        };
        ops::add(&self.library, &candidate, &options).unwrap()
    }

    fn plain(&self, title: &str, content: &str) -> Snippet {
        create_snippet(
            &self.library,
            &CreateOptions {
                title: title.to_owned(),
                language: "text".to_owned(),
                content: content.to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap()
    }

    fn on_disk(&self, snippet: &Snippet) -> String {
        std::fs::read_to_string(&snippet.loaded_fragments[0].absolute_path).unwrap()
    }

    fn edit_on_disk(&self, snippet: &Snippet, content: &str) {
        std::fs::write(&snippet.loaded_fragments[0].absolute_path, content).unwrap();
    }

    fn session(&self) -> Session {
        self.session_with(&AppConfig::default())
    }

    /// As in the event loop: Git has not been looked at yet.
    fn session_with(&self, config: &AppConfig) -> Session {
        let mut app = App::new_for_tui(
            self.library.clone(),
            config,
            SessionState::default(),
            crate::keys::Keymap::defaults(),
            0,
        )
        .unwrap();
        app.config_path = self.temp.path().join("config.toml");
        app.subscribe.set_fetcher(self.fetcher());
        let (sender, events) = channel();
        app.set_git_sender(sender.clone());
        app.set_subscribe_sender(sender);
        app.focus = Pane::List;
        Session { app, events }
    }
}

impl Session {
    fn press(&mut self, code: KeyCode) -> Vec<Effect> {
        self.app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(&mut self, key: char) {
        self.app
            .handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL));
    }

    fn type_text(&mut self, text: &str) {
        for key in text.chars() {
            self.press(KeyCode::Char(key));
        }
    }

    fn select(&mut self, snippet: &Snippet) {
        let index = self
            .app
            .visible
            .iter()
            .position(|row| row.snippet_id == snippet.id)
            .expect("the snippet is visible");
        self.app.list_state.select(Some(index));
        self.app.selected_id = Some(snippet.id);
    }

    /// Handles background events as the event loop does, until `done`.
    fn wait(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(&self.app) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            self.handle(event);
        }
    }

    fn handle(&mut self, event: AppEvent) {
        let mut dirty = false;
        crate::tui::handle_app_event(&mut self.app, event, &mut dirty);
        if dirty {
            self.app.keeping_preview_scroll(App::rescan).unwrap();
        }
    }

    fn without_git(&mut self) {
        self.app.handle_git_probed(
            Err(Unavailable::NotARepository),
            None,
            Duration::from_millis(1),
        );
    }

    fn state(&self, snippet: &Snippet) -> SubState {
        self.app.subscriptions[&snippet.id].state
    }

    fn status(&self) -> (&str, StatusLevel) {
        let status = self.app.status.as_ref().expect("a status message");
        (&status.text, status.level)
    }

    fn url_prompt(&self) -> &crate::tui::modal::UrlModal {
        match &self.app.modal {
            Some(Modal::Url(modal)) => modal,
            other => panic!("not the URL prompt: {other:?}"),
        }
    }

    fn screen(&mut self, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let app = &mut self.app;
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

    #[track_caller]
    fn sees(&mut self, width: u16, height: u16, expected: &[&str]) {
        let screen = self.screen(width, height);
        for text in expected {
            assert!(
                screen.iter().any(|row| row.contains(text)),
                "{text:?} is missing at {width}x{height}: {screen:#?}"
            );
        }
    }
}

fn url(name: &str) -> String {
    format!("https://github.com/o/r/blob/main/docs/{name}")
}

fn with_rule(rule: UpdateRule) -> AppConfig {
    AppConfig {
        subscribe: Some(SubscribeConfig {
            update: rule,
            ..SubscribeConfig::default()
        }),
        ..AppConfig::default()
    }
}

fn numbered(prefix: &str) -> String {
    (0..80).map(|line| format!("{prefix} {line}\n")).collect()
}

fn git_status() -> Status {
    Status {
        branch: Branch::Named {
            name: "main".to_owned(),
        },
        upstream: None,
        ahead: 0,
        behind: 0,
        staged: 0,
        unstaged: 0,
        untracked: 0,
        conflicted: Vec::new(),
        state: RepoState::Clean,
        head_oid: None,
        last_commit: None,
        upstream_commit: None,
    }
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

fn init_repository(library: &Library) {
    crate::git::init(library.root()).unwrap();
    git(library.root(), &["config", "user.name", "snip CI"]);
    git(
        library.root(),
        &["config", "user.email", "ci@example.invalid"],
    );
    git(library.root(), &["config", "commit.gpgsign", "false"]);
    git(library.root(), &["add", "-A"]);
    git(library.root(), &["commit", "-q", "-m", "initial"]);
}

// ---------------------------------------------------------------------------
// Panel

#[test]
fn panel_shows_the_verdict_the_snippet_and_the_library() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    world.subscribe("other.md", "other\n", Some(UpdateRule::Apply));
    let plain = world.plain("Plain", "text\n");
    let mut session = world.session();

    for simplified in [false, true] {
        session.app.simplified_ui = simplified;
        session.select(&skill);
        session.ctrl('f');
        session.sees(
            100,
            32,
            &[
                " Subscriptions ",
                "● everything is up to date",
                "2 subscribed",
                "─ THIS SNIPPET ─",
                "title       guide",
                "S✓ current",
                "source      o/r  docs/guide.md",
                "rule        same as library (check)",
                "u  update",
                "c  check",
                "D  diff",
                "d  detach",
                "─ LIBRARY ─",
                "─ SYNC ON STARTUP ─",
                "i  change",
                "[ ] manual  do nothing until you check or update",
                "[x] check   look for updates, leave files alone",
                "[ ] apply   look for updates and write them",
                "last check",
                "C  check all",
                "C  check all   U  update all   n  new from url",
                "Esc / Ctrl-f  close",
            ],
        );
        let screen = session.screen(100, 32).join("\n");
        assert!(!screen.contains("subscribe this snippet"), "{screen}");

        session.select(&plain);
        let screen = session.screen(100, 32).join("\n");
        assert!(screen.contains("not subscribed"), "{screen}");
        assert!(screen.contains("a  subscribe this snippet"), "{screen}");
        for hidden in ["u  update", "D  diff", "m  rule", "d  detach"] {
            assert!(!screen.contains(hidden), "{hidden}: {screen}");
        }
        session.ctrl('f');
    }
}

#[test]
fn panel_fits_narrow_and_short_terminals() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let mut session = world.session();
    session.select(&skill);
    session.ctrl('f');

    // Nothing may reach the border: each inner row ends with a blank or the
    // rule of a section.
    for width in [30, 40, 52, 64] {
        let screen = session.screen(width, 40);
        let panel: Vec<_> = screen.iter().filter(|row| row.contains("│")).collect();
        assert!(!panel.is_empty());
        session.sees(
            width,
            40,
            &["THIS SNIPPET", "LIBRARY", "u  update", "check all"],
        );
    }
    // Narrow panels wrap the explanation and keep every rule name.
    for width in [30, 36] {
        session.sees(
            width,
            48,
            &["i  change", "[ ] manual", "[x] check", "[ ] apply", "until"],
        );
    }

    // Too short for everything: the rest can be scrolled to.
    session.sees(64, 14, &["THIS SNIPPET", "↓ more"]);
    let top = session.screen(64, 14).join("\n");
    assert!(!top.contains("Ctrl-f"), "{top}");
    session.press(KeyCode::End);
    session.sees(64, 14, &["Esc / Ctrl-f  close"]);
    assert!(session.app.subscribe.scroll < 100);
    session.press(KeyCode::Home);
    session.sees(64, 14, &["↓ more"]);
    assert_eq!(session.app.selected_id, Some(skill.id));
}

#[test]
fn panels_close_each_other() {
    let world = World::new();
    let mut session = world.session();
    let open = |session: &Session| {
        let app = &session.app;
        [app.git.open, app.gist.open, app.subscribe.open]
    };
    session.ctrl('g');
    assert_eq!(open(&session), [true, false, false]);
    session.ctrl('f');
    assert_eq!(open(&session), [false, false, true]);
    session.ctrl('s');
    assert_eq!(open(&session), [false, true, false]);
    session.ctrl('f');
    session.ctrl('g');
    assert_eq!(open(&session), [true, false, false]);
    session.ctrl('f');
    session.press(KeyCode::Esc);
    assert_eq!(open(&session), [false, false, false]);
}

#[test]
fn rules_cycle_and_the_startup_rule_is_saved() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let mut session = world.session();
    session.select(&skill);
    session.app.preview_scroll = 3;
    session.ctrl('f');
    for expected in [
        Some(UpdateRule::Manual),
        Some(UpdateRule::Check),
        Some(UpdateRule::Apply),
        None,
    ] {
        session.press(KeyCode::Char('m'));
        let stored = world.library.resolve_one(&skill.id.to_string()).unwrap();
        assert_eq!(stored.subscribed_fragment().unwrap().1.rule(), expected);
    }
    assert_eq!(session.status().0, "update rule: same as library (check)");
    assert_eq!(session.app.preview_scroll, 3);

    std::fs::write(
        &session.app.config_path,
        "schema_version = 1\nfuture = \"kept\"\n",
    )
    .unwrap();
    for expected in ["apply", "manual", "check"] {
        session.press(KeyCode::Char('i'));
        let saved = AppConfig::load_from(&session.app.config_path).unwrap();
        assert_eq!(saved.subscribe_update().label(), expected);
        assert_eq!(saved.extra["future"].as_str(), Some("kept"));
        assert_eq!(session.app.subscribe.default_rule.label(), expected);
    }
    assert_eq!(session.status().0, "sync on startup: check");
}

#[test]
fn source_actions_and_detach() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let mut session = world.session();
    session.select(&skill);
    session.ctrl('f');

    let opened = session.press(KeyCode::Char('o'));
    assert!(matches!(&opened[..], [Effect::OpenUrl(opened)] if *opened == url("guide.md")));
    let copied = session.press(KeyCode::Char('y'));
    assert!(
        matches!(&copied[..], [Effect::CopyToClipboard { text, .. }] if *text == url("guide.md"))
    );

    session.press(KeyCode::Char('d'));
    assert!(matches!(session.app.modal, Some(Modal::Confirm(_))));
    session.press(KeyCode::Char('n'));
    assert!(session.app.subscriptions.contains_key(&skill.id));
    session.press(KeyCode::Char('d'));
    session.press(KeyCode::Char('y'));
    assert!(session.app.subscriptions.is_empty());
    assert_eq!(world.on_disk(&skill), "one\n");
    assert_eq!(
        session.status().0,
        "subscription detached; the content is editable"
    );
}

// ---------------------------------------------------------------------------
// Adding

#[test]
fn adding_from_a_url_prefills_everything_and_selects_the_snippet() {
    let world = World::new();
    world.serve("guide.md", "hello\r\n");
    create_snippet(
        &world.library,
        &CreateOptions {
            title: "Neighbour".to_owned(),
            folder: Some("Docs".to_owned()),
            language: "text".to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap();
    let config = AppConfig {
        default_tags: vec!["remote".to_owned()],
        ..AppConfig::default()
    };
    let mut session = world.session_with(&config);
    session.app.filter.folder = Some("Docs".to_owned());
    session.app.refresh_visible();
    session.ctrl('f');
    session.press(KeyCode::Char('n'));

    let revision = "0123456789012345678901234567890123456789";
    session.type_text(&format!("github.com/o/r/blob/{revision}/docs/guide.md"));
    // Recognised offline, before anything is asked.
    assert_eq!(world.requests(), 0);
    session.sees(
        100,
        30,
        &[
            "New snippet from a URL",
            "o/r  docs/guide.md",
            "pinned to revision 0123456",
            "Enter fetch",
        ],
    );
    session.press(KeyCode::Enter);
    assert!(session.url_prompt().busy.is_some());
    assert!(session.app.status.is_none());
    session.wait("the title prompt", |app| {
        matches!(app.modal, Some(Modal::Input(_)))
    });
    let Some(Modal::Input(title)) = &session.app.modal else {
        unreachable!()
    };
    assert_eq!(title.value, "guide");
    session.type_text(" two");
    session.press(KeyCode::Enter);
    let Some(Modal::Picker(folders)) = &session.app.modal else {
        panic!("not the folder picker");
    };
    assert_eq!(folders.selected_value().as_deref(), Some("Docs"));
    session.press(KeyCode::Enter);
    session.wait("the snippet", |app| app.modal.is_none());

    let created = session.app.selected_snippet().unwrap().clone();
    assert_eq!(created.title, "guide two");
    assert_eq!(created.folder, "Docs");
    assert_eq!(created.tags, ["remote"]);
    assert_eq!(world.on_disk(&created), "hello\r\n");
    assert_eq!(session.state(&created), SubState::Current);
    assert!(!session.app.subscribe.open);
    let (text, level) = session.status();
    assert_eq!(level, StatusLevel::Info);
    assert_eq!(
        text,
        "subscribed; the link was pinned to revision 0123456; following the latest version"
    );
}

#[test]
fn a_new_snippet_is_shown_even_if_the_filter_would_hide_it() {
    let world = World::new();
    world.serve("guide.md", "hello\n");
    world.plain("Needle", "x\n");
    let mut session = world.session();
    session.app.search.query = "needle".to_owned();
    session.app.refresh_visible();
    session.ctrl('f');
    session.press(KeyCode::Char('n'));
    session.type_text(&url("guide.md"));
    session.press(KeyCode::Enter);
    session.wait("the title", |app| {
        matches!(app.modal, Some(Modal::Input(_)))
    });
    session.press(KeyCode::Enter);
    session.press(KeyCode::Enter);
    session.wait("the snippet", |app| app.modal.is_none());
    assert_eq!(session.app.selected_snippet().unwrap().title, "guide");
}

#[test]
fn errors_stay_in_the_url_prompt_until_it_is_corrected() {
    let world = World::new();
    world.serve("guide.md", "hello\n");
    let mut session = world.session();
    session.ctrl('f');
    session.press(KeyCode::Char('n'));

    session.type_text("http://example.com/a");
    assert!(matches!(
        session.url_prompt().recognized,
        Recognized::Unusable(_)
    ));
    assert!(session.url_prompt().error.is_none(), "still typing");
    session.press(KeyCode::Enter);
    let prompt = session.url_prompt();
    assert_eq!(prompt.error.as_deref(), Some("http:// is not encrypted"));
    assert!(prompt.hint.is_some());
    assert_eq!(world.requests(), 0);

    for _ in 0..40 {
        session.press(KeyCode::Backspace);
    }
    assert!(session.url_prompt().error.is_none());
    session.type_text(&url("guid.md"));
    session.press(KeyCode::Enter);
    session.wait(
        "the error",
        |app| matches!(&app.modal, Some(Modal::Url(prompt)) if prompt.error.is_some()),
    );
    assert_eq!(session.url_prompt().input.value, url("guid.md"));
    assert!(session.url_prompt().busy.is_none());
    session.sees(
        80,
        24,
        &["the file no longer exists", "install the GitHub CLI"],
    );
    session.sees(34, 24, &["the file no longer"]);

    // Correct the typo in place.
    for _ in 0..3 {
        session.press(KeyCode::Left);
    }
    session.press(KeyCode::Char('e'));
    session.press(KeyCode::Enter);
    session.wait("the title", |app| {
        matches!(app.modal, Some(Modal::Input(_)))
    });
    assert!(session.app.status.is_none());
}

#[test]
fn a_closed_or_edited_prompt_ignores_the_late_answer() {
    let world = World::new();
    world.serve("guide.md", "hello\n");
    let mut session = world.session();
    world.close_gate();
    session.ctrl('f');
    session.press(KeyCode::Char('n'));
    session.type_text(&url("guide.md"));
    session.press(KeyCode::Enter);
    // A second Enter does not start a second request.
    session.press(KeyCode::Enter);
    session.press(KeyCode::Esc);
    assert!(session.app.modal.is_none());
    session.press(KeyCode::Char('n'));
    world.open_gate();
    let event = session.events.recv_timeout(PATIENCE).unwrap();
    session.handle(event);
    assert_eq!(session.url_prompt().input.value, "");
    assert!(session.url_prompt().error.is_none());
    assert_eq!(world.requests(), 1);
}

#[test]
fn a_gist_with_several_files_asks_which_one() {
    let world = World::new();
    let id = "5b0e0062eb8e9654adad7bb1d81cc75f";
    let sha = "0123456789012345678901234567890123456789";
    let raw = |name: &str| format!("https://gist.githubusercontent.com/me/{id}/raw/{sha}/{name}");
    world.serve(
        id,
        &serde_json::json!({"files": {
            "a.md": {"raw_url": raw("a.md"), "size": 2},
            "b.sh": {"raw_url": raw("b.sh"), "size": 2},
        }})
        .to_string(),
    );
    let mut session = world.session();
    session.ctrl('f');
    session.press(KeyCode::Char('n'));
    session.type_text(&format!("https://gist.github.com/me/{id}"));
    session.press(KeyCode::Enter);
    session.wait("the files", |app| {
        matches!(app.modal, Some(Modal::Picker(_)))
    });
    session.sees(80, 24, &["File to follow", "a.md", "b.sh"]);
    session.press(KeyCode::Down);

    // An error stays in the picker too.
    session.press(KeyCode::Enter);
    session.wait(
        "the error",
        |app| matches!(&app.modal, Some(Modal::Picker(picker)) if picker.error.is_some()),
    );
    world.serve("b.sh", "echo\n");
    session.press(KeyCode::Enter);
    session.wait("the title", |app| {
        matches!(app.modal, Some(Modal::Input(_)))
    });
    session.press(KeyCode::Enter);
    session.press(KeyCode::Enter);
    session.wait("the snippet", |app| app.modal.is_none());
    let created = session.app.selected_snippet().unwrap();
    assert_eq!(created.title, "b.sh");
    assert_eq!(created.loaded_fragments[0].language, "shell");
}

// ---------------------------------------------------------------------------
// Attaching

fn attach(session: &mut Session, name: &str) {
    if !session.app.subscribe.open {
        session.ctrl('f');
    }
    session.press(KeyCode::Char('a'));
    session.type_text(&url(name));
    session.press(KeyCode::Enter);
}

#[test]
fn attaching_identical_content_links_at_once() {
    let world = World::new();
    world.serve("guide.md", "same\n");
    let plain = world.plain("Mine", "same\n");
    let mut session = world.session();
    session.select(&plain);
    attach(&mut session, "guide.md");
    session.wait("the subscription", |app| {
        app.modal.is_none() && app.subscriptions.contains_key(&plain.id)
    });
    assert!(session.app.subscribe.view.is_none());
    assert!(session.app.subscribe.open);
    assert_eq!(session.app.selected_snippet().unwrap().title, "Mine");
    assert_eq!(session.status().0, "subscribed to o/r  docs/guide.md");
}

#[test]
fn attaching_different_content_asks_first() {
    let world = World::new();
    world.serve("guide.md", "theirs\n");
    let plain = world.plain("Mine", "mine\n");
    let mut session = world.session();
    session.select(&plain);
    attach(&mut session, "guide.md");
    session.wait("the diff", |app| app.subscribe.view.is_some());
    session.sees(
        100,
        30,
        &["Diff of Mine", "replace with o/r", "- mine", "+ theirs"],
    );
    session.press(KeyCode::Esc);
    assert!(session.app.subscribe.open && session.app.subscribe.view.is_none());
    assert!(session.app.subscriptions.is_empty());
    assert_eq!(world.on_disk(&plain), "mine\n");

    attach(&mut session, "guide.md");
    session.wait("the diff", |app| app.subscribe.view.is_some());
    // Changed behind the diff: show the new one, replace nothing.
    world.edit_on_disk(&plain, "mine, later\n");
    session.press(KeyCode::Enter);
    session.wait("the refreshed diff", |app| !app.subscribe.is_writing());
    assert_eq!(world.on_disk(&plain), "mine, later\n");
    session.sees(100, 30, &["- mine, later", "current diff."]);

    session.press(KeyCode::Enter);
    session.wait("the subscription", |app| {
        app.subscriptions.contains_key(&plain.id)
    });
    assert_eq!(world.on_disk(&plain), "theirs\n");
    assert!(session.app.subscribe.view.is_none());
}

#[test]
fn a_locked_snippet_cannot_be_attached_or_pulled() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let plain = world.plain("Mine", "mine\n");
    for snippet in [&skill, &plain] {
        edit_snippet(
            &world.library,
            &snippet.id.to_string(),
            &EditOptions {
                locked: Some(true),
                ..EditOptions::default()
            },
        )
        .unwrap();
    }
    let mut session = world.session();
    session.ctrl('f');
    for (snippet, key) in [(&skill, 'u'), (&plain, 'a')] {
        session.select(snippet);
        session.press(KeyCode::Char(key));
        assert_eq!(
            session.status(),
            (
                "snippet is locked; use the CLI with --force",
                StatusLevel::Error
            )
        );
        assert!(session.app.modal.is_none() && session.app.subscribe.run.is_none());
    }
}

#[test]
fn the_panel_counts_what_differs_and_explains_a_snippets_own_rule() {
    let world = World::new();
    let own = world.subscribe("guide.md", "one\n", Some(UpdateRule::Apply));
    let edited = world.subscribe("edited.md", "one\n", None);
    world.subscribe("same.md", "one\n", None);
    world.edit_on_disk(&edited, "mine\n");
    let mut session = world.session();
    session.select(&own);
    session.ctrl('f');
    session.sees(
        100,
        40,
        &[
            "3 subscribed",
            "  1 edited",
            "rule        apply  look for updates and write them",
        ],
    );
    let screen = session.screen(100, 40).join("\n");
    assert!(!screen.contains("2 current") && !screen.contains("subscribed ·"));
    session.sees(48, 48, &["rule        apply"]);
}

// ---------------------------------------------------------------------------
// Diff

#[test]
fn the_diff_scrolls_and_applies_what_was_reviewed() {
    let world = World::new();
    let skill = world.subscribe("guide.md", &numbered("old"), None);
    world.serve("guide.md", &numbered("new"));
    let mut session = world.session();
    session.select(&skill);
    session.ctrl('f');
    session.press(KeyCode::Char('D'));
    session.sees(100, 30, &["fetching the diff…"]);
    assert!(session.app.status.is_none());
    session.wait("the diff", |app| app.subscribe.view.is_some());
    session.sees(100, 30, &["+80 −80", "update from o/r", "- old 0"]);
    for _ in 0..4 {
        session.press(KeyCode::Char('j'));
    }
    let screen = session.screen(100, 30).join("\n");
    assert!(!screen.contains("- old 2\n") && screen.contains("- old 3"));
    session.press(KeyCode::Char('G'));
    session.sees(100, 30, &["+ new 79", "161/161"]);
    session.press(KeyCode::Char('k'));
    session.sees(100, 30, &["160/161"]);
    session.sees(36, 12, &["+ new 60", "Enter  apply    Esc  close "]);

    session.press(KeyCode::Enter);
    session.wait("the update", |app| app.subscribe.run.is_none());
    assert!(session.app.subscribe.view.is_none());
    assert_eq!(world.on_disk(&skill), numbered("new"));
    assert_eq!(session.status(), ("guide updated", StatusLevel::Info));
}

#[test]
fn a_background_result_leaves_an_open_diff_alone() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let items = ops::list(&world.library).unwrap();
    let cancel = crate::subscribe::Cancel::default();
    let unchanged = ops::check(
        &world.library,
        &world.fetcher(),
        &items,
        &cancel,
        &mut |_| {},
    );
    world.serve("guide.md", "two\n");
    let mut session = world.session();
    session.select(&skill);
    session.ctrl('f');
    session.press(KeyCode::Char('D'));
    session.wait("the diff", |app| app.subscribe.view.is_some());
    session.handle(AppEvent::Subscribe(crate::tui::app::SubscribeEvent::Item {
        run: u64::MAX,
        item: Box::new(unchanged[0].clone()),
    }));
    assert!(session.app.subscribe.view.is_some());
}

#[test]
fn applying_after_upstream_changed_again_refreshes_the_diff() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    world.serve("guide.md", "two\n");
    let mut session = world.session();
    session.select(&skill);
    session.ctrl('f');
    session.press(KeyCode::Char('D'));
    session.wait("the diff", |app| app.subscribe.view.is_some());

    world.serve("guide.md", "three\n");
    session.press(KeyCode::Enter);
    session.wait("the end", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&skill), "one\n", "nothing may be written");
    session.sees(
        100,
        30,
        &["- one", "+ three", "upstream changed again since it was"],
    );
    assert!(session.app.status.is_none());

    session.press(KeyCode::Enter);
    session.wait("the update", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&skill), "three\n");
}

#[test]
fn pulling_over_local_edits_shows_the_diff_first() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    world.edit_on_disk(&skill, "edited\n");
    let mut session = world.session();
    session.select(&skill);
    assert_eq!(session.state(&skill), SubState::Edited);
    session.ctrl('f');
    session.press(KeyCode::Char('u'));
    session.wait("the diff", |app| app.subscribe.view.is_some());
    session.sees(100, 30, &["- edited", "+ one"]);
    assert_eq!(world.on_disk(&skill), "edited\n");
    session.press(KeyCode::Char('u'));
    session.wait("the update", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&skill), "one\n");
    assert_eq!(session.state(&skill), SubState::Current);
}

#[test]
fn a_diff_without_changes_or_without_network_only_says_so() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let mut session = world.session();
    session.select(&skill);
    session.ctrl('f');
    session.press(KeyCode::Char('D'));
    session.wait("the answer", |app| app.status.is_some());
    assert_eq!(session.status(), ("no changes upstream", StatusLevel::Info));

    session.app.status = None;
    world.serve("guide.md.exit", "6");
    session.press(KeyCode::Char('D'));
    session.wait("the answer", |app| app.status.is_some());
    assert_eq!(
        session.status(),
        ("cannot reach the server", StatusLevel::Error)
    );
    assert!(session.app.subscribe.view.is_none());
    session.app.status = None;
    session.sees(
        100,
        32,
        &[
            "last error  cannot reach the server",
            "1 could not be checked",
        ],
    );
    // Being offline says nothing about the subscription itself.
    assert_eq!(session.state(&skill), SubState::Current);
}

// ---------------------------------------------------------------------------
// Keys in the list and the preview

#[test]
fn update_and_check_work_from_the_list_and_the_preview() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", Some(UpdateRule::Manual));
    let mut session = world.session();
    session.select(&skill);

    session.press(KeyCode::Char('c'));
    session.wait("the check", |app| app.subscribe.run.is_none());
    assert_eq!(session.status(), ("guide is up to date", StatusLevel::Info));

    world.serve("guide.md", "two\n");
    session.app.focus = Pane::Preview;
    session.press(KeyCode::Char('c'));
    session.wait("the check", |app| app.subscribe.run.is_none());
    assert_eq!(session.status(), ("guide has an update", StatusLevel::Info));
    assert_eq!(world.on_disk(&skill), "one\n");

    let opened = session.press(KeyCode::Char('o'));
    assert!(matches!(opened.as_slice(), [Effect::OpenUrl(_)]));

    session.press(KeyCode::Char('u'));
    session.wait("the update", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&skill), "two\n");
    assert_eq!(session.status(), ("guide updated", StatusLevel::Info));
    assert!(!session.app.subscribe.open);
}

#[test]
fn the_keys_only_explain_themselves_on_other_snippets() {
    let world = World::new();
    let plain = world.plain("Plain", "text\n");
    let mut session = world.session();
    session.select(&plain);
    for key in ['u', 'c', 'D', 'o'] {
        session.app.status = None;
        assert!(session.press(KeyCode::Char(key)).is_empty());
        assert_eq!(
            session.status(),
            ("this snippet is not subscribed", StatusLevel::Error),
            "{key}"
        );
    }
    assert!(!session.app.subscribe.open);
    assert_eq!(world.requests(), 0);
}

#[test]
fn a_diff_from_the_list_closes_back_to_the_list() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    world.serve("guide.md", "two\n");
    let mut session = world.session();
    session.select(&skill);

    session.press(KeyCode::Char('D'));
    session.sees(100, 30, &["fetching the diff…"]);
    assert!(!session.screen(100, 30).join("\n").contains("THIS SNIPPET"));
    session.wait("the diff", |app| app.subscribe.view.is_some());
    session.press(KeyCode::Esc);
    assert!(!session.app.subscribe.open);

    session.press(KeyCode::Char('D'));
    session.wait("the diff", |app| app.subscribe.view.is_some());
    session.press(KeyCode::Enter);
    session.wait("the update", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&skill), "two\n");
    assert!(!session.app.subscribe.open);

    // Nothing to show: only the status.
    session.press(KeyCode::Char('D'));
    session.wait("the answer", |app| !app.subscribe.open);
    assert_eq!(session.status(), ("no changes upstream", StatusLevel::Info));
}

#[test]
fn updating_over_local_edits_from_the_list_shows_the_diff() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    world.edit_on_disk(&skill, "edited\n");
    let mut session = world.session();
    session.select(&skill);
    session.press(KeyCode::Char('u'));
    session.wait("the diff", |app| app.subscribe.view.is_some());
    assert_eq!(world.on_disk(&skill), "edited\n");
    session.press(KeyCode::Char('u'));
    session.wait("the update", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&skill), "one\n");
    assert!(!session.app.subscribe.open);
}

#[test]
fn the_bottom_bar_offers_only_what_works_on_a_subscribed_snippet() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let plain = world.plain("Plain", "text\n");
    let mut session = world.session();
    session.select(&skill);

    let bar = |session: &mut Session, width| session.screen(width, 30).pop().unwrap();
    // The background of the key pill in front of `update`.
    let pill = |session: &mut Session| {
        let mut terminal = Terminal::new(TestBackend::new(160, 30)).unwrap();
        let app = &mut session.app;
        terminal
            .draw(|frame| crate::tui::ui::draw(frame, app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row: Vec<_> = (0..160).map(|x| buffer[(x, 29)].symbol()).collect();
        let start = (0..160).find(|x| row[*x..].concat().starts_with("update"))?;
        let key = (0..start).rev().find(|x| row[*x] == "u")?;
        Some(buffer[(key as u16, 29)].bg)
    };
    for focus in [Pane::List, Pane::Preview] {
        session.app.focus = focus;
        let full = bar(&mut session, 160);
        for offered in ["update", "check", "diff", "open", "tags", "copy", "path"] {
            assert!(full.contains(offered), "{offered}: {full}");
        }
        for refused in ["edit", "rename", "create"] {
            assert!(!full.contains(refused), "{refused}: {full}");
        }
        assert_eq!(pill(&mut session), Some(session.app.theme.subscribe));
    }
    for width in [100, 80, 50] {
        let narrow = bar(&mut session, width);
        assert!(!narrow.contains("edit"), "{width}: {narrow}");
        assert!(narrow.contains('D'), "{width}: {narrow}");
    }

    // The expanded fragment list.
    session.app.focus = Pane::Preview;
    session.press(KeyCode::Char('='));
    assert!(session.app.fragment_context());
    let expanded = bar(&mut session, 160);
    assert!(expanded.contains("collapse"), "{expanded}");
    assert!(!expanded.contains("edit"), "{expanded}");
    session.press(KeyCode::Char('-'));

    session.app.focus = Pane::List;
    session.select(&plain);
    let ordinary = bar(&mut session, 160);
    assert!(ordinary.contains("edit"), "{ordinary}");
    assert!(!ordinary.contains("update"), "{ordinary}");
}

#[test]
fn a_locked_subscription_is_not_offered_an_update_and_a_readme_can_be_edited() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    let id = skill.id.to_string();
    edit_snippet(
        &world.library,
        &id,
        &EditOptions {
            locked: Some(true),
            ..EditOptions::default()
        },
    )
    .unwrap();
    let mut session = world.session();
    session.select(&skill);
    let full = session.screen(160, 30).pop().unwrap();
    assert!(full.contains("check") && !full.contains("update"), "{full}");

    session.app.preview_target = PreviewTarget::Readme;
    session.app.focus = Pane::Preview;
    let full = session.screen(160, 30).pop().unwrap();
    assert!(full.contains("edit"), "{full}");
}

// ---------------------------------------------------------------------------
// Checking and pulling everything

#[test]
fn checking_everything_reports_once_and_shows_progress_in_the_panel() {
    let world = World::new();
    let guide = world.subscribe("guide.md", "one\n", Some(UpdateRule::Manual));
    let gone = world.subscribe("gone.md", "one\n", None);
    world.subscribe("same.md", "one\n", None);
    world.serve("guide.md", "two\n");
    std::fs::rename(
        world.bin("www").join("gone.md"),
        world.bin("www").join("moved"),
    )
    .unwrap();
    let before = world.requests();
    let mut session = world.session();
    session.ctrl('f');
    world.close_gate();
    session.press(KeyCode::Char('C'));
    assert!(session.app.subscription_check_running);
    assert!(session.app.status.is_none(), "not while it runs");
    session.sees(100, 34, &["progress    checking 0/3"]);
    let screen = session.screen(100, 34).join("\n");
    assert!(!screen.contains("C  check all"), "{screen}");

    // A second run is refused.
    let run = session.app.subscribe.run.as_ref().unwrap().id;
    session.press(KeyCode::Char('U'));
    assert_eq!(session.status().0, "a subscription check is running");
    assert_eq!(session.app.subscribe.run.as_ref().unwrap().id, run);
    session.app.status = None;

    world.open_gate();
    session.wait("the first result", |app| {
        app.subscribe.run.as_ref().is_none_or(|run| run.done > 0)
    });
    session.wait("the end", |app| app.subscribe.run.is_none());
    assert!(!session.app.subscription_check_running);
    assert_eq!(world.requests(), before + 3);
    assert_eq!(session.state(&guide), SubState::Update);
    assert_eq!(session.state(&gone), SubState::Problem);
    assert_eq!(world.on_disk(&guide), "one\n");
    assert_eq!(world.on_disk(&gone), "one\n");
    assert_eq!(
        session.status(),
        (
            "checked 3 subscriptions: 1 update available, 1 failed",
            StatusLevel::Error
        )
    );
    session.select(&gone);
    session.sees(
        100,
        34,
        &["1 source has a problem", "problem     the file no longer"],
    );
}

#[test]
fn pulling_everything_keeps_local_edits() {
    let world = World::new();
    let guide = world.subscribe("guide.md", "one\n", Some(UpdateRule::Manual));
    let edited = world.subscribe("edited.md", "one\n", None);
    world.edit_on_disk(&edited, "mine\n");
    world.serve("guide.md", "two\n");
    world.serve("edited.md", "two\n");
    let mut session = world.session();
    session.ctrl('f');
    session.press(KeyCode::Char('U'));
    session.wait("the end", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&guide), "two\n");
    assert_eq!(world.on_disk(&edited), "mine\n");
    assert_eq!(
        session.status(),
        (
            "2 subscriptions: 1 updated, 1 edited locally",
            StatusLevel::Info
        )
    );
}

// ---------------------------------------------------------------------------
// On start

#[test]
fn startup_waits_for_the_probe_and_the_pull() {
    let world = World::new();
    world.subscribe("guide.md", "one\n", None);
    init_repository(&world.library);
    let mut session = world.session();

    assert!(!session.app.tick_startup_sync(), "Git was not probed yet");
    session.app.spawn_git_probe();
    assert!(!session.app.tick_startup_sync(), "the probe is running");
    session.wait("the probe", |app| app.git.repo.is_some());
    session.app.git.status = None;
    assert!(!session.app.tick_startup_sync(), "the state is unknown");
    session.app.git.status = Some(git_status());
    session.app.git.pull_in_flight = true;
    assert!(!session.app.tick_startup_sync(), "the pull is running");
    session.app.git.pull_in_flight = false;
    session.app.git.status_in_flight = true;
    assert!(!session.app.tick_startup_sync(), "the state is out of date");
    session.app.git.status_in_flight = false;

    assert!(session.app.tick_startup_sync());
    assert!(session.app.subscription_check_running);
    session.wait("the end", |app| app.subscribe.run.is_none());
    assert!(!session.app.tick_startup_sync(), "only once");
}

#[test]
fn startup_skips_an_unresolved_repository() {
    for (conflicted, state) in [
        (vec!["a".to_owned()], RepoState::Clean),
        (Vec::new(), RepoState::Merging),
    ] {
        let world = World::new();
        world.subscribe("guide.md", "one\n", Some(UpdateRule::Apply));
        init_repository(&world.library);
        let before = world.requests();
        let mut session = world.session();
        session.app.git.repo = crate::git::probe(world.library.root()).ok();
        session.app.git.status = Some(Status {
            conflicted,
            state,
            ..git_status()
        });
        assert!(!session.app.tick_startup_sync());
        session.app.git.status = Some(git_status());
        assert!(!session.app.tick_startup_sync());
        assert_eq!(world.requests(), before);
    }
}

#[test]
fn startup_asks_nothing_when_there_is_nothing_to_ask() {
    let world = World::new();
    world.plain("Plain", "x\n");
    let mut session = world.session();
    session.without_git();
    assert!(!session.app.tick_startup_sync());

    world.subscribe("guide.md", "one\n", None);
    world.subscribe("own.md", "one\n", Some(UpdateRule::Manual));
    let before = world.requests();
    let mut session = world.session_with(&with_rule(UpdateRule::Manual));
    session.without_git();
    assert!(!session.app.tick_startup_sync());
    assert!(!session.app.subscription_check_running);
    assert_eq!(world.requests(), before);
}

#[test]
fn startup_never_sets_a_status() {
    let world = World::new();
    let apply = world.subscribe("apply.md", "one\n", Some(UpdateRule::Apply));
    let check = world.subscribe("check.md", "one\n", None);
    let offline = world.subscribe("offline.md", "one\n", None);
    let gone = world.subscribe("gone.md", "one\n", None);
    world.serve("apply.md", "two\n");
    world.serve("check.md", "two\n");
    world.serve("offline.md.exit", "6");
    std::fs::rename(
        world.bin("www").join("gone.md"),
        world.bin("www").join("moved"),
    )
    .unwrap();
    let mut session = world.session();
    session.without_git();
    assert!(session.app.tick_startup_sync());
    while session.app.subscribe.run.is_some() {
        let event = session.events.recv_timeout(PATIENCE).unwrap();
        session.handle(event);
        assert!(session.app.status.is_none(), "{:?}", session.app.status);
    }
    assert_eq!(world.on_disk(&apply), "two\n");
    assert_eq!(world.on_disk(&check), "one\n");
    assert_eq!(session.state(&apply), SubState::Current);
    assert_eq!(session.state(&check), SubState::Update);
    assert_eq!(session.state(&offline), SubState::Current);
    assert_eq!(session.state(&gone), SubState::Problem);
}

#[test]
fn background_updates_keep_the_selection_and_both_scroll_positions() {
    let world = World::new();
    for index in 0..30 {
        world.plain(&format!("Note {index:02}"), "x\n");
    }
    let shown = world.subscribe("shown.md", &numbered("old"), Some(UpdateRule::Apply));
    let other = world.subscribe("another.md", "one\n", Some(UpdateRule::Apply));
    world.serve("shown.md", &numbered("new"));
    world.serve("another.md", "two\n");
    let mut session = world.session();
    session.app.sort = SortMode::Title;
    session.app.refresh_visible();
    session.select(&shown);
    session.screen(120, 20);
    session.app.preview_scroll = 25;
    session.screen(120, 20);
    let position = |app: &App| {
        (
            app.selected_id,
            app.list_state.selected(),
            app.list_state.offset(),
            app.preview_scroll,
        )
    };
    let before = position(&session.app);
    assert!(before.2 > 0 && before.3 == 25, "{before:?}");

    session.without_git();
    assert!(session.app.tick_startup_sync());
    session.wait("the end", |app| app.subscribe.run.is_none());
    assert_eq!(world.on_disk(&shown), numbered("new"));
    assert_eq!(world.on_disk(&other), "two\n");
    assert_eq!(position(&session.app), before);
    session.sees(120, 20, &["new 30"]);
    assert_eq!(position(&session.app), before);

    // The file watcher reports the same writes a moment later.
    session.handle(AppEvent::FsChanged);
    session.screen(120, 20);
    assert_eq!(position(&session.app), before);
}

#[test]
fn the_interface_stays_usable_during_the_startup_sync() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", None);
    world.close_gate();
    let mut session = world.session();
    session.select(&skill);
    session.without_git();
    assert!(session.app.tick_startup_sync());
    session.sees(120, 30, &["Subscribed"]);
    let sidebar = session
        .screen(120, 30)
        .into_iter()
        .find(|row| row.contains("Subscribed"))
        .unwrap();
    assert!(sidebar.contains("… 1"), "{sidebar}");
    session.ctrl('f');
    session.sees(120, 34, &["checking 0/1"]);
    // Another download does not have to wait for the run.
    session.press(KeyCode::Char('n'));
    assert!(matches!(session.app.modal, Some(Modal::Url(_))));
    world.open_gate();
    session.wait("the end", |app| app.subscribe.run.is_none());
    assert!(matches!(session.app.modal, Some(Modal::Url(_))));
}

// ---------------------------------------------------------------------------
// Quitting

#[test]
fn quitting_during_a_check_does_not_wait_for_the_network() {
    let world = World::new();
    let skill = world.subscribe("guide.md", "one\n", Some(UpdateRule::Apply));
    world.serve("guide.md", "two\n");
    world.close_gate();
    let mut session = world.session();
    session.without_git();
    assert!(session.app.tick_startup_sync());
    let started = Instant::now();
    session.ctrl('c');
    assert!(session.app.should_quit);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(session.app.subscribe.run.is_none());

    // The thread outlives the decision to quit, but may not write any more.
    world.open_gate();
    loop {
        let event = session.events.recv_timeout(PATIENCE).unwrap();
        let end = matches!(
            event,
            AppEvent::Subscribe(crate::tui::app::SubscribeEvent::RunFinished { .. })
        );
        session.handle(event);
        if end {
            break;
        }
    }
    assert_eq!(world.on_disk(&skill), "one\n");
    assert!(session.app.status.is_none());
}

#[test]
fn quitting_waits_for_a_write_before_the_backup() {
    let world = World::new();
    world.subscribe("guide.md", "one\n", Some(UpdateRule::Apply));
    init_repository(&world.library);
    world.close_gate();
    let config = AppConfig {
        git: Some(GitConfig {
            backup_on_quit: true,
            ..GitConfig::default()
        }),
        ..AppConfig::default()
    };
    let mut session = world.session_with(&config);
    session.app.spawn_git_probe();
    session.wait("the probe", |app| app.git.repo.is_some());
    assert!(session.app.tick_startup_sync());

    // Stands in for the worker, which holds this lock while it writes.
    let lock = world.library.lock().unwrap();
    let tags = world.library.root().join("tags.toml");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        let mut text = std::fs::read_to_string(&tags).unwrap();
        text.push_str("\n# written by the worker\n");
        std::fs::write(&tags, text).unwrap();
        drop(lock);
    });
    session.ctrl('c');
    assert!(writer.is_finished() || session.app.git.operation_queued);
    writer.join().unwrap();
    assert!(session.app.git.operation_queued, "the backup is running");
    session.wait("the backup", |app| app.should_quit);
    assert_eq!(session.app.git.status.as_ref().unwrap().dirty_count(), 0);
    let output = Command::new("git")
        .arg("-C")
        .arg(world.library.root())
        .args(["show", "HEAD:tags.toml"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("written by the worker"));
    world.open_gate();
}

#[test]
fn quitting_waits_for_a_snippet_that_is_being_created() {
    let world = World::new();
    world.serve("guide.md", "hello\n");
    let mut session = world.session();
    session.without_git();
    session.ctrl('f');
    session.press(KeyCode::Char('n'));
    session.type_text(&url("guide.md"));
    session.press(KeyCode::Enter);
    session.wait("the title", |app| {
        matches!(app.modal, Some(Modal::Input(_)))
    });
    session.press(KeyCode::Enter);
    session.press(KeyCode::Enter);
    session.ctrl('c');
    assert!(session.app.pending_quit && !session.app.should_quit);
    session.wait("the snippet", |app| !app.has_blocking_background_task());
    session.app.resume_quit_after_push();
    assert!(session.app.should_quit);
    assert_eq!(world.library.scan().unwrap().snippets.len(), 1);
}

#[test]
fn every_action_is_in_the_palette() {
    let world = World::new();
    let mut session = world.session();
    session.ctrl('f');
    session.press(KeyCode::Char(':'));
    assert!(session.app.palette.open);
    let listed: Vec<_> = session
        .app
        .palette
        .matches
        .iter()
        .map(|found| crate::tui::command::get(found.id))
        .filter(|command| command.category == "Subscribe")
        .collect();
    assert_eq!(listed.len(), 14);
}
