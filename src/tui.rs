pub mod app;
pub mod bottom_bar;
mod browser;
pub mod command;
pub mod editor;
pub mod event;
pub mod gist_panel;
pub mod git_panel;
pub mod help;
pub mod highlight;
pub mod icons;
pub(crate) mod key_labels;
pub mod layout;
pub mod modal;
pub mod palette;
pub mod panel_text;
pub mod persist;
pub mod preview;
pub mod selection;
pub mod sidebar;
pub mod snippet_list;
pub mod state;
pub mod subscribe_panel;
pub mod theme;
pub mod top_bar;
pub mod trash;
pub mod ui;
pub mod widgets;

use std::io::{self, IsTerminal, Stdout, Write};
use std::panic;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    self as terminal_event, DisableMouseCapture, EnableMouseCapture, Event,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

use crate::config::AppConfig;
use crate::error::{Result, SnipError};
use crate::filesystem::Library;

use self::app::{App, Effect};
use self::editor::EditOutcome;
use self::state::StatusLevel;
use crate::clipboard::ClipboardMethod;

type TuiTerminal = Terminal<CrosstermBackend<Stdout>>;

pub(crate) fn key_error_count(diagnostics: &[crate::keys::Diagnostic]) -> usize {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.level == crate::keys::DiagnosticLevel::Error)
        .count()
}

pub fn run(library: Library, config: &AppConfig) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(SnipError::usage("the TUI requires an interactive terminal"));
    }
    let _panic_hook = PanicHookGuard::install();
    let mut guard = TerminalGuard::new()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let (keymap, key_diagnostics) = crate::keys::Keymap::load()?;
    let key_error_count = key_error_count(&key_diagnostics);
    let mut app = App::new_for_tui(
        library,
        config,
        persist::SessionState::load(),
        keymap,
        key_error_count,
    )?;
    let (sender, receiver) = mpsc::channel();
    app.set_git_sender(sender.clone());
    app.set_gist_sender(sender.clone());
    app.set_subscribe_sender(sender.clone());
    app.spawn_git_probe();
    let _watcher = event::start_watcher(app.library.root(), sender)?;

    let mut needs_redraw = true;
    while !app.should_quit {
        if needs_redraw {
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            needs_redraw = false;
        }
        let mut effects = Vec::new();
        if terminal_event::poll(Duration::from_millis(120))? {
            loop {
                match terminal_event::read()? {
                    Event::Key(key)
                        if key.kind == ratatui::crossterm::event::KeyEventKind::Press =>
                    {
                        effects.extend(app.handle_key(key));
                        needs_redraw = true;
                    }
                    Event::Mouse(mouse) => {
                        effects.extend(app.handle_mouse(mouse));
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    _ => {}
                }
                if !effects.is_empty()
                    || app.should_quit
                    || app.pending_quit
                    || !terminal_event::poll(Duration::ZERO)?
                {
                    break;
                }
            }
        }
        let mut dirty = false;
        while let Ok(event) = receiver.try_recv() {
            handle_app_event(&mut app, event, &mut dirty);
            needs_redraw = true;
        }
        // `pending_quit` also marks an already-queued quit backup. Only the
        // background-push form has no manual Git operation queued yet.
        if app.pending_quit && !app.git.operation_queued {
            if app.has_blocking_background_task() {
                app.set_status(app.blocking_quit_message(), StatusLevel::Info);
                terminal.draw(|frame| ui::draw(frame, &mut app))?;
                needs_redraw = false;
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    match receiver.recv_timeout(remaining) {
                        Ok(event) => {
                            let finished_bg = !matches!(event, event::AppEvent::FsChanged);
                            handle_app_event(&mut app, event, &mut dirty);
                            needs_redraw = true;
                            if finished_bg && !app.has_blocking_background_task() {
                                effects.extend(app.resume_quit_after_push());
                                break;
                            }
                        }
                        Err(
                            mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected,
                        ) => {
                            // The worker owns no library data. If it cannot finish
                            // promptly, leave the local commits for the next session.
                            app.pending_quit = false;
                            app.should_quit = true;
                            break;
                        }
                    }
                }
            } else {
                effects.extend(app.resume_quit_after_push());
                needs_redraw = true;
            }
        }
        if dirty {
            // This includes the files that a background update just wrote.
            if let Err(error) = app.keeping_preview_scroll(App::rescan) {
                app.set_status(error.to_string(), StatusLevel::Error);
            }
            needs_redraw = true;
        }
        if app.tick_status_changed() {
            needs_redraw = true;
        }
        match app.tick_theme_changed() {
            Ok(true) => needs_redraw = true,
            Ok(false) => {}
            Err(error) => {
                app.set_status(error.to_string(), StatusLevel::Error);
                needs_redraw = true;
            }
        }
        app.tick_git();
        app.tick_auto_backup();
        if app.tick_startup_sync() {
            needs_redraw = true;
        }
        if !effects.is_empty() {
            for effect in effects {
                execute_effect(effect, &mut app, &mut terminal, &mut guard)?;
            }
            needs_redraw = true;
        }
    }
    // Some ways to quit do not pass through `request_quit` again.
    app.finish_subscription_run();
    let _ = app.session_state().save();
    Ok(())
}

