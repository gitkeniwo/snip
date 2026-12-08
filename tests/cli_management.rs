use assert_cmd::Command;
use serde_json::Value;
use std::fs;
use std::path::Path;

fn command(library: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::cargo_bin("snip").unwrap();
    command
        .arg("--library")
        .arg(library)
        .args(["--output", "json"])
        .args(arguments);
    command
}

fn json(library: &Path, arguments: &[&str]) -> Value {
    let output = command(library, arguments).output().unwrap();
    assert!(
        output.status.success(),
        "snip {} failed:\n{}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn snippet_id(value: &Value) -> String {
    value["snippet"]["id"].as_str().unwrap().to_owned()
}

fn theme_command(config_home: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::cargo_bin("snip").unwrap();
    command
        .env("XDG_CONFIG_HOME", config_home)
        .args(["--output", "json"])
        .args(arguments);
    command
}

#[cfg(feature = "tui")]
fn keys_command(config_home: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::cargo_bin("snip").unwrap();
    command
        .env("XDG_CONFIG_HOME", config_home)
        .args(["--output", "json"])
        .args(arguments);
    command
}

#[cfg(feature = "tui")]
#[test]
fn cli_lists_shows_paths_and_exports_keys_without_a_library() {
    let temporary = tempfile::tempdir().unwrap();
    let config_home = temporary.path();

    let listed = keys_command(config_home, &["keys", "list"])
        .output()
        .unwrap();
    assert!(listed.status.success());
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let bindings = listed.as_array().unwrap();
    assert!(bindings.iter().any(|binding| {
        binding["mode"] == "global"
            && binding["chord"] == "ctrl-g"
            && binding["action"] == "git.toggle-console"
            && binding["source"] == "default"
    }));

    let list_mode = keys_command(config_home, &["keys", "list", "--mode", "list"])
        .output()
        .unwrap();
    let list_mode: Value = serde_json::from_slice(&list_mode.stdout).unwrap();
    assert!(
        list_mode
            .as_array()
            .unwrap()
            .iter()
            .all(|binding| binding["mode"] == "list")
    );

    let shown = keys_command(config_home, &["keys", "show", "snippet.edit-content"])
        .output()
        .unwrap();
    assert!(shown.status.success());
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(shown["action"], "snippet.edit-content");
    assert_eq!(shown["bindings"].as_array().unwrap().len(), 2);

    let legacy = keys_command(config_home, &["keys", "show", "snippet.open-vscode"])
        .output()
        .unwrap();
    assert!(legacy.status.success());
    let legacy: Value = serde_json::from_slice(&legacy.stdout).unwrap();
    assert_eq!(legacy["action"], "snippet.open-gui");

    let checked = keys_command(config_home, &["keys", "check"])
        .output()
        .unwrap();
    assert!(checked.status.success());
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["ok"], true);
    assert!(checked["diagnostics"].as_array().unwrap().is_empty());

    keys_command(config_home, &["keys", "show", "snippet.edit-contnt"])
        .assert()
        .code(3)
        .stderr(predicates::str::contains("did you mean"));

    let path = keys_command(config_home, &["keys", "path"])
        .output()
        .unwrap();
    let path: Value = serde_json::from_slice(&path.stdout).unwrap();
    assert_eq!(
        path["path"],
        config_home
            .join("snip")
            .join("keys.toml")
            .display()
            .to_string()
    );

    keys_command(config_home, &["keys", "export", "--mode", "list"])
        .assert()
        .success();
    let exported = config_home.join("snip/keys.toml");
    let contents = fs::read_to_string(&exported).unwrap();
    assert!(contents.starts_with("# Key bindings for snip."));
    assert!(
        !contents
            .lines()
            .any(|line| line == "inherit-defaults = false")
    );
    assert!(contents.contains("[list]"));
    assert!(!contents.contains("[global]"));
    let global = keys_command(config_home, &["keys", "list", "--mode", "global"])
        .output()
        .unwrap();
    assert!(global.status.success());
    let global: Value = serde_json::from_slice(&global.stdout).unwrap();
    assert!(!global.as_array().unwrap().is_empty());
    keys_command(config_home, &["keys", "export"])
        .assert()
        .code(5);
    keys_command(config_home, &["keys", "export", "--force"])
        .assert()
        .success();
    let contents = fs::read_to_string(&exported).unwrap();
    assert!(contents.contains("inherit-defaults = false"));
}

