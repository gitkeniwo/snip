//! Fetching subscriptions through fake `curl` and `gh` executables. Nothing
//! here reaches the network.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use snip::subscribe::fetch::MAX_BODY_BYTES;
use snip::subscribe::{
    Fetch, FetchFailure, Fetched, Fetcher, FileSource, GistPage, StateStore, SubState, Target,
    Transient, Transport, UpstreamProblem, digest, evaluate, parse,
};
use tempfile::TempDir;
use uuid::Uuid;

/// Replays the reply numbered by its own call count, or the last one there is.
/// Arguments are logged one per line, with a blank line after each call.
const STUB: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo call >> "$here/count"
n=$(($(wc -l < "$here/count")))
while [ "$n" -gt 1 ] && [ ! -d "$here/$n" ]; do n=$((n - 1)); done
reply="$here/$n"
dump=
previous=
for argument in "$@"; do
  printf '%s\n' "$argument" >> "$here/argv"
  if [ "$previous" = "--dump-header" ]; then dump=$argument; fi
  previous=$argument
done
echo >> "$here/argv"
if [ -n "$dump" ] && [ -f "$reply/headers" ]; then cat "$reply/headers" > "$dump"; fi
if [ -f "$reply/stderr" ]; then cat "$reply/stderr" >&2; fi
if [ -f "$reply/body" ]; then cat "$reply/body"; fi
exit "$(cat "$reply/exit")"
"#;

struct Stub {
    dir: PathBuf,
    replies: usize,
}

impl Stub {
    fn new(dir: PathBuf) -> Self {
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("source"), STUB).unwrap();
        // Another process writes the executable: if this one did, a concurrent
        // test could fork while it is open and make running it fail (ETXTBSY).
        let installed = Command::new("sh")
            .args(["-c", "cp source tool && chmod 755 tool"])
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(installed.success());
        Self { dir, replies: 0 }
    }

    fn bin(&self) -> PathBuf {
        self.dir.join("tool")
    }

    fn reply(&mut self, headers: &str, body: &[u8], stderr: &str, exit: i32) {
        self.replies += 1;
        let dir = self.dir.join(self.replies.to_string());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("headers"), headers).unwrap();
        fs::write(dir.join("body"), body).unwrap();
        fs::write(dir.join("stderr"), stderr).unwrap();
        fs::write(dir.join("exit"), exit.to_string()).unwrap();
    }

    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.dir.join("argv"))
            .unwrap_or_default()
            .split("\n\n")
            .filter(|call| !call.is_empty())
            .map(|call| call.lines().map(str::to_owned).collect())
            .collect()
    }
}

struct Fakes {
    temp: TempDir,
    curl: Stub,
    gh: Stub,
}

impl Fakes {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let curl = Stub::new(temp.path().join("curl"));
        let gh = Stub::new(temp.path().join("gh"));
        Self { temp, curl, gh }
    }

    fn fetcher(&self) -> Fetcher {
        Fetcher::new(self.curl.bin(), self.gh.bin())
    }

    fn missing(&self) -> PathBuf {
        self.temp.path().join("does-not-exist")
    }

    /// A completed HTTP exchange through curl.
    fn http(&mut self, status: u16, headers: &str, body: &[u8]) {
        self.curl
            .reply(&format!("HTTP/2 {status} \r\n{headers}\r\n"), body, "", 0);
    }

    fn gh_http(&mut self, status: u16, content_type: &str, body: &[u8]) {
        let mut output = format!(
            "HTTP/2.0 {status} X\nContent-Type: {content_type}; charset=utf-8\r\nEtag: \"api\"\r\n\r\n"
        )
        .into_bytes();
        output.extend_from_slice(body);
        let exit = i32::from(status >= 300);
        let stderr = if exit == 0 { "" } else { "gh: error\n" };
        self.gh.reply("", &output, stderr, exit);
    }
}

const PLAIN: &str = "content-type: text/plain; charset=utf-8\r\netag: \"v1\"\r\n";
const RAW: &str = "application/vnd.github.raw";

