//! Subscription operations and commands against a fake `curl` that serves files
//! from a directory. Nothing here reaches the network.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use assert_cmd::Command;
use serde_json::Value;
use snip::service::{
    CreateOptions, EditOptions, FragmentAddOptions, add_fragment, create_snippet, delete_snippet,
    edit_snippet,
};
use snip::subscribe::ops::{self, Located};
use snip::subscribe::{
    Action, AddOptions, AttachOptions, Cancel, Candidate, Fetcher, ItemResult, PullOptions, Reason,
    SubState, Subscription, SyncOptions, digest,
};
use snip::{ErrorKind, Library, Snippet, UpdateRule};
use tempfile::TempDir;

/// Serves `www/<last URL segment>` with an ETag. `<name>.head` replaces the
/// status line and headers, `<name>.exit` makes curl itself fail, and `hook` is
/// run once, during the next request.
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
file="$here/www/${url##*/}"
if mv "$here/hook" "$here/hook.$$" 2>/dev/null; then sh "$here/hook.$$"; fi
if [ -f "$file.exit" ]; then exit "$(cat "$file.exit")"; fi
if [ -f "$file.head" ]; then
  cat "$file.head" > "$dump"
elif [ ! -f "$file" ]; then
  printf 'HTTP/2 404 \r\n\r\n' > "$dump"
  exit 0
else
  tag="\"$(cksum < "$file" | tr ' ' -)\""
  if [ "$etag" = "$tag" ]; then printf 'HTTP/2 304 \r\n\r\n' > "$dump"; exit 0; fi
  printf 'HTTP/2 200 \r\ncontent-type: text/plain\r\netag: %s\r\n\r\n' "$tag" > "$dump"
fi
if [ -f "$file" ]; then cat "$file"; fi
"#;

const URL: &str = "https://github.com/o/r/blob/main/skills/audit/SKILL.md";
const V1: &str = "---\nname: ui-audit\n---\none\r\n";
const V2: &str = "---\nname: ui-audit\n---\ntwo\n";

struct World {
    temp: TempDir,
    library: Library,
}

impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let library = Library::init(&temp.path().join("Sub.sniplib"), Some("Sub")).unwrap();
        fs::create_dir_all(temp.path().join("bin/www")).unwrap();
        fs::write(temp.path().join("bin/source"), CURL).unwrap();
        // Written by another process, so that a concurrent fork in this one
        // cannot hold it open and make running it fail (ETXTBSY).
        let installed = Process::new("sh")
            .args(["-c", "cp source curl && chmod 755 curl"])
            .current_dir(temp.path().join("bin"))
            .status()
            .unwrap();
        assert!(installed.success());
        let world = Self { temp, library };
        world.serve("SKILL.md", V1);
        world
    }

    fn bin(&self, name: &str) -> PathBuf {
        self.temp.path().join("bin").join(name)
    }

    fn serve(&self, name: &str, content: &str) {
        fs::write(self.bin("www").join(name), content).unwrap();
    }

    fn unserve(&self, name: &str) {
        fs::remove_file(self.bin("www").join(name)).unwrap();
    }

    fn during_next_request(&self, script: &str) {
        fs::write(self.bin("hook"), script).unwrap();
    }

    fn requests(&self) -> usize {
        fs::read_to_string(self.bin("requests"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn fetcher(&self) -> Fetcher {
        Fetcher::new(self.bin("curl"), self.bin("no-gh"))
    }

    fn candidate(&self, url: &str) -> Candidate {
        match ops::fetch_candidate(&self.fetcher(), url, None).unwrap() {
            Located::Ready(candidate) => *candidate,
            Located::Choose(_) => panic!("{url} is a gist"),
        }
    }

    fn add(&self, url: &str, update: Option<UpdateRule>) -> Snippet {
        let options = AddOptions {
            update,
            ..AddOptions::default()
        };
        ops::add(&self.library, &self.candidate(url), &options).unwrap()
    }

    fn read(&self, snippet: &Snippet) -> Snippet {
        self.library.resolve_one(&snippet.id.to_string()).unwrap()
    }

    fn subscription(&self, snippet: &Snippet) -> Subscription {
        ops::find(&self.library, &snippet.id.to_string()).unwrap()
    }

    fn pull(&self, snippet: &Snippet, options: &PullOptions) -> ItemResult {
        let items = [self.subscription(snippet)];
        let fetcher = self.fetcher();
        let mut results = ops::pull(&self.library, &fetcher, &items, options, &mut |_| {}).unwrap();
        results.remove(0)
    }

    fn sync(&self) -> Vec<ItemResult> {
        let items = ops::list(&self.library).unwrap();
        let options = SyncOptions::default();
        ops::sync(
            &self.library,
            &self.fetcher(),
            &items,
            &options,
            &mut |_| {},
        )
    }

    fn state(&self, snippet: &Snippet) -> SubState {
        let item = self.subscription(snippet);
        ops::status(&self.library, &item, UpdateRule::Check).state
    }

    fn snip(&self, args: &[&str]) -> Command {
        let mut command = Command::cargo_bin("snip").unwrap();
        command
            .args(["--library", self.library.root().to_str().unwrap()])
            .env("XDG_CONFIG_HOME", self.temp.path().join("config"))
            .env_remove("SNIP_LIBRARY")
            .env("SNIP_CURL_BIN", self.bin("curl"))
            .env("SNIP_GH_BIN", self.bin("no-gh"))
            .args(args);
        command
    }

    /// Standard output as JSON, and the exit code.
    fn json(&self, args: &[&str]) -> (Value, i32) {
        let output = self
            .snip(&["--output", "json"])
            .args(args)
            .output()
            .unwrap();
        let text = if output.stdout.is_empty() {
            &output.stderr
        } else {
            &output.stdout
        };
        let value = serde_json::from_slice(text)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(text)));
        (value, output.status.code().unwrap())
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Process::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(self.library.root())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

fn force() -> PullOptions {
    PullOptions {
        force: true,
        ..PullOptions::default()
    }
}

fn file(snippet: &Snippet) -> &Path {
    &snippet.loaded_fragments[0].absolute_path
}

fn content(snippet: &Snippet) -> &str {
    &snippet.loaded_fragments[0].content
}

#[test]
fn adding_stores_the_exact_bytes_under_the_file_name() {
    let world = World::new();
    let added = world.add(URL, None);
    assert_eq!(added.title, "ui-audit");
    assert_eq!(added.fragments[0].title, "SKILL.md");
    assert_eq!(added.fragments[0].language, "markdown");
    assert_eq!(added.fragments[0].file, "fragments/001-SKILL.md");
    assert_eq!(fs::read(file(&added)).unwrap(), V1.as_bytes());
    let (_, record) = added.subscribed_fragment().unwrap();
    assert_eq!(
        (record.url.as_str(), record.digest.clone()),
        (URL, digest(V1.as_bytes()))
    );
    assert_eq!(record.update, None);
    assert_eq!(world.state(&added), SubState::Current);

    // The ETag was kept: this is a 304, which changes nothing.
    let result = world.pull(&added, &PullOptions::default());
    assert_eq!(result.action, Action::Unchanged);
    assert_eq!(world.read(&added).fingerprint, added.fingerprint);
}

#[test]
fn a_pull_keeps_every_path_so_symlinks_still_resolve() {
    let world = World::new();
    let added = world.add(URL, None);
    let id = added.id.to_string();
    // The title and the language no longer match the paths they once named.
    let manifest = added.package_path.join("snippet.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("\"ui-audit\"", "\"Renamed\"")).unwrap();
    let link = world.temp.path().join("linked.md");
    std::os::unix::fs::symlink(file(&added), &link).unwrap();

    world.serve("SKILL.md", V2);
    let result = world.pull(&added, &PullOptions::default());
    assert_eq!(
        (result.action, result.state),
        (Action::Updated, SubState::Current)
    );
    let updated = world.library.resolve_one(&id).unwrap();
    assert_eq!(updated.title, "Renamed");
    assert_eq!(updated.package_path, added.package_path);
    assert_eq!(file(&updated), file(&added));
    assert_eq!(fs::read_to_string(&link).unwrap(), V2);
    assert_eq!(
        result.snippet.unwrap().fingerprint,
        updated.fingerprint,
        "callers get the written snippet"
    );
    assert_eq!(world.state(&added), SubState::Current);
}

#[test]
fn sync_follows_each_rule() {
    let world = World::new();
    for name in ["manual.md", "check.md", "apply.md", "inherit.md"] {
        world.serve(name, "one\n");
    }
    let add = |name: &str, rule| world.add(&format!("https://example.com/{name}"), rule);
    let manual = add("manual.md", Some(UpdateRule::Manual));
    let check = add("check.md", Some(UpdateRule::Check));
    let apply = add("apply.md", Some(UpdateRule::Apply));
    let inherit = add("inherit.md", None);
    for name in ["manual.md", "check.md", "apply.md", "inherit.md"] {
        world.serve(name, "two\n");
    }
    let before = world.requests();
    let results = world.sync();
    assert_eq!(world.requests() - before, 3, "manual is never fetched");
    let action = |snippet: &Snippet| {
        let result = results.iter().find(|result| result.id == snippet.id);
        result.unwrap().action
    };
    assert_eq!(action(&manual), Action::Skipped);
    assert_eq!(action(&check), Action::UpdateAvailable);
    assert_eq!(action(&apply), Action::Updated);
    assert_eq!(action(&inherit), Action::UpdateAvailable);
    assert_eq!(content(&world.read(&check)), "one\n");
    assert_eq!(content(&world.read(&apply)), "two\n");
    assert_eq!(world.state(&check), SubState::Update);
    assert_eq!(world.state(&manual), SubState::Current);

    // An explicit pull ignores the rule, and can use the body already here.
    for snippet in [&manual, &check] {
        assert_eq!(
            world.pull(snippet, &PullOptions::default()).action,
            Action::Updated
        );
        assert_eq!(content(&world.read(snippet)), "two\n");
    }
}

#[test]
fn syncing_leaves_git_clean_and_a_pull_is_one_small_change() {
    let world = World::new();
    let added = world.add(URL, Some(UpdateRule::Apply));
    world.git(&["init", "-q"]);
    world.git(&["add", "-A"]);
    world.git(&["commit", "-qm", "one"]);
    let modified = || fs::metadata(added.package_path.join("snippet.toml")).unwrap();
    let before = modified().modified().unwrap();
    for _ in 0..3 {
        assert_eq!(world.sync()[0].action, Action::Unchanged);
    }
    assert_eq!(modified().modified().unwrap(), before);
    assert_eq!(world.git(&["status", "--porcelain"]), "");

    world.serve("SKILL.md", V2);
    assert_eq!(world.sync()[0].action, Action::Updated);
    let changed = world.git(&["-c", "core.quotepath=false", "diff", "--name-only"]);
    let names: Vec<_> = changed
        .lines()
        .map(|line| line.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(names, ["001-SKILL.md", "snippet.toml"]);
    let manifest = world.git(&["diff", "--numstat", "--", "*/snippet.toml"]);
    assert!(
        manifest.starts_with("1\t1\t"),
        "only the digest: {manifest}"
    );

    // A rollback through Git is an update again, although the ETag matches.
    world.git(&["checkout", "-q", "--", "."]);
    assert_eq!(world.state(&added), SubState::Update);
    assert_eq!(world.sync()[0].action, Action::Updated);
    assert_eq!(content(&world.read(&added)), V2);
}

#[test]
fn local_edits_are_only_replaced_with_force() {
    let world = World::new();
    let added = world.add(URL, Some(UpdateRule::Apply));
    for upstream in [V1, V2] {
        world.serve("SKILL.md", upstream);
        fs::write(file(&added), "mine\n").unwrap();
        assert_eq!(world.state(&added), SubState::Edited);

        let result = world.sync().remove(0);
        assert_eq!(
            (result.action, result.reason),
            (Action::Skipped, Some(Reason::Edited))
        );
        let result = world.pull(&added, &PullOptions::default());
        assert_eq!(
            (result.action, result.reason, result.error),
            (
                Action::Failed,
                Some(Reason::Edited),
                Some(ErrorKind::Conflict)
            )
        );
        assert_eq!(fs::read_to_string(file(&added)).unwrap(), "mine\n");

        // With V1 this restores a version whose body is no longer cached.
        assert_eq!(world.pull(&added, &force()).action, Action::Updated);
        assert_eq!(fs::read_to_string(file(&added)).unwrap(), upstream);
        assert_eq!(world.state(&added), SubState::Current);
    }
}

#[test]
fn local_content_equal_to_upstream_only_updates_the_digest() {
    let world = World::new();
    let added = world.add(URL, None);
    world.serve("SKILL.md", V2);
    fs::write(file(&added), V2).unwrap();
    let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
    let before = inode(file(&added));

    let available = world.sync().remove(0);
    assert_eq!(
        (available.action, available.reason),
        (Action::UpdateAvailable, Some(Reason::AlreadyMatches))
    );
    let result = world.pull(&added, &PullOptions::default());
    assert_eq!(
        (result.action, result.reason),
        (Action::Updated, Some(Reason::AlreadyMatches))
    );
    assert_eq!(inode(file(&added)), before, "the file was not rewritten");
    let now = world.read(&added);
    assert_eq!(
        now.subscribed_fragment().unwrap().1.digest,
        digest(V2.as_bytes())
    );
    assert_eq!(world.state(&added), SubState::Current);
}

#[test]
fn locked_snippets_need_force_and_are_skipped_by_sync() {
    let world = World::new();
    let added = world.add(URL, Some(UpdateRule::Apply));
    let lock = EditOptions {
        locked: Some(true),
        ..EditOptions::default()
    };
    edit_snippet(&world.library, &added.id.to_string(), &lock).unwrap();
    assert_eq!(
        world.pull(&added, &PullOptions::default()).action,
        Action::Unchanged
    );
    world.serve("SKILL.md", V2);
    let result = world.sync().remove(0);
    assert_eq!(
        (result.action, result.reason),
        (Action::Skipped, Some(Reason::Locked))
    );
    let result = world.pull(&added, &PullOptions::default());
    assert_eq!(
        (result.action, result.reason),
        (Action::Failed, Some(Reason::Locked))
    );
    assert_eq!(content(&world.read(&added)), V1);
    assert_eq!(world.pull(&added, &force()).action, Action::Updated);
    assert!(world.read(&added).locked);
}

#[test]
fn upstream_problems_and_outages_never_touch_the_content() {
    let world = World::new();
    let added = world.add(URL, Some(UpdateRule::Apply));
    let fingerprint = added.fingerprint.clone();
    let head = world.bin("www").join("SKILL.md.head");
    let exit = world.bin("www").join("SKILL.md.exit");

    // Offline: the state does not change.
    fs::write(&exit, "6").unwrap();
    let result = world.pull(&added, &force());
    assert_eq!(
        (result.action, result.reason, result.state),
        (Action::Failed, Some(Reason::Unreachable), SubState::Current)
    );
    assert_eq!(result.error, Some(ErrorKind::Io));
    fs::remove_file(&exit).unwrap();

    // A page instead of the file, an empty file, and no file at all.
    fs::write(&head, "HTTP/2 200 \r\ncontent-type: text/html\r\n\r\n").unwrap();
    let html = world.sync().remove(0);
    fs::remove_file(&head).unwrap();
    world.serve("SKILL.md", "");
    let empty = world.sync().remove(0);
    world.unserve("SKILL.md");
    let gone = world.pull(&added, &force());
    for result in [html, empty, gone] {
        assert_eq!(
            (result.action, result.reason, result.state),
            (
                Action::Failed,
                Some(Reason::UpstreamProblem),
                SubState::Problem
            )
        );
    }
    let now = world.read(&added);
    assert_eq!((content(&now), &now.fingerprint), (V1, &fingerprint));
    assert_eq!(world.state(&added), SubState::Problem);

    world.serve("SKILL.md", V2);
    assert_eq!(world.sync()[0].action, Action::Updated);
}

#[test]
fn changes_made_during_the_fetch_win() {
    let edit = |snippet: &Snippet| format!("printf edited > '{}'", file(snippet).display());
    let manifest = |snippet: &Snippet| snippet.package_path.join("snippet.toml");
    let replace = |snippet: &Snippet, text: String| {
        let path = manifest(snippet);
        let prepared = snippet.package_path.join("../../../prepared.toml");
        fs::write(&prepared, text).unwrap();
        format!("cp '{}' '{}'", prepared.display(), path.display())
    };
    type Race<'a> = Box<dyn Fn(&Snippet) -> String + 'a>;
    let races: [(&str, Race); 4] = [
        ("local edit", Box::new(edit)),
        (
            "detach",
            Box::new(|snippet| {
                let text = fs::read_to_string(manifest(snippet)).unwrap();
                let end = text.find("[fragments.subscription]").unwrap();
                replace(snippet, text[..end].to_owned())
            }),
        ),
        (
            "new URL",
            Box::new(|snippet| {
                let text = fs::read_to_string(manifest(snippet)).unwrap();
                replace(snippet, text.replace("blob/main", "blob/next"))
            }),
        ),
        (
            "deletion",
            Box::new(|snippet| {
                let package = snippet.package_path.display();
                format!("mv '{package}' '{package}/../../../gone'")
            }),
        ),
    ];
    for (name, race) in &races {
        // Forcing must not help: the user never saw what would be lost.
        for forced in [false, true] {
            let world = World::new();
            let added = world.add(URL, Some(UpdateRule::Apply));
            world.serve("SKILL.md", V2);
            world.during_next_request(&race(&added));
            let options = if forced {
                force()
            } else {
                PullOptions::default()
            };
            let result = world.pull(&added, &options);
            assert_eq!(
                (result.action, result.reason),
                (Action::Failed, Some(Reason::LocalChanged)),
                "{name}: {result:?}"
            );
            match *name {
                "deletion" => assert!(!added.package_path.exists()),
                "local edit" => {
                    assert_eq!(fs::read_to_string(file(&added)).unwrap(), "edited");
                }
                _ => assert_eq!(fs::read_to_string(file(&added)).unwrap(), V1),
            }
            if *name == "detach" {
                assert!(world.read(&added).subscribed_fragment().is_none());
            }
        }

        let world = World::new();
        let added = world.add(URL, Some(UpdateRule::Apply));
        world.serve("SKILL.md", V2);
        world.during_next_request(&race(&added));
        assert_eq!(world.sync()[0].action, Action::Skipped, "{name}");
    }
}

#[test]
fn nothing_holds_the_library_lock_during_a_request() {
    let world = World::new();
    let added = world.add(URL, None);
    world.serve("SKILL.md", V2);
    let snip = assert_cmd::cargo::cargo_bin("snip");
    let (bin, root) = (snip.display(), world.library.root().display());
    let config = world.temp.path().join("config");
    world.during_next_request(&format!(
        "XDG_CONFIG_HOME='{}' '{bin}' --library '{root}' edit {} --tag during >&2",
        config.display(),
        added.id
    ));
    let result = world.pull(&added, &PullOptions::default());
    assert_eq!(result.action, Action::Updated);
    let now = world.read(&added);
    assert_eq!(
        (content(&now), &now.tags[..]),
        (V2, &["during".to_owned()][..])
    );
}

#[test]
fn only_the_reviewed_version_is_written() {
    let world = World::new();
    let added = world.add(URL, None);
    world.serve("SKILL.md", V2);
    let item = world.subscription(&added);
    let review = ops::review(&world.library, &world.fetcher(), &item).unwrap();
    assert_eq!((review.text.as_str(), review.state), (V2, SubState::Update));
    assert_eq!((review.diff.added, review.diff.removed), (1, 1));
    let expecting = PullOptions {
        expected: Some(review.digest),
        ..force()
    };

    world.serve("SKILL.md", "three\n");
    let result = world.pull(&added, &expecting);
    assert_eq!(
        (result.action, result.reason),
        (Action::Failed, Some(Reason::UpstreamChanged))
    );
    assert_eq!(content(&world.read(&added)), V1);

    world.serve("SKILL.md", V2);
    assert_eq!(world.pull(&added, &expecting).action, Action::Updated);
    let error = ops::pull(
        &world.library,
        &world.fetcher(),
        &[item.clone(), item],
        &expecting,
        &mut |_| {},
    );
    assert_eq!(error.unwrap_err().kind, ErrorKind::Usage);
}

#[test]
fn progress_reports_every_item_and_results_keep_their_order() {
    let world = World::new();
    let mut ids = Vec::new();
    for index in 0..9 {
        let name = format!("{index}.md");
        world.serve(&name, "one\n");
        ids.push(world.add(&format!("https://example.com/{name}"), None).id);
        world.serve(&name, "two\n");
    }
    let items = ops::list(&world.library).unwrap();
    let order: Vec<_> = items.iter().map(|item| item.snippet_id).collect();
    let mut seen = Vec::new();
    let results = ops::pull(
        &world.library,
        &world.fetcher(),
        &items,
        &PullOptions::default(),
        &mut |result| seen.push(result.id),
    )
    .unwrap();
    assert!(
        results
            .iter()
            .all(|result| result.action == Action::Updated)
    );
    assert_eq!(results.iter().map(|r| r.id).collect::<Vec<_>>(), order);
    seen.sort();
    ids.sort();
    assert_eq!(seen, ids);
}

#[test]
fn a_cancelled_update_is_not_written() {
    let world = World::new();
    let added = world.add(URL, Some(UpdateRule::Apply));
    let other = world.add(URL, Some(UpdateRule::Apply));
    world.serve("SKILL.md", V2);
    let cancel = Cancel::default();
    let options = PullOptions {
        cancel: cancel.clone(),
        ..PullOptions::default()
    };
    let items = [world.subscription(&added), world.subscription(&other)];
    let results = ops::pull(
        &world.library,
        &world.fetcher(),
        &items,
        &options,
        &mut |_| cancel.cancel(),
    )
    .unwrap();
    let written = results.iter().filter(|r| r.action == Action::Updated);
    assert_eq!(written.count(), 1);
    assert!(results.iter().all(|result| {
        result.action == Action::Updated || result.reason == Some(Reason::Cancelled)
    }));
    cancel.finish(&world.library).unwrap();
}

fn plain(library: &Library, text: &str) -> Snippet {
    create_snippet(
        library,
        &CreateOptions {
            title: "Plain".to_owned(),
            language: "markdown".to_owned(),
            content: text.to_owned(),
            ..CreateOptions::default()
        },
    )
    .unwrap()
}

#[test]
fn attaching_keeps_paths_and_needs_force_to_replace_content() {
    let world = World::new();
    let candidate = world.candidate(URL);
    let options = |force| AttachOptions {
        force,
        ..AttachOptions::default()
    };
    let same = plain(&world.library, V1);
    let target = ops::attach_target(&world.library, &same.id.to_string()).unwrap();
    assert!(!target.differs(&candidate) && target.diff(&candidate).is_empty());
    let attached = ops::attach(&world.library, &target, &candidate, &options(false)).unwrap();
    assert_eq!(file(&attached), file(&same));
    assert_eq!(attached.fragments[0].title, same.fragments[0].title);
    assert_eq!(world.state(&same), SubState::Current);

    let other = plain(&world.library, "mine\n");
    let target = ops::attach_target(&world.library, &other.id.to_string()).unwrap();
    assert!(target.differs(&candidate));
    let error = ops::attach(&world.library, &target, &candidate, &options(false)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(world.read(&other).fingerprint, other.fingerprint);

    // An edit made after the user agreed to lose "mine" is not lost.
    fs::write(file(&other), "newer\n").unwrap();
    let error = ops::attach(&world.library, &target, &candidate, &options(true)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(content(&world.read(&other)), "newer\n");

    fs::write(file(&other), "mine\n").unwrap();
    let attached = ops::attach(&world.library, &target, &candidate, &options(true)).unwrap();
    assert_eq!((content(&attached), file(&attached)), (V1, file(&other)));

    let error = ops::attach_target(&world.library, &other.id.to_string()).unwrap_err();
    assert!(error.hint.unwrap().contains("subscribe detach"));
}

#[test]
fn only_unpublished_single_fragment_snippets_can_be_attached() {
    let world = World::new();
    let two = plain(&world.library, "x\n");
    let id = two.id.to_string();
    let second = FragmentAddOptions {
        title: "Second".to_owned(),
        language: "text".to_owned(),
        ..FragmentAddOptions::default()
    };
    add_fragment(&world.library, &id, &second).unwrap();
    let error = ops::attach_target(&world.library, &id).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(error.message.contains("2 fragments"));

    let published = plain(&world.library, "y\n");
    let manifest = published.package_path.join("snippet.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let gist = "[[remotes]]\nkind = \"gist\"\nhost = \"github.com\"\nid = \"abc\"\nurl = \"https://gist.github.com/abc\"\n\n";
    fs::write(
        &manifest,
        text.replacen("[[fragments]]", &format!("{gist}[[fragments]]"), 1),
    )
    .unwrap();
    let error = ops::attach_target(&world.library, &published.id.to_string()).unwrap_err();
    assert!(error.hint.unwrap().contains("gist detach"));
    assert_eq!(world.requests(), 0, "refused before any download");
}

#[test]
fn rules_and_detaching_change_only_the_record() {
    let world = World::new();
    let added = world.add(URL, None);
    let id = added.id.to_string();
    let rule = |rule| ops::set_rule(&world.library, &id, rule).unwrap();
    assert!(!rule(None).1);
    let (changed, written) = rule(Some(UpdateRule::Apply));
    assert!(written);
    let (_, record) = changed.subscribed_fragment().unwrap();
    assert_eq!(record.rule(), Some(UpdateRule::Apply));
    assert!(!rule(Some(UpdateRule::Apply)).1);
    assert!(rule(None).1);
    assert_eq!(world.read(&added).fingerprint, added.fingerprint);

    let cache = world.library.root().join(".snip/cache/subscriptions");
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
    let (detached, record) = ops::detach(&world.library, &id).unwrap();
    assert_eq!(record.url, URL);
    assert!(detached.subscribed_fragment().is_none());
    assert_eq!((content(&detached), file(&detached)), (V1, file(&added)));
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
    let error = ops::detach(&world.library, &id).unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    edit_snippet(
        &world.library,
        &id,
        &EditOptions {
            content: Some("mine now\n".to_owned()),
            ..EditOptions::default()
        },
    )
    .unwrap();
}

#[test]
fn the_trash_is_never_checked() {
    let world = World::new();
    let added = world.add(URL, None);
    delete_snippet(&world.library, &added.id.to_string(), None, false).unwrap();
    let before = world.requests();
    assert!(world.sync().is_empty());
    assert_eq!(world.requests(), before);
}

#[test]
fn a_damaged_url_fails_alone() {
    let world = World::new();
    let added = world.add(URL, None);
    let good = world.add(URL, None);
    let manifest = added.package_path.join("snippet.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("https://github", "ftp://github")).unwrap();
    let results = world.sync();
    let of = |snippet: &Snippet| results.iter().find(|r| r.id == snippet.id).unwrap();
    assert_eq!(of(&added).action, Action::Failed);
    assert_eq!(of(&good).action, Action::Unchanged);
}

// ---------------------------------------------------------------------------
// Commands

#[test]
fn add_status_diff_and_pull_commands() {
    let world = World::new();
    let pinned = URL.replace("main", "0123456789abcdef0123456789abcdef01234567");
    let output = world
        .snip(&["--output", "json", "subscribe", "add", &pinned])
        .args(["--folder", "Skills", "--tag", "ai", "--update", "check"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pinned to revision 0123456"));
    let added: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(added["action"], "created");
    assert_eq!(added["snippet"]["folder"], "Skills");
    assert_eq!(added["snippet"]["tags"][0], "ai");
    assert_eq!(added["subscription"]["update"], "check");
    assert_eq!(added["subscription"]["url"], URL.replace("main", "HEAD"));
    let id = added["snippet"]["id"].as_str().unwrap().to_owned();
    let path = PathBuf::from(added["path"].as_str().unwrap());

    world.serve("SKILL.md", V2);
    let (status, code) = world.json(&["subscribe", "status", &id]);
    assert_eq!((status["state"].as_str(), code), (Some("current"), 0));
    let (status, _) = world.json(&["subscribe", "status", "--all", "--check"]);
    assert_eq!(status[0]["state"], "update");
    assert_eq!(status[0]["effective_rule"], "check");
    assert_eq!(fs::read_to_string(&path).unwrap(), V1);

    let (diff, code) = world.json(&["subscribe", "diff", "ui-audit"]);
    assert_eq!((diff["added"].as_u64(), code), (Some(1), 0));
    assert_eq!(diff["hunks"][0]["lines"][3]["kind"], "removed");
    let text = world.snip(&["subscribe", "diff", &id]).output().unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("-one^M\n+two\n"), "{text}");

    let (results, code) = world.json(&["subscribe", "pull", &id, "ui-audit"]);
    assert_eq!(results.as_array().unwrap().len(), 1, "the same snippet");
    assert_eq!((results[0]["action"].as_str(), code), (Some("updated"), 0));
    assert_eq!(fs::read_to_string(&path).unwrap(), V2);
    world.snip(&["subscribe", "pull"]).assert().code(2);
}

#[test]
fn pull_exits_with_the_failure_and_sync_does_not() {
    let world = World::new();
    world.serve("good.md", "one\n");
    world.add("https://example.com/good.md", None);
    let added = world.add(URL, None);
    let id = added.id.to_string();
    fs::write(file(&added), "mine\n").unwrap();
    let output = world
        .snip(&["--output", "json", "subscribe", "pull", &id])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    let results: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(results[0]["action"], "failed");
    assert_eq!(results[0]["reason"], "edited");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "conflict");
    assert!(
        error["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("subscribe diff")
    );

    fs::write(file(&added), V1).unwrap();
    world.unserve("SKILL.md");
    let (results, code) = world.json(&["subscribe", "pull", "--all"]);
    assert_eq!(code, 3, "every failure was of the same kind");
    assert_eq!(results.as_array().unwrap().len(), 2);

    world
        .snip(&["subscribe", "sync"])
        .assert()
        .success()
        .stdout("2 subscribed · 1 unchanged · 1 failed\n")
        .stderr("failed: ui-audit (the file no longer exists at this URL)\n");
    let lines = world
        .snip(&["--output", "jsonl", "subscribe", "sync"])
        .output()
        .unwrap();
    assert!(lines.status.success());
    assert_eq!(String::from_utf8(lines.stdout).unwrap().lines().count(), 2);
    assert!(String::from_utf8_lossy(&lines.stderr).contains("warning: ui-audit"));
}

#[test]
fn the_configured_rule_applies_to_subscriptions_without_their_own() {
    let world = World::new();
    let added = world.add(URL, None);
    world.serve("SKILL.md", V2);
    world
        .snip(&["config", "set", "subscribe.update", "apply"])
        .assert()
        .success();
    let id = added.id.to_string();
    world
        .snip(&["subscribe", "rule", &id, "manual"])
        .assert()
        .success()
        .stdout("ui-audit: manual\n");
    let (results, _) = world.json(&["subscribe", "sync"]);
    assert_eq!(results[0]["reason"], "manual");
    let (rule, _) = world.json(&["subscribe", "rule", &id, "inherit"]);
    assert_eq!(rule["effective_rule"], "apply");
    let (results, _) = world.json(&["subscribe", "sync"]);
    assert_eq!(results[0]["action"], "updated");
}

#[test]
fn attach_and_detach_commands() {
    let world = World::new();
    let snippet = plain(&world.library, "mine\n");
    let id = snippet.id.to_string();
    let output = world
        .snip(&["subscribe", "attach", &id, URL])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("-mine\n") && stderr.contains("--force"),
        "{stderr}"
    );
    let stale = "0".repeat(16);
    let (_, code) = world.json(&[
        "subscribe",
        "attach",
        &id,
        URL,
        "--force",
        "--if-hash",
        &stale,
    ]);
    assert_eq!(code, 4);
    let (attached, code) = world.json(&["subscribe", "attach", &id, URL, "--force"]);
    assert_eq!((attached["action"].as_str(), code), (Some("attached"), 0));
    let (detached, code) = world.json(&["subscribe", "detach", &id]);
    assert_eq!((detached["action"].as_str(), code), (Some("detached"), 0));
    let (_, code) = world.json(&["subscribe", "status", &id]);
    assert_eq!(code, 3);
}

#[test]
fn a_gist_with_several_files_needs_a_choice() {
    const GIST: &str = "5b0e0062eb8e9654adad7bb1d81cc75f";
    let world = World::new();
    let raw = |name: &str| format!("https://gist.githubusercontent.com/u/{GIST}/raw/{name}");
    let listing = serde_json::json!({"files": {
        "a.py": {"raw_url": raw("a.py"), "size": 4},
        "b.md": {"raw_url": raw("b.md"), "size": 4},
    }});
    world.serve(GIST, &listing.to_string());
    world.serve("a.py", "a=1\n");
    let url = format!("https://gist.github.com/u/{GIST}");
    let (error, code) = world.json(&["subscribe", "add", &url]);
    assert_eq!(code, 2);
    let hint = error["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("a.py") && hint.contains("b.md"));
    let (_, code) = world.json(&["subscribe", "add", &url, "--file", "c"]);
    assert_eq!(code, 3);
    let (added, code) = world.json(&["subscribe", "add", &url, "--file", "a.py"]);
    assert_eq!(code, 0);
    assert_eq!(added["subscription"]["url"], raw("a.py"));
    let (_, code) = world.json(&["subscribe", "add", URL, "--file", "a.py"]);
    assert_eq!(code, 2, "not a gist");
    let Located::Choose(gist) = ops::fetch_candidate(&world.fetcher(), &url, None).unwrap() else {
        panic!("expected a choice")
    };
    let candidate = ops::fetch_choice(&world.fetcher(), &gist.files[0]).unwrap();
    assert_eq!(candidate.body.text, "a=1\n");
}

#[test]
fn list_can_show_only_subscribed_snippets() {
    let world = World::new();
    plain(&world.library, "x\n");
    let added = world.add(URL, None);
    // First from a scan, then from the metadata cache.
    for _ in 0..2 {
        let (rows, _) = world.json(&["list", "--subscribed"]);
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], added.id.to_string());
        assert_eq!(rows[0]["subscribed"], true);
        let (rows, _) = world.json(&["list", "--brief"]);
        assert_eq!(rows.as_array().unwrap().len(), 2);
    }
}

#[test]
fn edit_refuses_subscribed_content_before_opening_an_editor() {
    let world = World::new();
    let added = world.add(URL, None);
    let id = added.id.to_string();
    let marker = world.temp.path().join("editor-ran");
    let edit = |args: &[&str]| {
        let mut command = world.snip(&["--output", "json", "edit", &id]);
        command
            .args(args)
            .env("VISUAL", format!("touch {}", marker.display()));
        let output = command.output().unwrap();
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        (error, output.status.code())
    };
    let (error, code) = edit(&[]);
    assert_eq!(code, Some(4));
    assert!(
        error["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("subscribe detach")
    );
    assert!(!marker.exists());
    // Other targets get as far as asking for a terminal.
    for target in ["--note-editor", "--readme-editor", "--metadata-editor"] {
        let (error, code) = edit(&[target]);
        assert_eq!(code, Some(2), "{error}");
    }
}