#[cfg(feature = "tui")]
#[test]
fn cli_keys_check_reports_strict_errors_warnings_and_infos() {
    let temporary = tempfile::tempdir().unwrap();
    let config_home = temporary.path();
    let directory = config_home.join("snip");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("keys.toml"),
        r#"
            [global]
            "library.search" = "e"
            "not.a-real-action" = "x"
            "git.toggle-console" = []

            [list]
            "snippet.edit-content" = "m"

            [git]
            "ui.dismiss" = []
        "#,
    )
    .unwrap();

    let checked = keys_command(config_home, &["keys", "check"])
        .output()
        .unwrap();
    assert_eq!(checked.status.code(), Some(1));
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["ok"], false);
    let diagnostics = checked["diagnostics"].as_array().unwrap();
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["level"] == "error"
            && diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("unknown key binding action")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["level"] == "warning"
            && diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("mode \"git\" has no exit binding")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["level"] == "info"
            && diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("taken from snippet.move")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["level"] == "info"
            && diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("shadows library.search")
    }));
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("snippet.move"))
            .count(),
        1
    );
}

#[cfg(feature = "tui")]
#[test]
fn cli_keys_check_succeeds_when_diagnostics_are_info_only() {
    let temporary = tempfile::tempdir().unwrap();
    let config_home = temporary.path();
    let directory = config_home.join("snip");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("keys.toml"),
        "[list]\n\"snippet.edit-content\" = \"m\"\n",
    )
    .unwrap();

    let checked = keys_command(config_home, &["keys", "check"])
        .output()
        .unwrap();
    assert!(checked.status.success());
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["ok"], true);
    let diagnostics = checked["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["level"], "info");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("taken from snippet.move")
    );
}

#[cfg(feature = "tui")]
#[test]
fn cli_keys_check_treats_an_explicit_unbind_as_info() {
    let temporary = tempfile::tempdir().unwrap();
    let config_home = temporary.path();
    let directory = config_home.join("snip");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("keys.toml"),
        "[list]\n\"snippet.move-to-trash\" = []\n",
    )
    .unwrap();

    let checked = keys_command(config_home, &["keys", "check"])
        .output()
        .unwrap();
    assert!(checked.status.success());
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["ok"], true);
    let diagnostics = checked["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["level"], "info");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("snippet.move-to-trash has no key")
    );
}

#[test]
fn cli_lists_checks_uses_and_exports_themes_without_a_library() {
    let temporary = tempfile::tempdir().unwrap();
    let config_home = temporary.path();

    let output = theme_command(config_home, &["theme", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let themes: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        themes
            .as_array()
            .unwrap()
            .iter()
            .any(|theme| theme["name"] == "dark-gruvbox")
    );

    let light = theme_command(config_home, &["theme", "list", "--appearance", "light"])
        .output()
        .unwrap();
    let light: Value = serde_json::from_slice(&light.stdout).unwrap();
    assert!(
        light
            .as_array()
            .unwrap()
            .iter()
            .all(|theme| theme["appearance"] == "light")
    );

    let shown = theme_command(config_home, &["theme", "show", "dark-gruvbox"])
        .output()
        .unwrap();
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(shown["ui"].as_object().unwrap().len(), 18);

    theme_command(config_home, &["theme", "check", "dark-gruvbox"])
        .assert()
        .success();
    theme_command(config_home, &["theme", "use", "light-gruvbox"])
        .assert()
        .success();
    theme_command(
        config_home,
        &["config", "set", "tui-dark-theme", "dark-nord"],
    )
    .assert()
    .success();
    let shown_config = theme_command(config_home, &["config", "show"])
        .output()
        .unwrap();
    let shown_config: Value = serde_json::from_slice(&shown_config.stdout).unwrap();
    assert_eq!(
        shown_config["config"]["tui"]["light_theme"],
        "light-gruvbox"
    );
    assert_eq!(shown_config["config"]["tui"]["dark_theme"], "dark-nord");
    theme_command(config_home, &["config", "unset", "tui-dark-theme"])
        .assert()
        .success();

    theme_command(
        config_home,
        &["theme", "export", "dark-nord", "--as", "mine"],
    )
    .assert()
    .success();
    let exported = config_home.join("snip/themes/mine.toml");
    assert!(exported.is_file());
    theme_command(
        config_home,
        &["theme", "export", "dark-nord", "--as", "mine"],
    )
    .assert()
    .failure();

    let exported_theme = fs::read_to_string(&exported).unwrap();
    let selection_bg = exported_theme
        .lines()
        .find_map(|line| line.strip_prefix("selection_bg = "))
        .unwrap();
    let selection_fg = exported_theme
        .lines()
        .find(|line| line.starts_with("selection_fg = "))
        .unwrap();
    let broken =
        exported_theme.replacen(selection_fg, &format!("selection_fg = {selection_bg}"), 1);
    fs::write(&exported, broken).unwrap();
    theme_command(config_home, &["theme", "check", "mine"])
        .assert()
        .code(1);

    // A theme that fails to load is still listed under the appearance it asked
    // for, so a broken light theme stays reachable from the light picker.
    fs::write(
        config_home.join("snip/themes/half-written.toml"),
        "schema_version = 1\nname = \"half-written\"\nappearance = \"light\"\n[ui]\naccent = \"nonsense\"\n",
    )
    .unwrap();
    let listed = theme_command(config_home, &["theme", "list"])
        .output()
        .unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let broken = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|theme| theme["name"] == "half-written")
        .unwrap();
    assert_eq!(broken["appearance"], "light");
    assert!(broken["error"].is_string());
}