fn file(url: &str) -> FileSource {
    match parse(url).unwrap().target {
        Target::File(source) => source,
        Target::Gist(_) => panic!("{url} is a gist page"),
    }
}

fn web() -> FileSource {
    file("https://example.com/a.md")
}

fn github() -> FileSource {
    file("https://github.com/o/r/blob/main/a/b.md")
}

fn content(result: Result<Fetch, FetchFailure>) -> Fetched {
    match result {
        Ok(Fetch::Content(fetched)) => fetched,
        other => panic!("expected content, got {other:?}"),
    }
}

fn problem(problem: UpstreamProblem) -> Result<Fetch, FetchFailure> {
    Err(FetchFailure::Problem(problem))
}

fn transient(transient: Transient) -> Result<Fetch, FetchFailure> {
    Err(FetchFailure::Transient(transient))
}

/// The argument after `flag`.
fn value<'a>(call: &'a [String], flag: &str) -> &'a str {
    let index = call.iter().position(|argument| argument == flag);
    &call[index.unwrap_or_else(|| panic!("no {flag} in {call:?}")) + 1]
}

#[test]
fn curl_gets_every_protective_flag_and_the_url_untouched() {
    let mut fakes = Fakes::new();
    fakes.http(200, PLAIN, b"x\n");
    let url = "https://example.com/$(touch%20x)/[1-2]{a,b}?q='`id`'&r=1";
    content(fakes.fetcher().fetch(&file(url), None));

    let calls = fakes.curl.calls();
    let [call] = calls.as_slice() else {
        panic!("{calls:?}")
    };
    assert_eq!(call[0], "-q");
    assert!(call.contains(&"--globoff".to_owned()));
    assert!(call.contains(&"--location".to_owned()));
    for (flag, expected) in [
        ("--proto", "=https"),
        ("--proto-redir", "=https"),
        ("--max-redirs", "5"),
        ("--connect-timeout", "5"),
        ("--max-time", "20"),
        ("--max-filesize", "1048576"),
        ("--url", url),
    ] {
        assert_eq!(value(call, flag), expected);
    }
    assert!(!call.contains(&"--header".to_owned()));
    assert!(fakes.gh.calls().is_empty());
}

#[test]
fn content_keeps_its_exact_bytes() {
    let mut fakes = Fakes::new();
    let body = "\u{feff}a\r\nb\n\n  日本 \\u001b no newline at end";
    fakes.http(200, PLAIN, body.as_bytes());
    let fetched = content(fakes.fetcher().fetch(&github(), None));
    assert_eq!(fetched.text, body);
    assert_eq!(fetched.digest, digest(body.as_bytes()));
    assert_eq!(fetched.etag.as_deref(), Some("\"v1\""));
    assert_eq!(fetched.via, Transport::Curl);
}

#[test]
fn an_etag_makes_the_request_conditional() {
    let mut fakes = Fakes::new();
    fakes.http(304, "etag: \"v1\"\r\n", b"");
    let fetcher = fakes.fetcher();
    assert_eq!(
        fetcher.fetch(&web(), Some("W/\"v1\"")),
        Ok(Fetch::NotModified)
    );
    // A 304 to an unconditional request is a broken server, not an answer.
    for etag in [None, Some("\"a\"\r\nX-Other: b")] {
        assert_eq!(
            fetcher.fetch(&web(), etag),
            transient(Transient::Rejected(304))
        );
    }
    let calls = fakes.curl.calls();
    assert_eq!(value(&calls[0], "--header"), "If-None-Match: W/\"v1\"");
    assert!(!calls[1].contains(&"--header".to_owned()));
    assert!(!calls[2].contains(&"--header".to_owned()));
}

