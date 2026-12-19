//! Turns a pasted URL into a canonical source. Pure and offline.

use serde::Serialize;

use crate::error::{Result, SnipError};

const SUPPORTED_HINT: &str =
    "use an https:// link to a text file, such as a GitHub file page or a raw URL";
/// Query parameters that carry a credential. The URL is committed to the
/// library, so none of these may be stored.
const CREDENTIAL_PARAMETERS: &[&str] =
    &["token", "access_token", "private_token", "x-amz-signature"];

/// Something [`parse`] changed about the URL that the user should hear about.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Notice {
    /// The link named one fixed revision, which could never change. The source
    /// follows the latest version instead.
    PinnedRevisionRemoved { revision: String },
    /// A short-lived access token was dropped from a GitHub raw link.
    TokenRemoved,
}

impl Notice {
    pub fn message(&self) -> String {
        match self {
            Self::PinnedRevisionRemoved { revision } => {
                let short = revision.get(..7).unwrap_or(revision);
                format!("the link was pinned to revision {short}; following the latest version")
            }
            Self::TokenRemoved => "removed the access token from the link".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedSource {
    pub target: Target,
    pub notices: Vec<Notice>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Target {
    /// One known file, ready to fetch.
    File(FileSource),
    /// A gist whose file is not known until
    /// [`Fetcher::list_gist`](super::Fetcher::list_gist) has listed it.
    Gist(GistPage),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileSource {
    /// What the manifest records. Parsing it again gives an equal source and no
    /// notices.
    pub url: String,
    pub fetch_url: String,
    /// Where it comes from, such as `o/r`, `gist owner`, or a host.
    pub place: String,
    /// The file there, such as `skills/x/SKILL.md`. Empty for a bare host.
    pub path: String,
    /// The page to open for a person.
    pub browser_url: String,
    pub origin: Origin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Origin {
    /// `rest` is `<ref>/<path>` exactly as it appeared in the URL. The two are
    /// not separated because a branch name may itself contain `/`.
    GitHub {
        owner: String,
        repo: String,
        rest: String,
    },
    /// `file` is percent-encoded, as in the URL.
    Gist {
        owner: String,
        id: String,
        file: String,
    },
    Web,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GistPage {
    /// Absent for the short `gist.github.com/<id>` form.
    pub owner: Option<String>,
    pub id: String,
    pub place: String,
    pub browser_url: String,
}

/// A place and a path as one plain string.
pub fn joined_source(place: &str, path: &str) -> String {
    if path.is_empty() {
        place.to_owned()
    } else {
        format!("{place}  {path}")
    }
}

/// Resolve what the user typed, or a URL read back from a manifest.
pub fn parse(input: &str) -> Result<ParsedSource> {
    let input = input.trim();
    if input.is_empty() {
        return Err(SnipError::usage("the URL is empty").with_hint(SUPPORTED_HINT));
    }
    if input
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return Err(
            SnipError::usage("the URL contains a space, backslash, or control character")
                .with_hint("percent-encode it, for example %20 for a space"),
        );
    }
    let url = Url::split(&with_https(input)?)?;
    match url.authority.as_str() {
        "github.com" | "www.github.com" => {
            let segments = url.segments();
            if let [owner, repo, "blob" | "raw", rest @ ..] = segments.as_slice() {
                return github(owner, repo, rest, &url);
            }
        }
        "raw.githubusercontent.com" => {
            if let [owner, repo, rest @ ..] = url.segments().as_slice() {
                return github(owner, repo, rest, &url);
            }
            return Err(not_a_file());
        }
        "gist.github.com" | "gist.githubusercontent.com" => return gist(&url),
        _ => {}
    }
    web(&url)
}

/// Apply the scheme rules, returning the URL with a lowercase `https://`.
fn with_https(input: &str) -> Result<String> {
    let lower = input.to_ascii_lowercase();
    if lower.starts_with("file:") {
        return Err(
            SnipError::usage("file: URLs cannot be subscribed to").with_hint(
                "a subscription follows a remote file; use snip new to import a local one",
            ),
        );
    }
    let is_scheme = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
    };
    match input.split_once("://") {
        Some((scheme, rest)) if is_scheme(scheme) => match scheme.to_ascii_lowercase().as_str() {
            "https" => Ok(format!("https://{rest}")),
            "http" => Err(SnipError::usage("http:// is not encrypted")
                .with_hint("use the https:// form of the link")),
            "ssh" | "git+ssh" => Err(git_address()),
            other => Err(
                SnipError::usage(format!("{other}:// URLs are not supported"))
                    .with_hint(SUPPORTED_HINT),
            ),
        },
        _ => {
            let host = lower.split(['/', '?', '#']).next().unwrap_or_default();
            if matches!(
                host,
                "github.com"
                    | "www.github.com"
                    | "gist.github.com"
                    | "raw.githubusercontent.com"
                    | "gist.githubusercontent.com"
            ) {
                Ok(format!("https://{input}"))
            } else if host
                .split_once('@')
                .is_some_and(|(_, host)| host.contains(':'))
            {
                Err(git_address())
            } else {
                Err(SnipError::usage("the URL has no https:// scheme").with_hint(SUPPORTED_HINT))
            }
        }
    }
}

fn git_address() -> SnipError {
    SnipError::usage("this is a Git address, not a link to a file")
        .with_hint("open the file on the website and copy its https:// link")
}

fn not_a_file() -> SnipError {
    SnipError::usage("the GitHub link does not name a file")
        .with_hint("open the file on GitHub and copy the link from the address bar")
}

struct Url {
    /// Lowercase host, with the port when there is one.
    authority: String,
    /// Starts with `/`, or is empty.
    path: String,
    query: Option<String>,
}

impl Url {
    fn split(url: &str) -> Result<Self> {
        let rest = url.strip_prefix("https://").unwrap_or(url);
        // The fragment is never sent to a server, so it cannot affect content.
        let rest = rest.split('#').next().unwrap_or_default();
        let (rest, query) = match rest.split_once('?') {
            Some((rest, query)) => (rest, Some(query.to_owned())),
            None => (rest, None),
        };
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if authority.contains('@') {
            return Err(
                SnipError::usage("the URL contains a user name or password").with_hint(
                    "remove everything before the @; the URL is stored in the library as plain text",
                ),
            );
        }
        if authority.is_empty() || authority.starts_with(':') {
            return Err(SnipError::usage("the URL has no host").with_hint(SUPPORTED_HINT));
        }
        Ok(Self {
            authority: authority.to_lowercase(),
            path: path.to_owned(),
            query,
        })
    }

    fn segments(&self) -> Vec<&str> {
        self.path
            .strip_prefix('/')
            .map(|path| path.split('/').collect())
            .unwrap_or_default()
    }

    /// The first credential parameter in the query, by its canonical name.
    fn credential(&self) -> Option<&'static str> {
        self.query.as_deref()?.split(['&', ';']).find_map(|pair| {
            let name = percent_decode(pair.split('=').next().unwrap_or_default());
            CREDENTIAL_PARAMETERS
                .iter()
                .copied()
                .find(|known| name.eq_ignore_ascii_case(known))
        })
    }

    fn token_notice(&self) -> Option<Notice> {
        self.credential().map(|_| Notice::TokenRemoved)
    }
}

fn github(owner: &str, repo: &str, rest: &[&str], url: &Url) -> Result<ParsedSource> {
    if !is_name(owner) || !is_name(repo) || rest.len() <= ref_len(rest) || has_odd_segment(rest) {
        return Err(not_a_file());
    }
    let mut notices = Vec::new();
    let mut rest = rest.to_vec();
    if is_commit(rest[0]) {
        notices.push(Notice::PinnedRevisionRemoved {
            revision: rest[0].to_owned(),
        });
        rest[0] = "HEAD";
    }
    notices.extend(url.token_notice());
    let path = percent_decode(&rest[ref_len(&rest)..].join("/"));
    let rest = rest.join("/");
    let page = format!("https://github.com/{owner}/{repo}/blob/{rest}");
    Ok(ParsedSource {
        target: Target::File(FileSource {
            fetch_url: ascii_url(&format!(
                "https://raw.githubusercontent.com/{owner}/{repo}/{rest}"
            )),
            place: printable(&format!("{owner}/{repo}")),
            path: printable(&path),
            browser_url: page.clone(),
            url: page,
            origin: Origin::GitHub {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                rest,
            },
        }),
        notices,
    })
}

/// How many leading segments of `<rest>` are the ref, assuming a branch name
/// without `/`. Only used for display, naming, and as the first guess for
/// `gh api`; the raw URL never depends on it.
pub(super) fn ref_len(rest: &[&str]) -> usize {
    match rest {
        ["refs", "heads" | "tags", ..] => 3,
        _ => 1,
    }
}

fn gist(url: &Url) -> Result<ParsedSource> {
    let segments = url.segments();
    let segments = match segments.as_slice() {
        [head @ .., ""] => head,
        all => all,
    };
    let (owner, id, tail) = match segments {
        [owner, id, tail @ ..] if is_name(owner) && is_gist_id(id) => (Some(*owner), *id, tail),
        [id] if id.len() >= 20 && is_gist_id(id) => (None, *id, &[][..]),
        _ => {
            return Err(SnipError::usage("the link does not name a gist")
                .with_hint("use a link such as https://gist.github.com/<user>/<id>"));
        }
    };
    let (revision, file) = match tail {
        [] | ["raw"] => (None, None),
        [sha] | ["raw", sha] if is_commit(sha) => (Some(*sha), None),
        ["raw", sha, file] if is_commit(sha) => (Some(*sha), Some(*file)),
        ["raw", file] => (None, Some(*file)),
        _ => {
            return Err(SnipError::usage("the link does not name a gist file")
                .with_hint("use the gist's page, or the link behind its Raw button"));
        }
    };
    let mut notices = Vec::new();
    if let Some(revision) = revision {
        notices.push(Notice::PinnedRevisionRemoved {
            revision: revision.to_owned(),
        });
    }
    notices.extend(url.token_notice());
    let browser_url = match owner {
        Some(owner) => format!("https://gist.github.com/{owner}/{id}"),
        None => format!("https://gist.github.com/{id}"),
    };
    let target = match (owner, file) {
        (Some(owner), Some(file)) => {
            if has_odd_segment(&[file]) {
                return Err(SnipError::usage("the link does not name a gist file"));
            }
            let raw = format!("https://gist.githubusercontent.com/{owner}/{id}/raw/{file}");
            Target::File(FileSource {
                fetch_url: ascii_url(&raw),
                url: raw,
                place: printable(&format!("gist {owner}")),
                path: printable(&percent_decode(file)),
                browser_url,
                origin: Origin::Gist {
                    owner: owner.to_owned(),
                    id: id.to_owned(),
                    file: file.to_owned(),
                },
            })
        }
        _ => Target::Gist(GistPage {
            owner: owner.map(str::to_owned),
            id: id.to_owned(),
            place: format!("gist {}", owner.unwrap_or(id)),
            browser_url,
        }),
    };
    Ok(ParsedSource { target, notices })
}

fn web(url: &Url) -> Result<ParsedSource> {
    if let Some(name) = url.credential() {
        return Err(
            SnipError::usage(format!("the URL contains a credential ({name})")).with_hint(
                "the URL is stored in the library as plain text; use a link that works without one",
            ),
        );
    }
    let mut full = format!("https://{}{}", url.authority, url.path);
    if let Some(query) = &url.query {
        full.push('?');
        full.push_str(query);
    }
    let path = percent_decode(url.path.trim_matches('/'));
    Ok(ParsedSource {
        target: Target::File(FileSource {
            fetch_url: ascii_url(&full),
            place: printable(&url.authority),
            path: printable(&path),
            browser_url: full.clone(),
            url: full,
            origin: Origin::Web,
        }),
        notices: Vec::new(),
    })
}

/// Owner and repository names as GitHub allows them, and never a dot segment.
fn is_name(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn is_gist_id(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_commit(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Empty and dot segments: curl would collapse the latter, so the URL fetched
/// would differ from the one shown.
fn has_odd_segment(segments: &[&str]) -> bool {
    segments
        .iter()
        .any(|segment| matches!(percent_decode(segment).as_str(), "" | "." | ".."))
}

/// Percent-encode the non-ASCII part of a URL, so that the argument reaches
/// curl unchanged whatever the platform's argument encoding is.
fn ascii_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for byte in url.bytes() {
        if byte.is_ascii() {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decode `%XX`. Text that is malformed or not UTF-8 is returned as it was.
pub(super) fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let digit = |at: usize| {
                bytes
                    .get(at)
                    .and_then(|byte| char::from(*byte).to_digit(16))
            };
            let (Some(high), Some(low)) = (digit(index + 1), digit(index + 2)) else {
                return value.to_owned();
            };
            out.push((high * 16 + low) as u8);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_owned())
}

/// Replace control characters, which a percent-encoded URL can smuggle into
/// text that ends up on a terminal.
pub(super) fn printable(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const ID: &str = "5b0e0062eb8e9654adad7bb1d81cc75f";

    fn file(input: &str) -> (FileSource, Vec<Notice>) {
        let parsed = parse(input).unwrap();
        match parsed.target {
            Target::File(file) => (file, parsed.notices),
            Target::Gist(page) => panic!("{input} parsed as a gist page: {page:?}"),
        }
    }

    fn page(input: &str) -> (GistPage, Vec<Notice>) {
        let parsed = parse(input).unwrap();
        match parsed.target {
            Target::Gist(page) => (page, parsed.notices),
            Target::File(file) => panic!("{input} parsed as a file: {file:?}"),
        }
    }

    fn rejected(input: &str) -> (String, String) {
        let error = parse(input).expect_err(input);
        assert_eq!(error.kind, crate::error::ErrorKind::Usage);
        (error.message, error.hint.unwrap_or_default())
    }

    fn pinned() -> Notice {
        Notice::PinnedRevisionRemoved {
            revision: SHA.to_owned(),
        }
    }

    #[test]
    fn github_file_links_share_one_canonical_form() {
        for input in [
            "https://github.com/o/r/blob/main/skills/x/SKILL.md",
            "https://github.com/o/r/raw/main/skills/x/SKILL.md",
            "https://raw.githubusercontent.com/o/r/main/skills/x/SKILL.md",
            "github.com/o/r/blob/main/skills/x/SKILL.md",
            "raw.githubusercontent.com/o/r/main/skills/x/SKILL.md",
            "  HTTPS://WWW.GitHub.com/o/r/blob/main/skills/x/SKILL.md?plain=1#L3-L9 ",
        ] {
            let (source, notices) = file(input);
            assert_eq!(
                source,
                FileSource {
                    url: "https://github.com/o/r/blob/main/skills/x/SKILL.md".to_owned(),
                    fetch_url: "https://raw.githubusercontent.com/o/r/main/skills/x/SKILL.md"
                        .to_owned(),
                    place: "o/r".to_owned(),
                    path: "skills/x/SKILL.md".to_owned(),
                    browser_url: "https://github.com/o/r/blob/main/skills/x/SKILL.md".to_owned(),
                    origin: Origin::GitHub {
                        owner: "o".to_owned(),
                        repo: "r".to_owned(),
                        rest: "main/skills/x/SKILL.md".to_owned(),
                    },
                },
                "{input}"
            );
            assert!(notices.is_empty(), "{input}");
        }
    }

    #[test]
    fn github_ref_and_path_are_passed_through_verbatim() {
        let (source, _) = file("https://github.com/o/r/blob/feat/a%20b/d%C3%A9/日.md");
        assert_eq!(
            source.url,
            "https://github.com/o/r/blob/feat/a%20b/d%C3%A9/日.md"
        );
        assert_eq!(
            source.fetch_url,
            "https://raw.githubusercontent.com/o/r/feat/a%20b/d%C3%A9/%E6%97%A5.md"
        );
        assert_eq!(
            joined_source(&source.place, &source.path),
            "o/r  a b/dé/日.md"
        );

        let (source, _) = file("https://raw.githubusercontent.com/o/r/refs/heads/main/a/b.md");
        assert_eq!(
            source.fetch_url,
            "https://raw.githubusercontent.com/o/r/refs/heads/main/a/b.md"
        );
        assert_eq!(joined_source(&source.place, &source.path), "o/r  a/b.md");
    }

    #[test]
    fn github_commit_links_follow_head_instead() {
        for input in [
            format!("https://github.com/o/r/blob/{SHA}/a/b.md"),
            format!("https://raw.githubusercontent.com/o/r/{SHA}/a/b.md"),
        ] {
            let (source, notices) = file(&input);
            assert_eq!(source.url, "https://github.com/o/r/blob/HEAD/a/b.md");
            assert_eq!(
                source.fetch_url,
                "https://raw.githubusercontent.com/o/r/HEAD/a/b.md"
            );
            assert_eq!(notices, [pinned()]);
        }
        assert!(pinned().message().contains("0123456;"));
        let (_, notices) = file("https://github.com/o/r/blob/0123456/a.md");
        assert!(notices.is_empty(), "a short hash may be a branch name");
    }

    #[test]
    fn github_tokens_are_removed_with_a_notice() {
        let (source, notices) =
            file("https://raw.githubusercontent.com/o/r/main/a.md?token=SECRET");
        assert_eq!(source.url, "https://github.com/o/r/blob/main/a.md");
        assert!(!format!("{source:?}").contains("SECRET"));
        assert_eq!(notices, [Notice::TokenRemoved]);

        let (_, notices) = file(&format!(
            "https://raw.githubusercontent.com/o/r/{SHA}/a.md?token=SECRET"
        ));
        assert_eq!(notices, [pinned(), Notice::TokenRemoved]);
    }

    #[test]
    fn github_links_without_a_file_are_rejected() {
        for input in [
            "https://github.com/o/r/blob/main",
            "https://github.com/o/r/blob/main/",
            "https://github.com/o/r/blob/refs/heads/main",
            "https://github.com/o/r/blob/main/../../x",
            "https://github.com/o/r/blob/main/%2e%2e/x",
            "https://github.com/o/r%2Fx/blob/main/a.md",
            "https://raw.githubusercontent.com/o/r",
            "https://raw.githubusercontent.com/o",
        ] {
            let (message, hint) = rejected(input);
            assert!(message.contains("does not name a file"), "{input}");
            assert!(hint.contains("copy the link"), "{input}");
        }
    }

    #[test]
    fn gist_pages_wait_for_a_listing() {
        for input in [
            format!("https://gist.github.com/u/{ID}"),
            format!("gist.github.com/u/{ID}/#file-a-md"),
            format!("https://gist.githubusercontent.com/u/{ID}/raw"),
        ] {
            let (gist, notices) = page(&input);
            assert_eq!(gist.owner.as_deref(), Some("u"));
            assert_eq!(gist.id, ID);
            assert_eq!(gist.place, "gist u");
            assert_eq!(gist.browser_url, format!("https://gist.github.com/u/{ID}"));
            assert!(notices.is_empty());
        }
        for input in [
            format!("https://gist.github.com/u/{ID}/{SHA}"),
            format!("https://gist.githubusercontent.com/u/{ID}/raw/{SHA}"),
        ] {
            assert_eq!(page(&input).1, [pinned()]);
        }
        let (gist, _) = page(&format!("https://gist.github.com/{ID}"));
        assert_eq!(gist.owner, None);
        assert_eq!(gist.browser_url, format!("https://gist.github.com/{ID}"));
    }

    #[test]
    fn gist_files_drop_the_revision() {
        let canonical = format!("https://gist.githubusercontent.com/u/{ID}/raw/a%20b.md");
        for (input, expected) in [
            (canonical.clone(), vec![]),
            (
                format!("https://gist.githubusercontent.com/u/{ID}/raw/{SHA}/a%20b.md"),
                vec![pinned()],
            ),
            (
                format!("https://gist.github.com/u/{ID}/raw/{SHA}/a%20b.md?token=x"),
                vec![pinned(), Notice::TokenRemoved],
            ),
        ] {
            let (source, notices) = file(&input);
            assert_eq!(source.url, canonical);
            assert_eq!(source.fetch_url, canonical);
            assert_eq!(joined_source(&source.place, &source.path), "gist u  a b.md");
            assert_eq!(
                source.browser_url,
                format!("https://gist.github.com/u/{ID}")
            );
            assert_eq!(notices, expected);
        }
    }

    #[test]
    fn other_gist_links_are_rejected() {
        for input in [
            "https://gist.github.com/".to_owned(),
            "https://gist.github.com/someuser".to_owned(),
            "https://gist.github.com/u/starred".to_owned(),
            format!("https://gist.github.com/u/{ID}/edit/x/y"),
            format!("https://gist.github.com/u/{ID}/raw/.."),
        ] {
            assert!(rejected(&input).0.contains("does not name a gist"));
        }
    }

    #[test]
    fn other_https_urls_are_kept_as_they_are() {
        let url = "https://example.com:8443/Docs/a%20b.txt?v=1&x=[2]";
        let (source, notices) = file(url);
        assert_eq!(source.url, url);
        assert_eq!(source.fetch_url, url);
        assert_eq!(source.browser_url, url);
        assert_eq!(
            joined_source(&source.place, &source.path),
            "example.com:8443  Docs/a b.txt"
        );
        assert_eq!(source.origin, Origin::Web);
        assert!(notices.is_empty());

        assert_eq!(
            joined_source(
                &file("https://Example.com").0.place,
                &file("https://Example.com").0.path
            ),
            "example.com"
        );
        // Not a file page, but still a legitimate download.
        let release = "https://github.com/o/r/releases/download/v1/install.sh";
        assert_eq!(file(release).0.url, release);
    }

    #[test]
    fn a_stored_url_parses_back_to_itself() {
        for input in [
            format!("https://github.com/o/r/raw/{SHA}/a.md?token=x"),
            "https://raw.githubusercontent.com/o/r/refs/tags/v1/日.md".to_owned(),
            format!("https://gist.githubusercontent.com/u/{ID}/raw/{SHA}/a.md"),
            "https://example.com/a?b=c#d".to_owned(),
        ] {
            let (source, _) = file(&input);
            assert_eq!(file(&source.url), (source, Vec::new()));
        }
    }

    #[test]
    fn unsupported_schemes_each_get_a_hint() {
        for (input, message, hint) in [
            ("http://example.com/a", "not encrypted", "https:// form"),
            ("git@github.com:o/r.git", "Git address", "copy its https://"),
            (
                "ssh://git@github.com/o/r.git",
                "Git address",
                "copy its https://",
            ),
            ("file:///etc/hosts", "file:", "remote file"),
            ("file:/etc/hosts", "file:", "remote file"),
            ("ftp://example.com/a", "ftp://", "https://"),
            ("example.com/a.md", "no https://", "https://"),
            ("-o/tmp/x", "no https://", "https://"),
            ("https:///a", "no host", "https://"),
            ("", "empty", "https://"),
            ("https://example.com/a b", "space", "%20"),
        ] {
            let (actual, actual_hint) = rejected(input);
            assert!(actual.contains(message), "{input}: {actual}");
            assert!(actual_hint.contains(hint), "{input}: {actual_hint}");
        }
    }

    #[test]
    fn credentials_are_rejected_and_never_echoed() {
        for input in [
            "https://me:SECRET@example.com/a",
            "https://SECRET@github.com/o/r/blob/main/a.md",
            "https://example.com/a?token=SECRET",
            "https://example.com/a?x=1&access_token=SECRET",
            "https://example.com/a?Private_Token=SECRET",
            "https://example.com/a?X-Amz-Signature=SECRET",
            "https://example.com/a?%74oken=SECRET",
        ] {
            let (message, hint) = rejected(input);
            assert!(hint.contains("plain text"), "{input}");
            assert!(!format!("{message}{hint}").contains("SECRET"), "{input}");
        }
        assert!(parse("https://example.com/token?tokens=1").is_ok());
    }

    #[test]
    fn labels_never_contain_control_characters() {
        let (source, _) = file("https://github.com/o/r/blob/main/a%1b%5b31m.md");
        assert!(!source.path.chars().any(char::is_control));
    }
}