#[test]
fn cli_imports_base16_schemes() {
    let temporary = tempfile::tempdir().unwrap();
    let config_home = temporary.path().join("config");
    let scheme = temporary.path().join("kanagawa.yaml");
    let source = include_str!("../assets/base16/nord.yaml");
    fs::write(&scheme, source).unwrap();

    let mut human_import = Command::cargo_bin("snip").unwrap();
    let human_output = human_import
        .env("XDG_CONFIG_HOME", &config_home)
        .args([
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "human-import",
        ])
        .output()
        .unwrap();
    assert!(human_output.status.success());
    assert_eq!(
        String::from_utf8(human_output.stdout).unwrap(),
        format!(
            "imported: {}\n",
            config_home
                .join("snip")
                .join("themes")
                .join("human-import.toml")
                .display()
        )
    );

    theme_command(
        &config_home,
        &[
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "imported",
        ],
    )
    .assert()
    .success();
    let imported = config_home.join("snip/themes/imported.toml");
    assert!(imported.is_file());
    let listed = theme_command(&config_home, &["theme", "list"])
        .output()
        .unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|theme| theme["name"] == "imported")
    );
    theme_command(&config_home, &["theme", "check", "imported"])
        .assert()
        .success();

    theme_command(&config_home, &["theme", "import", scheme.to_str().unwrap()])
        .assert()
        .success();
    assert!(config_home.join("snip/themes/kanagawa.toml").is_file());
    theme_command(
        &config_home,
        &[
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "imported",
        ],
    )
    .assert()
    .failure();
    theme_command(
        &config_home,
        &[
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "imported",
            "--force",
        ],
    )
    .assert()
    .success();

    let dry_run = theme_command(
        &config_home,
        &[
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "dry-run",
            "--dry-run",
        ],
    )
    .output()
    .unwrap();
    assert!(dry_run.status.success());
    let dry_run: Value = serde_json::from_slice(&dry_run.stdout).unwrap();
    assert!(dry_run["path"].is_null());
    assert_eq!(dry_run["theme"]["ui"].as_object().unwrap().len(), 18);
    assert!(!config_home.join("snip/themes/dry-run.toml").exists());

    theme_command(
        &config_home,
        &[
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "syntax",
            "--syntax",
            "GruvboxDark",
        ],
    )
    .assert()
    .success();
    assert!(
        fs::read_to_string(config_home.join("snip/themes/syntax.toml"))
            .unwrap()
            .contains("theme = \"GruvboxDark\"")
    );
    theme_command(
        &config_home,
        &[
            "theme",
            "import",
            scheme.to_str().unwrap(),
            "--as",
            "bad-syntax",
            "--syntax",
            "NotAThing",
        ],
    )
    .assert()
    .failure();
    assert!(!config_home.join("snip/themes/bad-syntax.toml").exists());

    let invalid = temporary.path().join("invalid.yaml");
    fs::write(&invalid, source.replace("base0A:", "base0a:")).unwrap();
    let output = theme_command(
        &config_home,
        &[
            "theme",
            "import",
            invalid.to_str().unwrap(),
            "--as",
            "invalid",
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let error: Value = serde_json::from_str(&stderr).unwrap();
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains(invalid.to_str().unwrap()) && message.contains("base0A"));
    assert!(!config_home.join("snip/themes/invalid.toml").exists());

    theme_command(&config_home, &["theme", "import", "-"])
        .write_stdin(source)
        .assert()
        .failure();
    theme_command(
        &config_home,
        &["theme", "import", "-", "--as", "stdin-theme"],
    )
    .write_stdin(source)
    .assert()
    .success();
}