fn handle_app_event(app: &mut App, event: event::AppEvent, dirty: &mut bool) {
    match event {
        event::AppEvent::FsChanged => *dirty = true,
        event::AppEvent::GitProbed {
            repo,
            status,
            elapsed,
        } => app.handle_git_probed(repo, status, elapsed),
        event::AppEvent::GitStatusRefreshed { outcome, elapsed } => {
            app.handle_git_status_refreshed(outcome, elapsed)
        }
        event::AppEvent::GitAutoCommitted {
            outcome,
            status,
            elapsed,
        } => app.handle_git_auto_committed(outcome, status, elapsed),
        event::AppEvent::GitFinished(result) => app.handle_git_task(result),
        event::AppEvent::GistFinished(result) => app.handle_gist_task(result),
        event::AppEvent::Subscribe(event) => app.handle_subscribe_event(event),
    }
}

fn execute_effect(
    effect: Effect,
    app: &mut App,
    terminal: &mut TuiTerminal,
    guard: &mut TerminalGuard,
) -> Result<()> {
    match effect {
        Effect::SpawnEditor { request, cwd } => {
            guard.suspend()?;
            let outcome = editor::run_external_edit(
                &app.library,
                request,
                cwd.as_deref(),
                app.editor_cmd.as_deref(),
            );
            guard.resume()?;
            *terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            match outcome {
                Ok(outcome) => app.handle_editor_outcome(outcome),
                Err(error) => app.set_status(error.to_string(), StatusLevel::Error),
            }
        }
        Effect::ForceSave(request) => match editor::force_save(&app.library, &request) {
            Ok(()) => app.handle_editor_outcome(EditOutcome::Saved),
            Err(error) => app.set_status(error.to_string(), StatusLevel::Error),
        },
        Effect::CopyToClipboard { text, label } => match crate::clipboard::copy(&text) {
            Ok(method) => {
                let method = match method {
                    ClipboardMethod::System => "system clipboard",
                    ClipboardMethod::Osc52 => "OSC 52",
                };
                app.set_status(
                    format!("copied {} B {label} ({method})", text.len()),
                    StatusLevel::Info,
                );
            }
            Err(error) => app.set_status(error.to_string(), StatusLevel::Error),
        },
        Effect::OpenInGuiEditor { path, notice } => {
            let gui_editor = app.gui_editor_cmd.as_deref().unwrap_or("code");
            let editor_name = command::gui_editor_name(Some(gui_editor))
                .unwrap_or_else(|| "GUI editor".to_owned());
            let parts = match shlex::split(gui_editor).filter(|parts| !parts.is_empty()) {
                Some(parts) if !parts.is_empty() => parts,
                _ => {
                    app.set_status(
                        format!("invalid GUI editor command: {gui_editor:?}"),
                        StatusLevel::Error,
                    );
                    return Ok(());
                }
            };
            let mut command = std::process::Command::new(&parts[0]);
            command.args(&parts[1..]);
            command.arg(&path);
            match command.spawn() {
                Ok(_) => {
                    let name = path
                        .file_name()
                        .and_then(|value| value.to_str())
                        .unwrap_or("file");
                    app.set_status(
                        gui_opened_message(name, &editor_name, notice),
                        StatusLevel::Info,
                    );
                }
                Err(error) => {
                    app.set_status(
                        format!("cannot launch {editor_name} ({:?}): {error}", parts[0]),
                        StatusLevel::Error,
                    );
                }
            }
        }
        Effect::OpenUrl(url) => match browser::open(&url) {
            Ok(()) => app.set_status("opened in the browser", StatusLevel::Info),
            Err(error) => app.set_status(error.to_string(), StatusLevel::Error),
        },
        Effect::RunGit(action) => {
            // Only Init uses interactive mode (needs terminal for first-time
            // setup). All other actions are spawned as background tasks.
            debug_assert!(
                matches!(action, crate::git::GitAction::Init),
                "non-Init git actions should be spawned as background tasks"
            );
            guard.suspend()?;
            let outcome = crate::git::execute_interactive(app.library.root(), &action);
            if let Err(error) = &outcome {
                eprintln!("\nsnip: {error}\n\nPress any key to continue...");
                let _ = io::stderr().flush();
                wait_for_key();
            }
            guard.resume()?;
            *terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            app.reprobe_git();
            match outcome {
                Ok(outcome) => app.set_status(outcome.message, StatusLevel::Info),
                Err(error) => app.set_status(error.to_string(), StatusLevel::Error),
            }
            app.finish_git_operation();
        }
    }
    Ok(())
}

