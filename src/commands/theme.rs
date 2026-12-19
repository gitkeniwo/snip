use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::Path;

use serde::Serialize;
use serde_json::json;
use snip::config::{AppConfig, TuiConfig};
use snip::error::{Result, SnipError};
use snip::theme::validate::{self, Level};
use snip::theme::{Appearance, NamedColor, Theme, ThemeColor, ThemeSummary};

use super::output::{print_record, print_records, resolve_color, resolve_output};
use crate::cli::{AppearanceArg, ColorMode, OutputMode, ThemeArgs, ThemeCommand};

#[derive(Serialize)]
struct ListRecord {
    name: String,
    display_name: String,
    appearance: Appearance,
    source: Option<String>,
    builtin: bool,
    active: bool,
    error: Option<String>,
}

#[derive(Serialize)]
struct ImportRecord<'a> {
    name: String,
    display_name: String,
    appearance: Appearance,
    source: Option<String>,
    path: Option<std::path::PathBuf>,
    warnings: Vec<validate::Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<&'a Theme>,
}

pub fn command_theme(args: &ThemeArgs, explicit_output: Option<OutputMode>) -> Result<()> {
    let config = AppConfig::load()?;
    let output = resolve_output(explicit_output, &config);
    match &args.command {
        ThemeCommand::List { appearance } => command_list(*appearance, &config, output),
        ThemeCommand::Show { name } => command_show(name, &config, output),
        ThemeCommand::Check { name } => command_check(name, output),
        ThemeCommand::Path => {
            println!("{}", snip::theme::themes_dir()?.display());
            Ok(())
        }
        ThemeCommand::Export { name, r#as, force } => {
            command_export(name, r#as.as_deref(), *force, output)
        }
        ThemeCommand::Import {
            path,
            r#as,
            syntax,
            force,
            dry_run,
        } => command_import(
            path,
            r#as.as_deref(),
            syntax.as_deref(),
            *force,
            *dry_run,
            output,
        ),
        ThemeCommand::Use { name, appearance } => command_use(name, *appearance, &config, output),
    }
}

fn command_list(
    filter: Option<AppearanceArg>,
    config: &AppConfig,
    output: OutputMode,
) -> Result<()> {
    let tui = config.tui.clone().unwrap_or_default();
    let records = snip::theme::list()
        .into_iter()
        .filter(|summary| filter.is_none_or(|filter| appearance(filter) == summary.appearance))
        .map(|summary| list_record(summary, &tui))
        .collect::<Vec<_>>();
    if output != OutputMode::Human {
        return print_records(&records, output);
    }
    let mut current = None;
    for record in records {
        if current != Some(record.appearance) {
            if current.is_some() {
                println!();
            }
            println!("{}:", record.appearance.as_str());
            current = Some(record.appearance);
        }
        let suffix = if let Some(error) = &record.error {
            format!("  (invalid: {error})")
        } else if record.active {
            "  (active)".to_owned()
        } else {
            String::new()
        };
        println!("  {:<20} {:<24}{suffix}", record.name, record.display_name);
    }
    Ok(())
}

fn list_record(summary: ThemeSummary, config: &TuiConfig) -> ListRecord {
    let active_name = match summary.appearance {
        Appearance::Light => config.light_theme.as_deref().unwrap_or("light-default"),
        Appearance::Dark => config.dark_theme.as_deref().unwrap_or("dark-default"),
    };
    ListRecord {
        active: summary.name == active_name,
        name: summary.name,
        display_name: summary.display_name,
        appearance: summary.appearance,
        source: summary.source,
        builtin: summary.builtin,
        error: summary.error,
    }
}

fn command_show(name: &str, config: &AppConfig, output: OutputMode) -> Result<()> {
    let theme = snip::theme::load(name)?;
    if output != OutputMode::Human {
        return print_record(&theme, output);
    }
    println!("{} ({})", theme.display_name, theme.name);
    println!("appearance  {}", theme.appearance.as_str());
    let color = resolve_color(None, config);
    let swatches =
        color == ColorMode::Always || color == ColorMode::Auto && io::stdout().is_terminal();
    for (role, value) in ui_colors(&theme) {
        if swatches {
            print!("{}  \x1b[0m ", background_escape(value));
        }
        println!("{role:<16} {value}");
    }
    Ok(())
}

fn command_check(name: &str, output: OutputMode) -> Result<()> {
    let theme = snip::theme::load(name)?;
    let checks = validate::check(&theme);
    let ok = !checks.iter().any(|check| check.level == Level::Fail);
    if output == OutputMode::Human {
        println!("theme: {name}");
        for check in &checks {
            println!(
                "  {:<5} {:<24} {}",
                level_name(check.level),
                check.id,
                check.detail
            );
        }
    } else {
        print_record(&json!({ "name": name, "ok": ok, "checks": checks }), output)?;
    }
    if !ok {
        std::process::exit(1);
    }
    Ok(())
}

fn command_use(
    name: &str,
    slot: Option<AppearanceArg>,
    original: &AppConfig,
    output: OutputMode,
) -> Result<()> {
    let theme = snip::theme::load(name)?;
    let selected = slot.map(appearance).unwrap_or(theme.appearance);
    if slot.is_some() && selected != theme.appearance {
        eprintln!(
            "warning: theme {name} is a {} theme in the {} slot",
            theme.appearance.as_str(),
            selected.as_str()
        );
    }
    let mut config = original.clone();
    let tui = config.tui.get_or_insert_with(TuiConfig::default);
    match selected {
        Appearance::Light => tui.light_theme = Some(name.to_owned()),
        Appearance::Dark => tui.dark_theme = Some(name.to_owned()),
    }
    config.save()?;
    if output == OutputMode::Human {
        println!("theme: {name}");
    } else {
        print_record(
            &json!({ "updated": "theme", "name": name, "appearance": selected }),
            output,
        )?;
    }
    Ok(())
}

fn command_export(
    name: &str,
    save_as: Option<&str>,
    force: bool,
    output: OutputMode,
) -> Result<()> {
    let mut theme = snip::theme::load(name)?;
    let new_name = save_as
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{name}-custom"));
    snip::theme::validate_theme_name(&new_name)?;
    theme.name = new_name.clone();
    let directory = snip::theme::themes_dir()?;
    let path = directory.join(format!("{new_name}.toml"));
    if path.exists() && !force {
        return Err(SnipError::validation(format!(
            "{} already exists; pass --force to overwrite",
            path.display()
        )));
    }
    fs::create_dir_all(&directory).map_err(|error| {
        SnipError::io(format!("cannot create {}: {error}", directory.display()))
    })?;
    fs::write(&path, snip::theme::to_toml(&theme)?)
        .map_err(|error| SnipError::io(format!("cannot write {}: {error}", path.display())))?;
    if output == OutputMode::Human {
        println!("exported: {}", path.display());
    } else {
        print_record(&json!({ "name": new_name, "path": path }), output)?;
    }
    Ok(())
}

fn command_import(
    path: &Path,
    save_as: Option<&str>,
    syntax: Option<&str>,
    force: bool,
    dry_run: bool,
    output: OutputMode,
) -> Result<()> {
    let stdin = path == Path::new("-");
    let text = if stdin {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| SnipError::io(format!("cannot read stdin: {error}")))?;
        text
    } else {
        fs::read_to_string(path)
            .map_err(|error| SnipError::io(format!("cannot read {}: {error}", path.display())))?
    };
    let raw_stem = if stdin {
        None
    } else {
        path.file_stem().and_then(|value| value.to_str())
    };
    let name = match save_as {
        Some(name) => name.to_owned(),
        None if stdin => {
            return Err(SnipError::validation(
                "--as is required when importing from stdin",
            ));
        }
        None => raw_stem
            .map(derived_name)
            .filter(|name| snip::theme::validate_theme_name(name).is_ok())
            .ok_or_else(|| {
                SnipError::validation(format!(
                    "cannot derive a theme name from {}: pass --as",
                    path.display()
                ))
            })?,
    };
    snip::theme::validate_theme_name(&name)?;
    let source_label = if stdin {
        "stdin".to_owned()
    } else {
        path.display().to_string()
    };
    let scheme = snip::theme::base16::parse_scheme(&text)
        .map_err(|error| SnipError::validation(format!("{source_label}: {error}")))?;
    let source = match raw_stem {
        Some(stem) => format!("base16:{stem}"),
        None => "base16:stdin".to_owned(),
    };
    let theme = snip::theme::base16::scheme_to_theme(&scheme, &name, &source, syntax)?;
    let checks = validate::check(&theme);
    let failures = checks
        .iter()
        .filter(|check| check.level == Level::Fail)
        .map(|check| format!("{} ({})", check.id, check.detail))
        .collect::<Vec<_>>();
    if !failures.is_empty() {
        return Err(SnipError::validation(format!(
            "theme {name} fails validation: {}",
            failures.join("; ")
        )));
    }
    let warnings = checks
        .iter()
        .filter(|check| check.level == Level::Warn)
        .cloned()
        .collect::<Vec<_>>();
    for warning in &warnings {
        eprintln!("warning: {}: {}", warning.id, warning.detail);
    }
    if snip::theme::builtin::THEMES
        .iter()
        .any(|(builtin, _)| *builtin == name)
    {
        eprintln!("note: {name} shadows a built-in theme");
    }
    let target = if dry_run {
        None
    } else {
        let directory = snip::theme::themes_dir()?;
        let target = directory.join(format!("{name}.toml"));
        if target.exists() && !force {
            return Err(SnipError::validation(format!(
                "{} already exists; pass --force to overwrite",
                target.display()
            )));
        }
        fs::create_dir_all(&directory).map_err(|error| {
            SnipError::io(format!("cannot create {}: {error}", directory.display()))
        })?;
        fs::write(&target, snip::theme::to_toml(&theme)?).map_err(|error| {
            SnipError::io(format!("cannot write {}: {error}", target.display()))
        })?;
        Some(target)
    };
    if output == OutputMode::Human {
        if dry_run {
            print!("{}", snip::theme::to_toml(&theme)?);
        } else {
            println!(
                "imported: {}",
                target
                    .as_ref()
                    .expect("non-dry-run imports always have a target")
                    .display()
            );
        }
        return Ok(());
    }
    print_record(
        &ImportRecord {
            name,
            display_name: theme.display_name.clone(),
            appearance: theme.appearance,
            source: theme.source.clone(),
            path: target,
            warnings,
            theme: dry_run.then_some(&theme),
        },
        output,
    )
}