#[test]
fn cli_manages_snippet_fragments_folders_tags_and_trash() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Manage.sniplib");
    Command::cargo_bin("snip")
        .unwrap()
        .args(["init", library.to_str().unwrap()])
        .assert()
        .success();

    let content = temporary.path().join("content.sh");
    let note = temporary.path().join("note.md");
    let readme = temporary.path().join("README.md");
    let second = temporary.path().join("second.md");
    fs::write(&content, "echo original\n").unwrap();
    fs::write(&note, "# First note\n").unwrap();
    fs::write(&readme, "# Overview\n").unwrap();
    fs::write(&second, "# Second fragment\n").unwrap();

    let created = json(
        &library,
        &[
            "create",
            "--title",
            "Manage me",
            "--folder",
            "Work/CLI",
            "--tag",
            "old",
            "--tag",
            "keep",
            "--language",
            "bash",
            "--content-file",
            content.to_str().unwrap(),
            "--note-file",
            note.to_str().unwrap(),
            "--readme-file",
            readme.to_str().unwrap(),
            "--pin",
        ],
    );
    let id = snippet_id(&created);
    assert_eq!(created["snippet"]["pinned"], true);

    let edited = json(
        &library,
        &[
            "edit",
            &id,
            "--title",
            "Managed",
            "--folder",
            "Work/CLI/Updated",
            "--tag",
            "fresh",
            "--unpin",
            "--content-file",
            content.to_str().unwrap(),
        ],
    );
    assert_eq!(edited["snippet"]["title"], "Managed");
    assert_eq!(edited["snippet"]["pinned"], false);

    let with_second = json(
        &library,
        &[
            "fragment",
            "add",
            &id,
            "--title",
            "Second",
            "--language",
            "markdown",
            "--content-file",
            second.to_str().unwrap(),
            "--note-file",
            note.to_str().unwrap(),
        ],
    );
    assert_eq!(
        with_second["snippet"]["loaded_fragments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    json(
        &library,
        &[
            "fragment",
            "edit",
            &id,
            "2",
            "--title",
            "Second edited",
            "--language",
            "text",
            "--clear-note",
        ],
    );
    json(
        &library,
        &["fragment", "reorder", &id, "2", "--position", "1"],
    );
    let reordered = json(&library, &["show", &id]);
    assert_eq!(reordered["loaded_fragments"][0]["title"], "Second edited");
    json(&library, &["fragment", "remove", &id, "2"]);
    assert_eq!(
        json(&library, &["show", &id])["loaded_fragments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    json(&library, &["folder", "create", "Temporary"]);
    json(
        &library,
        &["folder", "move", "Temporary", "Archive/Temporary"],
    );
    json(&library, &["folder", "rename", "Archive/Temporary", "Done"]);
    json(&library, &["folder", "delete", "Archive/Done"]);
    assert!(
        json(&library, &["folder", "list"])
            .as_array()
            .unwrap()
            .iter()
            .all(|folder| folder != "Archive/Done")
    );

    json(&library, &["tag", "rename", "fresh", "release"]);
    assert!(json(&library, &["list"]).to_string().contains("release"));
    json(&library, &["tag", "delete", "release"]);
    assert!(
        !json(&library, &["show", &id])
            .to_string()
            .contains("release")
    );

    let preview = json(&library, &["organize", "--dry-run"]);
    assert!(preview.is_array());
    json(&library, &["doctor"]);

    let deleted = json(&library, &["delete", &id]);
    let entry_id = deleted["entry_id"].as_str().unwrap().to_owned();
    assert_eq!(json(&library, &["trash"]).as_array().unwrap().len(), 1);
    json(&library, &["restore", &entry_id]);
    assert_eq!(json(&library, &["list"]).as_array().unwrap().len(), 1);
    let deleted_again = json(&library, &["delete", &id]);
    let second_entry_id = deleted_again["entry_id"].as_str().unwrap().to_owned();
    command(&library, &["purge", &second_entry_id])
        .assert()
        .code(2)
        .stderr(predicates::str::contains("--yes"));
    json(&library, &["purge", &second_entry_id, "--yes"]);
    assert!(json(&library, &["trash"]).as_array().unwrap().is_empty());
}

#[test]
fn cli_reports_selector_ambiguity_and_jsonl_records() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Selectors.sniplib");
    Command::cargo_bin("snip")
        .unwrap()
        .args(["init", library.to_str().unwrap()])
        .assert()
        .success();
    for folder in ["One", "Two"] {
        command(
            &library,
            &["create", "--title", "Duplicate", "--folder", folder],
        )
        .assert()
        .success();
    }

    let summaries = json(&library, &["list"]);
    let mut selectors = summaries
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let folder = row["folder"].as_str().unwrap();
            let package = Path::new(row["path"].as_str().unwrap())
                .file_name()
                .unwrap()
                .to_str()
                .unwrap();
            format!("{folder}/{package}")
        })
        .collect::<Vec<_>>();
    selectors.sort();

    let human = Command::cargo_bin("snip")
        .unwrap()
        .arg("--library")
        .arg(&library)
        .args(["show", "Duplicate"])
        .output()
        .unwrap();
    assert_eq!(human.status.code(), Some(3));
    let stderr = String::from_utf8(human.stderr).unwrap();
    assert!(stderr.contains("ambiguous"));
    for selector in &selectors {
        assert!(stderr.contains(selector), "{stderr}");
    }
    assert!(stderr.contains("(folder: One)"), "{stderr}");
    assert!(stderr.contains("(folder: Two)"), "{stderr}");

    let machine = command(&library, &["show", "Duplicate"]).output().unwrap();
    assert_eq!(machine.status.code(), Some(3));
    let error: Value = serde_json::from_slice(&machine.stderr).unwrap();
    assert_eq!(error["error"]["code"], "not_found");
    let hint = error["error"]["hint"].as_str().unwrap();
    for selector in &selectors {
        assert!(hint.contains(selector), "{hint}");
    }
    assert!(
        hint.find(&selectors[0]) < hint.find(&selectors[1]),
        "{hint}"
    );

    let output = Command::cargo_bin("snip")
        .unwrap()
        .args([
            "--library",
            library.to_str().unwrap(),
            "--output",
            "jsonl",
            "list",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 2);

    let by_folder = json(&library, &["show", "Two/Duplicate"]);
    assert_eq!(by_folder["folder"], "Two");
    let missing = command(&library, &["show", "Three/Duplicate"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(3));
}

#[test]
fn human_mutation_output_names_the_action() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Actions.sniplib");
    Command::cargo_bin("snip")
        .unwrap()
        .args(["init", library.to_str().unwrap()])
        .assert()
        .success();
    let human = |arguments: &[&str]| {
        let output = Command::cargo_bin("snip")
            .unwrap()
            .arg("--library")
            .arg(&library)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    assert!(human(&["create", "--title", "Action"]).starts_with("created: "));
    assert!(human(&["edit", "Action", "--tag", "x"]).starts_with("updated: "));
    let deleted = json(&library, &["delete", "Action"]);
    let entry_id = deleted["entry_id"].as_str().unwrap();
    assert!(human(&["restore", entry_id]).starts_with("restored: "));
}

#[test]
fn list_sort_and_open_share_the_tui_vocabulary() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Sort.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);

    for title in ["Charlie", "Alpha", "Bravo"] {
        json(
            &library,
            &["create", "--title", title, "--language", "text"],
        );
    }
    // Pinning must win over every sort mode, exactly as the TUI list does.
    json(&library, &["edit", "Charlie", "--pin"]);

    let titles = |mode: &str| -> Vec<String> {
        let value = json(&library, &["list", "--sort", mode]);
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles("title"), ["Charlie", "Alpha", "Bravo"]);
    assert_eq!(titles("created")[0], "Charlie");
    assert_eq!(titles("modified")[0], "Charlie");

    let rejected = command(&library, &["list", "--sort", "nonsense"])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let removed = command(&library, &["list", "--sort", "manual"])
        .output()
        .unwrap();
    assert!(!removed.status.success());

    // `snip open` is the CLI counterpart of the TUI's `v` key: same target flags as
    // `snip path`, but the resolved path is handed to an application.
    let expected = command(&library, &["path", "Alpha"]).output().unwrap();
    let expected = String::from_utf8_lossy(&expected.stdout).trim().to_owned();
    let opened = json(&library, &["open", "Alpha", "--app", "true"]);
    assert_eq!(opened["opened"].as_str().unwrap(), expected);
    assert_eq!(opened["app"].as_str().unwrap(), "true");

    let missing_app = command(&library, &["open", "Alpha", "--app", "snip-no-such-binary"])
        .output()
        .unwrap();
    assert!(!missing_app.status.success());
}