fn wait_for_key() {
    if enable_raw_mode().is_err() {
        return;
    }
    loop {
        match terminal_event::read() {
            Ok(Event::Key(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    let _ = disable_raw_mode();
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn new() -> Result<Self> {
        setup_terminal()?;
        Ok(Self { active: true })
    }

    fn suspend(&mut self) -> Result<()> {
        if self.active {
            restore_terminal();
            self.active = false;
        }
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        if !self.active {
            setup_terminal()?;
            self.active = true;
        }
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            restore_terminal();
        }
    }
}

fn setup_terminal() -> Result<()> {
    enable_raw_mode()?;
    if let Err(error) = execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture) {
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        return Err(error.into());
    }
    Ok(())
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
}

struct PanicHookGuard {
    previous: Arc<dyn Fn(&panic::PanicHookInfo<'_>) + Send + Sync + 'static>,
}

impl PanicHookGuard {
    fn install() -> Self {
        let previous =
            Arc::<dyn Fn(&panic::PanicHookInfo<'_>) + Send + Sync>::from(panic::take_hook());
        let hook = Arc::clone(&previous);
        panic::set_hook(Box::new(move |info| {
            restore_terminal();
            hook(info);
        }));
        Self { previous }
    }
}

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        let previous = Arc::clone(&self.previous);
        panic::set_hook(Box::new(move |info| previous(info)));
    }
}

fn gui_opened_message(name: &str, editor: &str, notice: Option<&str>) -> String {
    match notice {
        Some(notice) => format!("opened {name} in {editor}; {notice}"),
        None => format!("opened {name} in {editor}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_app_event_routes_fs_and_async_git_events() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("EventRouting.sniplib"), None).unwrap();
        let mut app = App::new_for_tui(
            library,
            &AppConfig::default(),
            persist::SessionState::default(),
            crate::keys::Keymap::defaults(),
            0,
        )
        .unwrap();

        let mut dirty = false;
        handle_app_event(&mut app, event::AppEvent::FsChanged, &mut dirty);
        assert!(dirty);

        handle_app_event(
            &mut app,
            event::AppEvent::GitProbed {
                repo: Err(crate::git::Unavailable::NotARepository),
                status: None,
                elapsed: Duration::from_millis(5),
            },
            &mut dirty,
        );
        assert!(matches!(
            app.git.unavailable,
            Some(crate::git::Unavailable::NotARepository)
        ));

        handle_app_event(
            &mut app,
            event::AppEvent::GitStatusRefreshed {
                outcome: Err("transient status error".to_owned()),
                elapsed: Duration::from_millis(300),
            },
            &mut dirty,
        );
        assert_eq!(app.git.error.as_deref(), Some("transient status error"));
        assert_eq!(app.git.interval, Duration::from_secs(30));

        app.git.auto_commit_in_flight = true;
        handle_app_event(
            &mut app,
            event::AppEvent::GitAutoCommitted {
                outcome: Err("commit blocked".to_owned()),
                status: None,
                elapsed: Duration::from_millis(10),
            },
            &mut dirty,
        );
        assert!(!app.git.auto_commit_in_flight);
        assert_eq!(app.git.last_commit_error.as_deref(), Some("commit blocked"));
    }

    #[test]
    fn gui_opened_status_keeps_the_subscription_notice() {
        assert_eq!(
            super::gui_opened_message("a.md", "Zed", None),
            "opened a.md in Zed"
        );
        assert_eq!(
            super::gui_opened_message("a.md", "Zed", Some("changes will count as local edits")),
            "opened a.md in Zed; changes will count as local edits"
        );
    }
}