#[test]
fn the_final_response_after_redirects_counts() {
    let mut fakes = Fakes::new();
    fakes.curl.reply(
        "HTTP/2 302 \r\ncontent-type: text/html\r\n\r\nHTTP/2 200 \r\ncontent-type: text/plain\r\n\r\n",
        b"x",
        "",
        0,
    );
    let fetched = content(fakes.fetcher().fetch(&web(), None));
    assert_eq!(fetched.text, "x");
    assert_eq!(fetched.etag, None);
}

#[test]
fn unusable_bodies_are_definite_problems() {
    let full = vec![b'a'; MAX_BODY_BYTES];
    let over = vec![b'a'; MAX_BODY_BYTES + 1];
    let cases: [(&str, &[u8], Option<UpstreamProblem>); 10] = [
        (PLAIN, b"", Some(UpstreamProblem::Empty)),
        (PLAIN, b"a\0b", Some(UpstreamProblem::Nul)),
        (PLAIN, b"a\xff", Some(UpstreamProblem::NotUtf8)),
        (PLAIN, &over, Some(UpstreamProblem::TooLarge)),
        (PLAIN, &full, None),
        (
            "content-type: text/html; charset=utf-8\r\n",
            b"<p>",
            Some(UpstreamProblem::Html),
        ),
        (
            "Content-Type: TEXT/HTML\r\n",
            b"<p>",
            Some(UpstreamProblem::Html),
        ),
        (
            "content-type: application/xhtml+xml\r\n",
            b"<p>",
            Some(UpstreamProblem::Html),
        ),
        // HTML source served as text, as GitHub does, is a text file.
        (PLAIN, b"<!doctype html><p>", None),
        ("", b"no content type", None),
    ];
    for (headers, body, expected) in cases {
        let mut fakes = Fakes::new();
        fakes.http(200, headers, body);
        let result = fakes.fetcher().fetch(&web(), None);
        match expected {
            Some(expected) => assert_eq!(result, problem(expected)),
            None => assert_eq!(content(result).text.as_bytes(), body),
        }
    }
}

#[test]
fn curl_reports_an_oversized_file_in_two_ways() {
    for (exit, stderr) in [
        (63, "curl: (63) Maximum file size exceeded\n"),
        (56, "curl: (56) Maximum file size exceeded\n"),
    ] {
        let mut fakes = Fakes::new();
        fakes
            .curl
            .reply(&format!("HTTP/2 200 \r\n{PLAIN}\r\n"), b"", stderr, exit);
        assert_eq!(
            fakes.fetcher().fetch(&web(), None),
            problem(UpstreamProblem::TooLarge)
        );
    }
    // The error page was too large, not the file.
    let mut fakes = Fakes::new();
    fakes.curl.reply("HTTP/2 404 \r\n\r\n", b"", "", 63);
    assert_eq!(
        fakes.fetcher().fetch(&web(), None),
        problem(UpstreamProblem::Gone { github: false })
    );
}

#[test]
fn statuses_separate_problems_from_transient_errors() {
    for (status, headers, expected) in [
        (404, "", problem(UpstreamProblem::Gone { github: false })),
        (410, "", problem(UpstreamProblem::Gone { github: false })),
        (500, "", transient(Transient::Server(500))),
        (503, "retry-after: 5\r\n", transient(Transient::Server(503))),
        (429, "", transient(Transient::RateLimited)),
        (
            403,
            "X-RateLimit-Remaining: 0\r\n",
            transient(Transient::RateLimited),
        ),
        (
            403,
            "x-ratelimit-remaining: 9\r\n",
            transient(Transient::Rejected(403)),
        ),
        (401, "", transient(Transient::Rejected(401))),
        (408, "", transient(Transient::Timeout)),
        (302, "", transient(Transient::Rejected(302))),
    ] {
        let mut fakes = Fakes::new();
        fakes.http(status, headers, b"page");
        assert_eq!(
            fakes.fetcher().fetch(&web(), None),
            expected,
            "HTTP {status} {headers}"
        );
        assert!(fakes.gh.calls().is_empty(), "only for GitHub files");
    }
}