#[test]
fn inline_content_flags_match_their_file_counterparts() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Inline.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);

    // Content, notes, and READMEs can be passed inline instead of through a file,
    // which is what an agent driving the CLI reaches for first.
    let created = json(
        &library,
        &[
            "create",
            "--title",
            "Inline",
            "--language",
            "bash",
            "--content",
            "echo 'hi $USER'\nexit 0\n",
            "--note",
            "# Note\nBody",
            "--readme",
            "# Readme",
        ],
    );
    let fragment = &created["snippet"]["loaded_fragments"][0];
    assert_eq!(
        fragment["content"].as_str().unwrap(),
        "echo 'hi $USER'\nexit 0\n"
    );
    assert_eq!(fragment["note_content"].as_str().unwrap(), "# Note\nBody");
    assert_eq!(created["snippet"]["readme"].as_str().unwrap(), "# Readme");

    let hash = created["snippet"]["fingerprint"].as_str().unwrap();
    let edited = json(
        &library,
        &[
            "edit",
            "Inline",
            "--content",
            "echo bye\n",
            "--if-hash",
            hash,
        ],
    );
    assert_eq!(
        edited["snippet"]["loaded_fragments"][0]["content"]
            .as_str()
            .unwrap(),
        "echo bye\n"
    );

    let added = json(
        &library,
        &[
            "fragment",
            "add",
            "Inline",
            "--title",
            "Second",
            "--language",
            "python",
            "--content",
            "print(1)\n",
            "--note",
            "second note",
        ],
    );
    assert_eq!(
        added["snippet"]["loaded_fragments"][1]["content"]
            .as_str()
            .unwrap(),
        "print(1)\n"
    );

    // Inline and file forms are mutually exclusive rather than silently picking one.
    let both = command(
        &library,
        &[
            "create",
            "--title",
            "Both",
            "--content",
            "x",
            "--content-file",
            "-",
        ],
    )
    .output()
    .unwrap();
    assert!(!both.status.success());
}

