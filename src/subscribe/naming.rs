//! Default titles and language for a newly subscribed file.

use serde::Serialize;

use super::source::{FileSource, Origin, percent_decode, printable, ref_len};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Names {
    /// The file name, so the managed file becomes `001-<file name>`.
    pub fragment_title: String,
    pub snippet_title: String,
    /// A language as snippets store it, or `text`.
    pub language: String,
}

pub fn suggest_names(source: &FileSource, content: &str) -> Names {
    let location = Location::of(source);
    let file = location.file;
    let lower = file.to_ascii_lowercase();
    let stem = match file.rsplit_once('.') {
        Some((stem, _)) if lower.ends_with(".md") && !stem.trim().is_empty() => stem,
        _ => &file,
    };
    let parent = || location.parent.clone().unwrap_or_else(|| stem.to_owned());
    let snippet_title = match lower.as_str() {
        "skill.md" => frontmatter_name(content).unwrap_or_else(parent),
        "readme.md" => parent(),
        _ => stem.to_owned(),
    };
    Names {
        snippet_title,
        language: language_for(&lower).to_owned(),
        fragment_title: file,
    }
}

struct Location {
    file: String,
    /// The directory the file is in. At the top of a repository or site that is
    /// the repository or host name. A gist has none.
    parent: Option<String>,
}

impl Location {
    fn of(source: &FileSource) -> Self {
        match &source.origin {
            Origin::GitHub { repo, rest, .. } => {
                let segments: Vec<&str> = rest.split('/').collect();
                Self::in_directory(&segments[ref_len(&segments)..], repo)
            }
            Origin::Gist { file, .. } => Self {
                file: segment_name(file),
                parent: None,
            },
            Origin::Web => {
                let url = source.url.strip_prefix("https://").unwrap_or(&source.url);
                let path = url.split(['?', '#']).next().unwrap_or_default();
                let mut segments = path.split('/').filter(|segment| !segment.is_empty());
                let host = segments.next().unwrap_or("untitled");
                Self::in_directory(&segments.collect::<Vec<_>>(), host)
            }
        }
    }

    fn in_directory(path: &[&str], root: &str) -> Self {
        match path {
            [] => Self {
                file: segment_name(root),
                parent: None,
            },
            [file] => Self {
                file: segment_name(file),
                parent: Some(root.to_owned()),
            },
            [.., parent, file] => Self {
                file: segment_name(file),
                parent: Some(segment_name(parent)),
            },
        }
    }
}

/// Decode one path segment. An encoded slash stays encoded, so that the result
/// is still a single name.
fn segment_name(segment: &str) -> String {
    let decoded = percent_decode(segment);
    let name = if decoded.trim().is_empty() || decoded.contains(['/', '\\']) {
        segment
    } else {
        decoded.trim()
    };
    printable(name)
}

/// The top-level `name` of a YAML front matter block, when it is a plain or
/// quoted one-line string.
fn frontmatter_name(content: &str) -> Option<String> {
    let mut lines = content.trim_start_matches('\u{feff}').lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut found = None;
    for line in lines {
        if matches!(line.trim_end(), "---" | "...") {
            return found;
        }
        if found.is_none()
            && let Some((key, value)) = line.split_once(':')
            && key.trim_end() == "name"
        {
            found = yaml_scalar(value);
        }
    }
    // Never closed, so it was not front matter.
    None
}

fn yaml_scalar(value: &str) -> Option<String> {
    let value = value.trim();
    let text = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        // Block scalars, collections, anchors, and the like.
        '|' | '>' | '[' | '{' | '&' | '*' | '!' | '#' => return None,
        _ => value.split(" #").next()?,
    };
    let text = printable(text.trim());
    (!text.is_empty()).then_some(text)
}