#[test]
fn curl_failures_are_transient() {
    for (exit, stderr, expected) in [
        (5, "curl: (5) proxy", Transient::Offline),
        (6, "curl: (6) Could not resolve host", Transient::Offline),
        (7, "curl: (7) Failed to connect", Transient::Offline),
        (28, "curl: (28) Operation timed out", Transient::Timeout),
        (
            60,
            "curl: (60) SSL problem\nMore details here\n",
            Transient::Failed("(60) SSL problem".to_owned()),
        ),
        (
            18,
            "",
            Transient::Failed("curl exited with an error".to_owned()),
        ),
    ] {
        let mut fakes = Fakes::new();
        // Even with a good status and some body: it may have been cut short.
        fakes
            .curl
            .reply(&format!("HTTP/2 200 \r\n{PLAIN}\r\n"), b"par", stderr, exit);
        assert_eq!(
            fakes.fetcher().fetch(&github(), None),
            transient(expected),
            "exit {exit}"
        );
        assert!(fakes.gh.calls().is_empty());
    }

    let mut fakes = Fakes::new();
    fakes.curl.reply("", b"x", "", 0);
    assert_eq!(
        fakes.fetcher().fetch(&web(), None),
        transient(Transient::Failed("no HTTP response".to_owned()))
    );
    let fetcher = Fetcher::new(fakes.missing(), fakes.gh.bin());
    assert_eq!(
        fetcher.fetch(&github(), None),
        transient(Transient::CurlMissing)
    );
}

#[test]
fn private_github_files_are_read_with_gh() {
    let mut fakes = Fakes::new();
    fakes.http(404, "", b"404: Not Found");
    let body = "\r\nconst ESC = \"\\u001b\";\r\n\r\n";
    fakes.gh_http(200, RAW, body.as_bytes());
    let source = file("https://github.com/o/r/blob/main/a%20b/{owner}&c.md");
    let fetched = content(fakes.fetcher().fetch(&source, None));
    assert_eq!(fetched.text, body);
    assert_eq!(fetched.via, Transport::Gh);
    assert_eq!(fetched.etag, None, "an API ETag is useless to curl");
    assert_eq!(
        fakes.gh.calls(),
        [[
            "api",
            "--hostname",
            "github.com",
            "--method",
            "GET",
            "--header",
            "Accept: application/vnd.github.raw",
            "--include",
            "repos/o/r/contents/a%20b/%7Bowner%7D%26c.md?ref=main",
        ]]
    );
}

#[test]
fn gh_finds_branches_whose_names_contain_slashes() {
    let endpoints = |fakes: &Fakes| -> Vec<String> {
        let calls = fakes.gh.calls();
        calls.iter().map(|call| call[8].clone()).collect()
    };

    let mut fakes = Fakes::new();
    fakes.http(404, "", b"");
    fakes.gh_http(404, "application/json", b"{}");
    fakes.gh_http(200, RAW, b"found");
    let source = file("https://github.com/o/r/blob/feat/x/a.md");
    assert_eq!(content(fakes.fetcher().fetch(&source, None)).text, "found");
    assert_eq!(
        endpoints(&fakes),
        [
            "repos/o/r/contents/x/a.md?ref=feat",
            "repos/o/r/contents/a.md?ref=feat%2Fx",
        ]
    );

    let mut fakes = Fakes::new();
    fakes.http(404, "", b"");
    fakes.gh_http(404, "application/json", b"{}");
    let source = file("https://raw.githubusercontent.com/o/r/refs/heads/main/a.md");
    assert_eq!(
        fakes.fetcher().fetch(&source, None),
        problem(UpstreamProblem::Gone { github: true })
    );
    assert_eq!(
        endpoints(&fakes),
        ["repos/o/r/contents/a.md?ref=refs%2Fheads%2Fmain"]
    );

    let mut fakes = Fakes::new();
    fakes.http(404, "", b"");
    fakes.gh_http(404, "application/json", b"{}");
    let source = file("https://github.com/o/r/blob/a/b/c/d/e/f/g.md");
    assert!(fakes.fetcher().fetch(&source, None).is_err());
    assert_eq!(endpoints(&fakes).len(), 4, "the search is bounded");
}

