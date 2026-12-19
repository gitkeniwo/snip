use std::io::{self, IsTerminal};

use serde_json::json;
use snip::Library;
use snip::config::AppConfig;
use snip::domain::{Fingerprint, Snippet, UpdateRule, folder_label};
use snip::error::{ErrorKind, Result, SnipError};
use snip::subscribe::ops::{self, Located, Reason, Status, Subscription};
use snip::subscribe::{
    Action, AddOptions, AttachOptions, Candidate, Diff, Fetcher, ItemResult, LineKind, Problem,
    PullOptions, SubState, SyncOptions,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::output::{print_record, print_records};
use crate::cli::{
    ColorMode, OutputMode, RuleArg, SubscribeAddArgs, SubscribeArgs, SubscribeAttachArgs,
    SubscribeCommand, SubscribeRuleArgs, SubscribeSelectorArgs, SubscribeStatusArgs,
    SubscribeUpdateArgs, UpdateRuleArg,
};

pub fn command_subscribe(
    library: &Library,
    args: &SubscribeArgs,
    output: OutputMode,
    color: ColorMode,
    config: &AppConfig,
) -> Result<()> {
    let rule = config.subscribe_update();
    match &args.command {
        SubscribeCommand::Add(args) => command_add(library, args, output, config),
        SubscribeCommand::Attach(args) => command_attach(library, args, output, color),
        SubscribeCommand::Detach(args) => command_detach(library, args, output),
        SubscribeCommand::Status(args) => command_status(library, args, output, rule),
        SubscribeCommand::Diff(args) => command_diff(library, args, output, color),
        SubscribeCommand::Pull(args) => command_pull(library, args, output),
        SubscribeCommand::Sync => command_sync(library, output, rule),
        SubscribeCommand::Rule(args) => command_rule(library, args, output, rule),
    }
}

fn command_add(
    library: &Library,
    args: &SubscribeAddArgs,
    output: OutputMode,
    config: &AppConfig,
) -> Result<()> {
    let candidate = fetch(&args.url, args.file.as_deref())?;
    let tags = if args.tags.is_empty() {
        config.default_tags.clone()
    } else {
        args.tags.clone()
    };
    let options = AddOptions {
        title: args.title.clone(),
        folder: args
            .folder
            .clone()
            .or_else(|| config.default_folder.clone()),
        tags,
        update: args.update.map(update_rule),
    };
    let snippet = ops::add(library, &candidate, &options)?;
    print_written("created", &snippet, output)
}

fn command_attach(
    library: &Library,
    args: &SubscribeAttachArgs,
    output: OutputMode,
    color: ColorMode,
) -> Result<()> {
    let options = AttachOptions {
        update: args.update.map(update_rule),
        if_hash: args
            .if_hash
            .as_deref()
            .map(Fingerprint::expected)
            .transpose()?,
        force: args.force,
    };
    let target = ops::attach_target(library, &args.selector)?;
    let candidate = fetch(&args.url, args.file.as_deref())?;
    if output == OutputMode::Human && !args.force && target.differs(&candidate) {
        let color = use_color(color, io::stderr().is_terminal());
        eprint!(
            "{}",
            render_diff(&target.diff(&candidate), &candidate.source.url, color)
        );
    }
    let snippet = ops::attach(library, &target, &candidate, &options)?;
    print_written("attached", &snippet, output)
}

/// Fetch what the user named, telling them how the link was changed.
fn fetch(url: &str, file: Option<&str>) -> Result<Candidate> {
    match ops::fetch_candidate(&Fetcher::from_env(), url, file)? {
        Located::Ready(candidate) => {
            for notice in &candidate.notices {
                eprintln!("note: {}", notice.message());
            }
            Ok(*candidate)
        }
        Located::Choose(gist) => Err(SnipError::usage(
            "the gist has several files; choose one with --file",
        )
        .with_hint(ops::gist_files_hint(&gist.files))),
    }
}

fn print_written(action: &str, snippet: &Snippet, output: OutputMode) -> Result<()> {
    let (index, record) = snippet
        .subscribed_fragment()
        .expect("the snippet was just subscribed");
    let path = &snippet.loaded_fragments[index].absolute_path;
    if output == OutputMode::Human {
        println!("{action}: {}", snippet.title);
        println!("id: {}", snippet.id);
        println!("source: {}", record.url);
        println!("file: {}", path.display());
    } else {
        print_record(
            &json!({
                "action": action,
                "snippet": snippet,
                "subscription": record,
                "path": path,
                "fingerprint": snippet.fingerprint,
            }),
            output,
        )?;
    }
    Ok(())
}

fn command_detach(
    library: &Library,
    args: &SubscribeSelectorArgs,
    output: OutputMode,
) -> Result<()> {
    let (snippet, record) = ops::detach(library, &args.selector)?;
    if output == OutputMode::Human {
        println!(
            "detached: {} no longer follows {}",
            snippet.title, record.url
        );
    } else {
        print_record(
            &json!({
                "action": "detached",
                "snippet": snippet,
                "subscription": record,
                "fingerprint": snippet.fingerprint,
            }),
            output,
        )?;
    }
    Ok(())
}

fn command_rule(
    library: &Library,
    args: &SubscribeRuleArgs,
    output: OutputMode,
    default: UpdateRule,
) -> Result<()> {
    let rule = match args.rule {
        RuleArg::Manual => Some(UpdateRule::Manual),
        RuleArg::Check => Some(UpdateRule::Check),
        RuleArg::Apply => Some(UpdateRule::Apply),
        RuleArg::Inherit => None,
    };
    let (snippet, changed) = ops::set_rule(library, &args.selector, rule)?;
    if output == OutputMode::Human {
        println!("{}: {}", snippet.title, rule_label(rule, default));
    } else {
        print_record(
            &json!({
                "action": if changed { "updated" } else { "unchanged" },
                "id": snippet.id,
                "title": snippet.title,
                "rule": rule,
                "effective_rule": rule.unwrap_or(default),
                "fingerprint": snippet.fingerprint,
            }),
            output,
        )?;
    }
    Ok(())
}

fn command_status(
    library: &Library,
    args: &SubscribeStatusArgs,
    output: OutputMode,
    default: UpdateRule,
) -> Result<()> {
    let subscriptions = match &args.selector {
        Some(selector) => vec![ops::find(library, selector)?],
        None => ops::list(library)?,
    };
    if args.check {
        ops::check(
            library,
            &Fetcher::from_env(),
            &subscriptions,
            &Default::default(),
            &mut |_| {},
        );
    }
    let statuses: Vec<Status> = subscriptions
        .iter()
        .map(|subscription| ops::status(library, subscription, default))
        .collect();
    match (output, args.selector.is_some()) {
        (OutputMode::Human, true) => print_status(&statuses[0], default),
        (OutputMode::Human, false) => {
            if statuses.is_empty() {
                println!("no subscriptions");
            }
            for (index, status) in statuses.iter().enumerate() {
                if index > 0 {
                    println!();
                }
                println!(
                    "snippet: {} [{}]",
                    status.title,
                    folder_label(&status.folder)
                );
                print_status(status, default);
            }
        }
        (_, true) => print_record(&statuses[0], output)?,
        (_, false) => print_records(&statuses, output)?,
    }
    Ok(())
}

fn print_status(status: &Status, default: UpdateRule) {
    println!("state: {}", state_label(status.state));
    println!("url: {}", status.url);
    println!("rule: {}", rule_label(status.rule, default));
    match &status.problem {
        Some(Problem::Gone) => println!("problem: the file no longer exists at this URL"),
        Some(Problem::Invalid(message)) => println!("problem: {message}"),
        None => {}
    }
    match &status.checked_at {
        Some(checked_at) => println!("checked: {checked_at}{}", relative(checked_at)),
        None => println!("checked: never"),
    }
    if let Some(error) = &status.last_error {
        println!("last attempt: {error}");
    }
}

fn relative(time: &str) -> String {
    OffsetDateTime::parse(time, &Rfc3339).map_or_else(
        |_| String::new(),
        |value| {
            let now = OffsetDateTime::now_utc().unix_timestamp();
            format!(
                " ({})",
                snip::git::relative_time(value.unix_timestamp(), now)
            )
        },
    )
}

fn command_diff(
    library: &Library,
    args: &SubscribeSelectorArgs,
    output: OutputMode,
    color: ColorMode,
) -> Result<()> {
    let subscription = ops::find(library, &args.selector)?;
    let review = ops::review(library, &Fetcher::from_env(), &subscription)?;
    if output != OutputMode::Human {
        return print_record(
            &json!({
                "id": subscription.snippet_id,
                "title": subscription.title,
                "url": subscription.record.url,
                "state": review.state,
                "digest": subscription.record.digest,
                "upstream_digest": review.digest,
                "added": review.diff.added,
                "removed": review.diff.removed,
                "hunks": review.diff.hunks,
            }),
            output,
        );
    }
    if review.diff.is_empty() {
        println!("no differences from {}", subscription.record.url);
    } else {
        let color = use_color(color, io::stdout().is_terminal());
        print!(
            "{}",
            render_diff(&review.diff, &subscription.record.url, color)
        );
    }
    Ok(())
}

fn use_color(color: ColorMode, terminal: bool) -> bool {
    match color {
        ColorMode::Always => true,
        ColorMode::Never => false,
        ColorMode::Auto => terminal && std::env::var_os("NO_COLOR").is_none(),
    }
}

fn render_diff(diff: &Diff, url: &str, color: bool) -> String {
    let mut out = String::new();
    let mut line = |style: &str, text: &str| {
        if color && !style.is_empty() {
            out.push_str(&format!("\x1b[{style}m{text}\x1b[0m\n"));
        } else {
            out.push_str(text);
            out.push('\n');
        }
    };
    line("1", "--- local");
    line("1", &format!("+++ {url}"));
    for hunk in &diff.hunks {
        line("36", &hunk.header());
        for change in &hunk.lines {
            let style = match change.kind {
                LineKind::Context => "",
                LineKind::Removed => "31",
                LineKind::Added => "32",
            };
            let text = change.display_text();
            line(style, &format!("{}{text}", change.kind.marker()));
            if change.no_newline {
                line("", "\\ No newline at end of file");
            }
        }
    }
    out
}

fn command_pull(library: &Library, args: &SubscribeUpdateArgs, output: OutputMode) -> Result<()> {
    let mut subscriptions: Vec<Subscription> = Vec::new();
    if args.all {
        subscriptions = ops::list(library)?;
    }
    for selector in &args.selectors {
        let found = ops::find(library, selector)?;
        if subscriptions
            .iter()
            .all(|known| known.snippet_id != found.snippet_id)
        {
            subscriptions.push(found);
        }
    }
    let options = PullOptions {
        force: args.force,
        ..PullOptions::default()
    };
    let single = subscriptions.len() == 1;
    let fetcher = Fetcher::from_env();
    let results = ops::pull(library, &fetcher, &subscriptions, &options, &mut |result| {
        stream(result, output, |result| {
            // The only failure is reported as the command's own error instead.
            !(single && result.action == Action::Failed)
        });
    })?;
    if output == OutputMode::Json {
        print_records(&results, output)?;
    } else if output == OutputMode::Human && results.is_empty() {
        println!("no subscriptions");
    }
    match failure(&results) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// The command's error when any item failed. Its kind is the items' own when
/// they agree, so that the exit code says as much as it can.
fn failure(results: &[ItemResult]) -> Option<SnipError> {
    let kinds: Vec<ErrorKind> = results.iter().filter_map(|result| result.error).collect();
    let first = *kinds.first()?;
    if results.len() == 1 {
        return results[0].as_error();
    }
    let kind = if kinds.iter().all(|kind| *kind == first) {
        first
    } else {
        ErrorKind::Io
    };
    Some(SnipError::new(
        kind,
        format!(
            "{} of {} subscriptions could not be updated",
            kinds.len(),
            results.len()
        ),
    ))
}

fn command_sync(library: &Library, output: OutputMode, default: UpdateRule) -> Result<()> {
    let subscriptions = ops::list(library)?;
    let options = SyncOptions {
        default_rule: default,
        ..SyncOptions::default()
    };
    let fetcher = Fetcher::from_env();
    let results = ops::sync(library, &fetcher, &subscriptions, &options, &mut |result| {
        stream(result, output, |result| {
            // The usual case needs no line of its own in a hook's output.
            result.action != Action::Unchanged && result.reason != Some(Reason::Manual)
        });
        if output != OutputMode::Human
            && result.action == Action::Failed
            && let Some(message) = &result.message
        {
            eprintln!("warning: {}: {message}", result.title);
        }
    });
    match output {
        OutputMode::Human if results.is_empty() => println!("no subscriptions"),
        OutputMode::Human => println!("{}", summary(&results)),
        OutputMode::Json => print_records(&results, output)?,
        OutputMode::Jsonl => {}
    }
    Ok(())
}

/// Show a result as soon as it is known. JSON waits for the complete array.
fn stream(result: &ItemResult, output: OutputMode, show: impl Fn(&ItemResult) -> bool) {
    match output {
        OutputMode::Json => {}
        OutputMode::Jsonl => {
            if let Err(error) = print_record(result, output) {
                eprintln!("warning: {}: {error}", result.title);
            }
        }
        OutputMode::Human if show(result) => {
            let mut line = format!("{}: {}", result.action.label(), result.title);
            if let Some(message) = &result.message {
                line.push_str(&format!(" ({message})"));
            }
            if result.action == Action::Failed {
                eprintln!("{line}");
            } else {
                println!("{line}");
            }
        }
        OutputMode::Human => {}
    }
}

fn summary(results: &[ItemResult]) -> String {
    let mut line = format!("{} subscribed", results.len());
    for action in [
        Action::Updated,
        Action::UpdateAvailable,
        Action::Unchanged,
        Action::Skipped,
        Action::Failed,
    ] {
        let count = results
            .iter()
            .filter(|result| result.action == action)
            .count();
        if count > 0 {
            line.push_str(&format!(", {count} {}", action.label()));
        }
    }
    line
}

fn state_label(state: SubState) -> &'static str {
    match state {
        SubState::Current => "current",
        SubState::Update => "update available",
        SubState::Edited => "edited locally",
        SubState::Problem => "problem upstream",
    }
}

fn rule_label(rule: Option<UpdateRule>, default: UpdateRule) -> String {
    match rule {
        Some(rule) => rule.label().to_owned(),
        None => format!("{} (from config)", default.label()),
    }
}

fn update_rule(rule: UpdateRuleArg) -> UpdateRule {
    match rule {
        UpdateRuleArg::Manual => UpdateRule::Manual,
        UpdateRuleArg::Check => UpdateRule::Check,
        UpdateRuleArg::Apply => UpdateRule::Apply,
    }
}