fn language_for(lower_name: &str) -> &'static str {
    let key = match lower_name {
        "dockerfile" | "containerfile" => "dockerfile",
        "makefile" | "gnumakefile" => "makefile",
        "cmakelists.txt" => "cmake",
        ".bashrc" | ".bash_profile" | ".bash_aliases" => "bash",
        ".zshrc" | ".zshenv" | ".zprofile" => "zsh",
        ".profile" => "shell",
        name if name.starts_with("dockerfile.") => "dockerfile",
        name => match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("mjs" | "cjs") => "javascript",
            Some("mts" | "cts") => "typescript",
            Some("jsonc") => "json",
            Some("h") => "c",
            Some("cc" | "hpp" | "hh" | "hxx") => "cpp",
            Some("mk") => "makefile",
            Some("bash") => "bash",
            Some("sh") => "shell",
            Some(extension) => extension,
            None => "text",
        },
    };
    crate::language::info(key)
        .and_then(|info| info.aliases.first().copied())
        .unwrap_or("text")
}

#[cfg(test)]
mod tests {
    use super::super::source::{Target, parse};
    use super::*;

    fn names(url: &str, content: &str) -> (String, String, String) {
        let Target::File(source) = parse(url).unwrap().target else {
            panic!("{url} is not a file");
        };
        let names = suggest_names(&source, content);
        (names.fragment_title, names.snippet_title, names.language)
    }

    fn check(url: &str, content: &str, expected: (&str, &str, &str)) {
        let (fragment, snippet, language) = names(url, content);
        assert_eq!(
            (fragment.as_str(), snippet.as_str(), language.as_str()),
            expected,
            "{url}"
        );
    }

    const SKILL: &str = "https://github.com/o/r/blob/main/skills/audit/SKILL.md";

    #[test]
    fn skill_uses_its_front_matter_name() {
        for (content, title) in [
            ("---\nname: ui-slop-audit\n---\n# x\n", "ui-slop-audit"),
            (
                "---\r\ndescription: a: b\r\nname: \"Quoted # name\"\r\n---\r\n",
                "Quoted # name",
            ),
            ("---\nname: 'single'  # note\n---\n", "single"),
            ("\u{feff}---\nname: plain # note\n...\n", "plain"),
        ] {
            check(SKILL, content, ("SKILL.md", title, "markdown"));
        }
    }

    #[test]
    fn skill_without_a_usable_name_uses_its_directory() {
        for content in [
            "# no front matter\nname: x\n",
            "---\ndescription: x\n---\nname: x\n",
            "---\nname: never closed\n",
            "---\nname:\n---\n",
            "---\nname: |\n  block\n---\n",
            "---\nmeta:\n  name: nested\n---\n",
            "",
        ] {
            check(SKILL, content, ("SKILL.md", "audit", "markdown"));
        }
    }

    #[test]
    fn readme_uses_its_directory_repository_or_host() {
        for (url, title) in [
            ("https://github.com/o/r/blob/main/a/b%20c/README.md", "b c"),
            ("https://github.com/o/r/blob/main/README.md", "r"),
            ("https://github.com/o/r/blob/refs/heads/main/README.md", "r"),
            ("https://example.com/docs/README.md?v=1", "docs"),
            ("https://example.com/README.md", "example.com"),
            (
                "https://gist.githubusercontent.com/u/5b0e0062eb8e9654adad/raw/README.md",
                "README",
            ),
        ] {
            check(
                url,
                "---\nname: ignored\n---\n",
                ("README.md", title, "markdown"),
            );
        }
    }

    #[test]
    fn other_files_use_their_name() {
        for (url, expected) in [
            ("a/guide.v2.md", ("guide.v2.md", "guide.v2", "markdown")),
            ("a/run.py", ("run.py", "run.py", "python")),
            ("a/Dockerfile", ("Dockerfile", "Dockerfile", "dockerfile")),
            ("a/x.mjs", ("x.mjs", "x.mjs", "javascript")),
            ("a/x.SH", ("x.SH", "x.SH", "shell")),
            ("a/.zshrc", (".zshrc", ".zshrc", "zsh")),
            ("a/notes.txt", ("notes.txt", "notes.txt", "text")),
            ("a/x.unknown", ("x.unknown", "x.unknown", "text")),
            ("LICENSE", ("LICENSE", "LICENSE", "text")),
            ("a/b%2Fc.py", ("b%2Fc.py", "b%2Fc.py", "python")),
            ("a/.md", (".md", ".md", "markdown")),
        ] {
            check(&format!("https://example.com/{url}"), "", expected);
        }
        check(
            "https://example.com",
            "",
            ("example.com", "example.com", "text"),
        );
    }
}