#[test]
fn gh_without_access_reports_the_file_as_gone() {
    let gone = || problem(UpstreamProblem::Gone { github: true });
    let mut fakes = Fakes::new();
    fakes.http(404, "", b"");
    let no_gh = Fetcher::new(fakes.curl.bin(), fakes.missing());
    let result = no_gh.fetch(&github(), None);
    assert_eq!(result, gone());
    assert!(
        result
            .unwrap_err()
            .hint()
            .unwrap()
            .contains("gh auth login")
    );

    let login = "To get started with GitHub CLI, please run:  gh auth login\n";
    fakes.gh.reply("", b"", login, 4);
    assert_eq!(fakes.fetcher().fetch(&github(), None), gone());

    for status in [401, 403, 404] {
        let mut fakes = Fakes::new();
        fakes.http(404, "", b"");
        fakes.gh_http(status, "application/json", b"{}");
        assert_eq!(fakes.fetcher().fetch(&github(), None), gone(), "{status}");
    }
}

#[test]
fn gh_failures_do_not_pretend_the_file_is_gone() {
    for (output, stderr, exit, expected) in [
        (
            "",
            "error connecting to api.github.com\n",
            1,
            transient(Transient::Offline),
        ),
        (
            "",
            "gh: something else\n",
            1,
            transient(Transient::Failed("something else".to_owned())),
        ),
        (
            "HTTP/2.0 502 Bad Gateway\n\r\n",
            "gh: HTTP 502\n",
            1,
            transient(Transient::Server(502)),
        ),
        (
            "HTTP/2.0 403 Forbidden\nX-Ratelimit-Remaining: 0\r\n\r\n{}",
            "gh: API rate limit exceeded\n",
            1,
            transient(Transient::RateLimited),
        ),
        (
            "HTTP/2.0 200 OK\n\r\npartial",
            "unexpected EOF\n",
            1,
            transient(Transient::Failed("unexpected EOF".to_owned())),
        ),
        (
            "HTTP/2.0 200 OK\nContent-Type: application/json; charset=utf-8\r\n\r\n[]",
            "",
            0,
            problem(UpstreamProblem::Directory),
        ),
        (
            "HTTP/2.0 200 OK\n\r\n",
            "",
            0,
            problem(UpstreamProblem::Empty),
        ),
    ] {
        let mut fakes = Fakes::new();
        fakes.http(404, "", b"");
        fakes.gh.reply("", output.as_bytes(), stderr, exit);
        assert_eq!(
            fakes.fetcher().fetch(&github(), None),
            expected,
            "{output:?} {stderr:?}"
        );
    }

    for size in [MAX_BODY_BYTES + 1, 2 * MAX_BODY_BYTES] {
        let mut fakes = Fakes::new();
        fakes.http(404, "", b"");
        fakes.gh_http(200, RAW, &vec![b'a'; size]);
        assert_eq!(
            fakes.fetcher().fetch(&github(), None),
            problem(UpstreamProblem::TooLarge)
        );
    }
}

const GIST: &str = "5b0e0062eb8e9654adad7bb1d81cc75f";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn gist_page() -> GistPage {
    match parse(&format!("https://gist.github.com/{GIST}"))
        .unwrap()
        .target
    {
        Target::Gist(page) => page,
        Target::File(source) => panic!("{source:?}"),
    }
}