#[test]
fn folder_filters_include_subfolders_unless_opted_out() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Folders.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);

    json(
        &library,
        &["create", "--title", "Root", "--content", "needle root"],
    );
    json(
        &library,
        &[
            "create",
            "--title",
            "Top",
            "--folder",
            "Code",
            "--content",
            "needle top",
        ],
    );
    json(
        &library,
        &[
            "create",
            "--title",
            "Deep",
            "--folder",
            "Code/Rust",
            "--content",
            "needle deep",
        ],
    );

    let titles = |arguments: &[&str]| -> Vec<String> {
        let mut rows = json(&library, arguments)
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        rows.sort();
        rows.dedup();
        rows
    };

    // A folder means the folder and everything under it, matching the TUI sidebar.
    assert_eq!(titles(&["list", "--folder", "Code"]), ["Deep", "Top"]);
    assert_eq!(
        titles(&["search", "needle", "--folder", "Code"]),
        ["Deep", "Top"]
    );
    assert_eq!(
        titles(&["list", "--folder", "code"]),
        ["Deep", "Top"],
        "case-insensitive"
    );

    assert_eq!(
        titles(&["list", "--folder", "Code", "--no-subfolders"]),
        ["Top"]
    );
    assert_eq!(
        titles(&["search", "needle", "--folder", "Code", "--no-subfolders"]),
        ["Top"]
    );

    // An empty folder is the library root, and must not swallow the whole library.
    assert_eq!(titles(&["list", "--folder", ""]), ["Root"]);

    // A partial path component is not a parent: "Cod" must not match "Code".
    assert!(titles(&["list", "--folder", "Cod"]).is_empty());

    // --no-subfolders is meaningless on its own.
    assert!(
        !command(&library, &["list", "--no-subfolders"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn external_editing_refuses_to_run_without_a_terminal() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Editor.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);
    json(&library, &["create", "--title", "Solo", "--content", "x"]);

    // assert_cmd runs without a TTY, so every external-editor path must fail fast
    // with usage guidance instead of blocking on an editor that can never appear.
    for arguments in [
        vec!["edit", "Solo"],
        vec!["edit", "Solo", "--metadata-editor"],
        vec!["edit", "Solo", "--readme-editor"],
        vec!["edit", "Solo", "--note-editor"],
    ] {
        let output = command(&library, &arguments)
            .env("EDITOR", "true")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "expected a usage error from: snip {}",
            arguments.join(" ")
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            format!("{stderr}{stdout}").contains("requires an interactive terminal"),
            "unhelpful message: {stderr}{stdout}"
        );
    }
}