fn derived_name(stem: &str) -> String {
    stem.to_ascii_lowercase()
        .replace(['_', ' '], "-")
        .trim_matches('-')
        .to_owned()
}

fn appearance(value: AppearanceArg) -> Appearance {
    match value {
        AppearanceArg::Light => Appearance::Light,
        AppearanceArg::Dark => Appearance::Dark,
    }
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Ok => "ok",
        Level::Note => "note",
        Level::Warn => "warn",
        Level::Fail => "fail",
    }
}

fn ui_colors(theme: &Theme) -> [(&'static str, ThemeColor); 19] {
    let ui = &theme.ui;
    [
        ("background", ui.background),
        ("foreground", ui.foreground),
        ("accent", ui.accent),
        ("accent_alt", ui.accent_alt),
        ("subscribe", ui.subscribe),
        ("border", ui.border),
        ("muted", ui.muted),
        ("selection_bg", ui.selection_bg),
        ("selection_fg", ui.selection_fg),
        ("retained_bg", ui.retained_bg),
        ("pill_primary", ui.pill_primary),
        ("pill_secondary", ui.pill_secondary),
        ("bar_bg", ui.bar_bg),
        ("bar_fg", ui.bar_fg),
        ("tag", ui.tag),
        ("rule", ui.rule),
        ("success", ui.success),
        ("warning", ui.warning),
        ("error", ui.error),
    ]
}

fn background_escape(color: ThemeColor) -> String {
    match color {
        ThemeColor::Rgb(red, green, blue) => format!("\x1b[48;2;{red};{green};{blue}m"),
        ThemeColor::Indexed(index) => format!("\x1b[48;5;{index}m"),
        ThemeColor::Named(named) => format!("\x1b[{}m", named_background_code(named)),
        ThemeColor::Terminal => "\x1b[49m".to_owned(),
    }
}

fn named_background_code(color: NamedColor) -> u8 {
    match color {
        NamedColor::Black => 40,
        NamedColor::Red => 41,
        NamedColor::Green => 42,
        NamedColor::Yellow => 43,
        NamedColor::Blue => 44,
        NamedColor::Magenta => 45,
        NamedColor::Cyan => 46,
        NamedColor::White => 47,
        NamedColor::BrightBlack => 100,
        NamedColor::BrightRed => 101,
        NamedColor::BrightGreen => 102,
        NamedColor::BrightYellow => 103,
        NamedColor::BrightBlue => 104,
        NamedColor::BrightMagenta => 105,
        NamedColor::BrightCyan => 106,
        NamedColor::BrightWhite => 107,
    }
}