#[test]
fn listing_a_gist_gives_ready_sources() {
    let mut fakes = Fakes::new();
    let raw = format!("https://gist.githubusercontent.com/u/{GIST}/raw/{SHA}");
    let listing = serde_json::json!({
        "id": GIST,
        "files": {
            "b.py": {"filename": "b.py", "raw_url": format!("{raw}/b.py"), "size": 5},
            // Contents are included, so a listing may exceed the file limit.
            "a b.md": {"raw_url": format!("{raw}/a%20b.md"), "size": 7,
                "content": "x".repeat(2 * MAX_BODY_BYTES)},
        },
    });
    fakes.http(
        200,
        "content-type: application/json\r\n",
        listing.to_string().as_bytes(),
    );
    let choices = fakes.fetcher().list_gist(&gist_page()).unwrap();
    let names: Vec<_> = choices
        .iter()
        .map(|choice| (choice.name.as_str(), choice.size, choice.source.url.clone()))
        .collect();
    let base = format!("https://gist.githubusercontent.com/u/{GIST}/raw");
    assert_eq!(
        names,
        [
            ("a b.md", 7, format!("{base}/a%20b.md")),
            ("b.py", 5, format!("{base}/b.py")),
        ]
    );
    let calls = fakes.curl.calls();
    assert_eq!(
        value(&calls[0], "--url"),
        format!("https://api.github.com/gists/{GIST}")
    );
    assert!(fakes.gh.calls().is_empty());
}

#[test]
fn listing_a_gist_can_fail() {
    let unusable = || {
        FetchFailure::Transient(Transient::Failed(
            "GitHub returned an unusable gist listing".to_owned(),
        ))
    };
    let elsewhere = r#"{"files": {"a": {"raw_url": "https://example.com/a"}}}"#;
    for (status, body, expected) in [
        (
            404,
            "{}",
            FetchFailure::Problem(UpstreamProblem::Gone { github: false }),
        ),
        (429, "{}", FetchFailure::Transient(Transient::RateLimited)),
        (200, "not json", unusable()),
        (200, r#"{"files": {}}"#, unusable()),
        (200, elsewhere, unusable()),
    ] {
        let mut fakes = Fakes::new();
        fakes.http(status, "", body.as_bytes());
        assert_eq!(
            fakes.fetcher().list_gist(&gist_page()),
            Err(expected),
            "{body}"
        );
    }
}

fn check(
    root: &Path,
    fakes: &Fakes,
    record: &str,
) -> (SubState, Result<Fetch, FetchFailure>, Option<String>) {
    let store = StateStore::new(root);
    let id = Uuid::from_u128(1);
    let now = "2026-12-19T10:00:00Z";
    let (state, result) = store
        .check(
            &fakes.fetcher(),
            id,
            &web(),
            &digest(record.as_bytes()),
            now,
        )
        .unwrap();
    (
        evaluate(
            &digest(record.as_bytes()),
            record.as_bytes(),
            store.load(id, &web().url).as_ref(),
        ),
        result,
        store.pending_body(id, &state),
    )
}

#[test]
fn checking_uses_the_etag_and_recovers_from_a_rollback() {
    let mut fakes = Fakes::new();
    let library = tempfile::tempdir().unwrap();
    fakes.http(200, PLAIN, b"two");
    for _ in 0..3 {
        fakes.http(304, "", b"");
    }
    fakes.http(200, PLAIN, b"two");
    let (state, _, body) = check(library.path(), &fakes, "one");
    assert_eq!((state, body.as_deref()), (SubState::Update, Some("two")));
    let (state, result, body) = check(library.path(), &fakes, "one");
    assert_eq!((state, body.as_deref()), (SubState::Update, Some("two")));
    assert_eq!(result, Ok(Fetch::NotModified));

    // "two" was applied and its body dropped, then Git went back to "one".
    StateStore::new(library.path()).clear_body(Uuid::from_u128(1));
    assert_eq!(check(library.path(), &fakes, "two").0, SubState::Current);
    let (state, result, body) = check(library.path(), &fakes, "one");
    assert_eq!((state, body.as_deref()), (SubState::Update, Some("two")));
    assert_eq!(content(result).text, "two");

    let conditional: Vec<bool> = fakes
        .curl
        .calls()
        .iter()
        .map(|call| call.contains(&"If-None-Match: \"v1\"".to_owned()))
        .collect();
    assert_eq!(conditional, [false, true, true, true, false]);
}