#[test]
fn search_supports_regex_context_fields_and_limits() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Search.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);
    json(
        &library,
        &[
            "create",
            "--title",
            "Deploy script",
            "--folder",
            "Ops",
            "--tag",
            "deploy",
            "--language",
            "bash",
            "--content",
            "set -euo pipefail\n# roll out\nkubectl apply -f deploy.yaml\nkubectl rollout status deploy/api\necho done\n",
        ],
    );
    json(
        &library,
        &[
            "create",
            "--title",
            "Rollback",
            "--folder",
            "Ops/K8s",
            "--tag",
            "deploy",
            "--language",
            "bash",
            "--content",
            "kubectl rollout undo deploy/api\n",
        ],
    );

    let rows = |arguments: &[&str]| -> Vec<Value> {
        json(&library, arguments).as_array().unwrap().clone()
    };

    // --regex turns the query into a pattern, so alternation no longer needs rg.
    let matches = rows(&["search", "kubectl (apply|rollout)", "--regex"]);
    assert_eq!(matches.len(), 3);
    assert!(matches.iter().all(|row| row["field"] == "content"));
    // Regex is case-insensitive by default; (?-i) opts out without another flag.
    assert_eq!(rows(&["search", "KUBECTL", "--regex"]).len(), 3);
    assert!(rows(&["search", "(?-i)KUBECTL", "--regex"]).is_empty());
    let invalid = command(&library, &["search", "kubectl (", "--regex"])
        .output()
        .unwrap();
    assert_eq!(
        invalid.status.code(),
        Some(2),
        "an unparsable regex is a usage error"
    );

    // --context carries the surrounding lines so a match can be judged in place.
    let contextual = rows(&["search", "rollout status", "--context", "2"]);
    let hit = &contextual[0];
    assert_eq!(hit["line"], 4);
    assert_eq!(
        hit["context_before"].as_array().unwrap().len(),
        2,
        "two lines before the match"
    );
    assert_eq!(
        hit["context_after"].as_array().unwrap()[0]
            .as_str()
            .unwrap(),
        "echo done"
    );
    // Without --context the arrays are absent rather than empty noise.
    let plain = rows(&["search", "rollout status"]);
    assert!(plain[0].get("context_before").is_none());

    // --field narrows the search domain, and every row says where it matched.
    let fields = |arguments: &[&str]| -> Vec<String> {
        rows(arguments)
            .iter()
            .map(|row| row["field"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(fields(&["search", "deploy"]).contains(&"content".to_owned()));
    assert_eq!(
        fields(&["search", "deploy", "--field", "tag"]),
        ["tag", "tag"]
    );
    let narrowed = fields(&["search", "deploy", "--field", "title", "--field", "tag"]);
    assert!(
        narrowed
            .iter()
            .all(|field| field == "title" || field == "tag")
    );

    // --limit keeps the top-scoring rows so a broad query cannot flood the caller.
    assert_eq!(rows(&["search", "deploy", "--limit", "2"]).len(), 2);

    // The fingerprint rides along, so a metadata edit needs no separate read.
    let found = &rows(&["search", "Rollback", "--field", "title", "--limit", "1"])[0];
    let id = found["snippet_id"].as_str().unwrap();
    let hash = found["fingerprint"].as_str().unwrap();
    let edited = json(&library, &["edit", id, "--tag", "k8s", "--if-hash", hash]);
    assert_eq!(edited["snippet"]["tags"][0], "k8s");
    // ...and the same hash is now stale, so the guard still does its job.
    let stale = command(
        &library,
        &["edit", id, "--title", "Nope", "--if-hash", hash],
    )
    .output()
    .unwrap();
    assert_eq!(stale.status.code(), Some(4));
}

#[test]
fn if_hash_accepts_a_prefix_of_at_least_sixteen_characters() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Prefix.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);
    let created = json(
        &library,
        &["create", "--title", "Prefix", "--content", "one\n"],
    );
    let id = snippet_id(&created);
    let full = created["snippet"]["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();

    let edit = |hash: &str, title: &str| {
        command(
            &library,
            &["edit", &id, "--title", title, "--if-hash", hash],
        )
        .output()
        .unwrap()
    };

    // Too short or not hex is a usage error, before anything is compared.
    assert_eq!(edit(&full[..15], "A").status.code(), Some(2));
    assert_eq!(edit("zzzzzzzzzzzzzzzz", "A").status.code(), Some(2));
    // A stale 16-character prefix is a conflict.
    let stale = if full.starts_with('0') { "1" } else { "0" };
    let wrong = format!("{stale}{}", &full[1..16]);
    assert_eq!(edit(&wrong, "A").status.code(), Some(4));
    // The matching prefix works, and so does the full value afterwards.
    let ok = edit(&full[..16], "Second");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let updated: Value = serde_json::from_slice(&ok.stdout).unwrap();
    let new_full = updated["snippet"]["fingerprint"].as_str().unwrap();
    assert!(edit(new_full, "Third").status.success());
}

#[test]
fn cold_and_warm_cache_cli_outputs_are_byte_identical() {
    let temporary = tempfile::tempdir().unwrap();
    let library = temporary.path().join("Parity.sniplib");
    json(&library, &["init", library.to_str().unwrap()]);

    let created = json(
        &library,
        &[
            "create",
            "--title",
            "Docker Compose",
            "--folder",
            "Ops/Container",
            "--tag",
            "docker",
            "--tag",
            "ops",
            "--language",
            "yaml",
            "--content",
            "services:\n  web:\n    image: nginx\n",
            "--readme",
            "# Docker\n",
            "--pin",
        ],
    );
    let first_id = snippet_id(&created);
    json(
        &library,
        &[
            "fragment",
            "add",
            &first_id,
            "--title",
            "Healthcheck",
            "--language",
            "bash",
            "--content",
            "curl -sf localhost\n",
        ],
    );
    json(
        &library,
        &[
            "create",
            "--title",
            "Alpha Helper",
            "--folder",
            "Dev/Rust",
            "--tag",
            "rust",
            "--language",
            "rust",
            "--content",
            "fn alpha() {}\n",
        ],
    );
    json(
        &library,
        &[
            "create",
            "--title",
            "Übersicht Note",
            "--tag",
            "ops",
            "--language",
            "text",
            "--content",
            "nginx helper café\n",
        ],
    );

    let cache_file = library.join(".snip/cache/catalog.v1.bin");
    let run_raw = |mode: Option<&str>, args: &[&str]| -> Vec<u8> {
        let mut cmd = Command::cargo_bin("snip").unwrap();
        cmd.arg("--library").arg(&library);
        if let Some(mode) = mode {
            cmd.args(["--output", mode]);
        }
        let out = cmd.args(args).output().unwrap();
        assert!(
            out.status.success(),
            "snip {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    // Capture citation from initial listing.
    let list_rows = json(&library, &["list", "--brief"]);
    let first_cit = list_rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == first_id)
        .unwrap()["citation"]
        .as_str()
        .unwrap()
        .to_owned();
    let cited_frag = format!("{first_cit}#2");

    let cases: Vec<(Option<&str>, Vec<&str>)> = vec![
        (None, vec!["info"]),
        (Some("json"), vec!["info"]),
        (None, vec!["list"]),
        (Some("json"), vec!["list"]),
        (Some("json"), vec!["list", "--brief"]),
        (Some("json"), vec!["list", "--sort", "title"]),
        (Some("json"), vec!["list", "--sort", "created"]),
        (Some("json"), vec!["list", "--sort", "modified"]),
        (
            Some("json"),
            vec!["list", "--folder", "Ops", "--tag", "ops"],
        ),
        (None, vec!["search", "nginx", "--brief"]),
        (Some("json"), vec!["search", "nginx", "--brief"]),
        (
            Some("json"),
            vec!["search", "nginx", "--brief", "--limit", "1"],
        ),
        (None, vec!["show", &cited_frag]),
        (Some("json"), vec!["show", &cited_frag]),
        (Some("json"), vec!["show", &cited_frag, "--outline"]),
        (None, vec!["cat", &cited_frag]),
        (None, vec!["path", &cited_frag]),
    ];

    for (mode, args) in &cases {
        let _ = fs::remove_file(&cache_file);
        let cold = run_raw(*mode, args);
        std::thread::sleep(std::time::Duration::from_millis(15));
        assert!(cache_file.is_file());
        let warm = run_raw(*mode, args);
        assert_eq!(
            warm, cold,
            "warm output differed from cold output for mode={mode:?} args={args:?}"
        );
    }
}
