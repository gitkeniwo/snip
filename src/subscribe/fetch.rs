//! Fetches a source with the `curl` binary, falling back to `gh api` for
//! private GitHub files.
//!
//! Both are run directly, never through a shell, and no request carries
//! anything about the user.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind as IoErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::source::{
    FileSource, GistPage, Origin, Target, parse, percent_decode, printable, ref_len,
};
use super::state::{Transport, digest};
use crate::error::SnipError;

/// Largest file that can be subscribed to.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
/// A gist listing embeds the files' contents, so it can be far larger than any
/// one file. It is parsed and discarded.
const MAX_LISTING_BYTES: usize = 16 * 1024 * 1024;
/// Room for the response headers that `gh api --include` writes before the body.
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_STDERR_BYTES: u64 = 8 * 1024;
/// Backstop behind curl's own `--max-time 20`; `gh` has no timeout of its own.
const PROCESS_DEADLINE: Duration = Duration::from_secs(25);
/// How many places to try splitting `<ref>/<path>` for `gh api`, which, unlike
/// the raw host, needs the two separately. Covers branches such as `a/b/c/d`.
const MAX_REF_GUESSES: usize = 4;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Fetch {
    /// The server confirmed that the ETag is still current.
    NotModified,
    Content(Fetched),
}

/// A body that passed every check: UTF-8, no NUL, not empty, not HTML, and
/// within [`MAX_BODY_BYTES`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fetched {
    /// Exactly the bytes received.
    pub text: String,
    /// Lowercase hex BLAKE3 of `text`.
    pub digest: String,
    pub etag: Option<String>,
    pub via: Transport,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FetchFailure {
    /// Upstream answered, and the answer cannot be used.
    Problem(UpstreamProblem),
    /// Nothing was learned about upstream; trying again later may work.
    Transient(Transient),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpstreamProblem {
    /// `github` is set when the file could also be in a private repository,
    /// which GitHub does not distinguish from a missing one.
    Gone {
        github: bool,
    },
    Html,
    Directory,
    NotUtf8,
    Nul,
    Empty,
    TooLarge,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Transient {
    Offline,
    Timeout,
    /// HTTP 5xx.
    Server(u16),
    RateLimited,
    /// Any other HTTP status, such as 401 or 403.
    Rejected(u16),
    CurlMissing,
    Failed(String),
}

/// One file of a gist, with the source to use if it is chosen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GistChoice {
    pub name: String,
    pub size: u64,
    pub source: FileSource,
}

impl UpstreamProblem {
    pub fn message(self) -> &'static str {
        match self {
            Self::Gone { .. } => "the file no longer exists at this URL",
            Self::Html => "the URL returns a web page, not a text file",
            Self::Directory => "the URL names a directory, not a file",
            Self::NotUtf8 => "the file is not UTF-8 text",
            Self::Nul => "the file is binary",
            Self::Empty => "the file is empty",
            Self::TooLarge => "the file is larger than 1 MiB",
        }
    }

    pub fn hint(self) -> Option<&'static str> {
        match self {
            Self::Gone { github: true } => {
                Some("if the repository is private, install the GitHub CLI and run: gh auth login")
            }
            Self::Html => Some("use the link to the raw file"),
            Self::Directory => Some("link to one file inside it"),
            _ => None,
        }
    }
}

impl Transient {
    pub fn message(&self) -> String {
        match self {
            Self::Offline => "cannot reach the server".to_owned(),
            Self::Timeout => "the request timed out".to_owned(),
            Self::Server(status) => format!("the server failed (HTTP {status})"),
            Self::RateLimited => "the server is limiting requests; try again later".to_owned(),
            Self::Rejected(status) => format!("the server rejected the request (HTTP {status})"),
            Self::CurlMissing => "curl not found in PATH".to_owned(),
            Self::Failed(message) => format!("the request failed: {message}"),
        }
    }

    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::CurlMissing => Some("install curl, or set SNIP_CURL_BIN to its path"),
            _ => None,
        }
    }
}

impl FetchFailure {
    pub fn message(&self) -> String {
        match self {
            Self::Problem(problem) => problem.message().to_owned(),
            Self::Transient(transient) => transient.message(),
        }
    }

    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Problem(problem) => problem.hint(),
            Self::Transient(transient) => transient.hint(),
        }
    }
}

impl From<UpstreamProblem> for FetchFailure {
    fn from(problem: UpstreamProblem) -> Self {
        Self::Problem(problem)
    }
}

impl From<Transient> for FetchFailure {
    fn from(transient: Transient) -> Self {
        Self::Transient(transient)
    }
}

impl From<FetchFailure> for SnipError {
    fn from(failure: FetchFailure) -> Self {
        let message = failure.message();
        let error = match &failure {
            FetchFailure::Problem(UpstreamProblem::Gone { .. }) => Self::not_found(message),
            FetchFailure::Problem(_) => Self::validation(message),
            FetchFailure::Transient(_) => Self::io(message),
        };
        match failure.hint() {
            Some(hint) => error.with_hint(hint),
            None => error,
        }
    }
}

/// The two executables to use. Shareable between threads.
#[derive(Clone, Debug)]
pub struct Fetcher {
    curl: PathBuf,
    gh: PathBuf,
    deadline: Duration,
}

impl Fetcher {
    pub fn new(curl: impl Into<PathBuf>, gh: impl Into<PathBuf>) -> Self {
        Self {
            curl: curl.into(),
            gh: gh.into(),
            deadline: PROCESS_DEADLINE,
        }
    }

    /// `curl` and `gh` from `PATH`, unless `SNIP_CURL_BIN` or `SNIP_GH_BIN`
    /// names another executable.
    pub fn from_env() -> Self {
        Self::new(
            binary(std::env::var_os("SNIP_CURL_BIN"), "curl"),
            binary(std::env::var_os("SNIP_GH_BIN"), "gh"),
        )
    }

    /// Fetch one file. Pass the ETag of an earlier [`Fetched`] to allow
    /// [`Fetch::NotModified`].
    pub fn fetch(&self, source: &FileSource, etag: Option<&str>) -> Result<Fetch, FetchFailure> {
        let etag = etag.filter(|etag| is_etag(etag));
        let condition = etag.map(|etag| format!("If-None-Match: {etag}"));
        let reply = self.curl(&source.fetch_url, condition.as_deref(), MAX_BODY_BYTES)?;
        if reply.head.status == 304 && etag.is_some() {
            return Ok(Fetch::NotModified);
        }
        if reply.head.status == 404
            && let Origin::GitHub { owner, repo, rest } = &source.origin
        {
            return self.gh_contents(owner, repo, rest).map(Fetch::Content);
        }
        reply.head.check_status()?;
        accept_body(reply, Transport::Curl).map(Fetch::Content)
    }

    /// List the files of a gist, in name order, so that one can be chosen.
    pub fn list_gist(&self, page: &GistPage) -> Result<Vec<GistChoice>, FetchFailure> {
        #[derive(Deserialize)]
        struct Listing {
            files: BTreeMap<String, ListedFile>,
        }
        #[derive(Deserialize)]
        struct ListedFile {
            raw_url: String,
            #[serde(default)]
            size: u64,
        }

        let reply = self.curl(
            &format!("https://api.github.com/gists/{}", page.id),
            Some("Accept: application/vnd.github+json"),
            MAX_LISTING_BYTES,
        )?;
        reply.head.check_status()?;
        if reply.too_large {
            return Err(UpstreamProblem::TooLarge.into());
        }
        let unusable = || Transient::Failed("GitHub returned an unusable gist listing".to_owned());
        let listing: Listing = serde_json::from_slice(&reply.body).map_err(|_| unusable())?;
        let mut choices = Vec::with_capacity(listing.files.len());
        for (name, file) in listing.files {
            // Parsing drops the revision from the raw URL and makes sure that
            // it points at a file of this gist and nowhere else.
            match parse(&file.raw_url).map(|parsed| parsed.target) {
                Ok(Target::File(source))
                    if matches!(&source.origin, Origin::Gist { id, .. }
                        if id.eq_ignore_ascii_case(&page.id)) =>
                {
                    choices.push(GistChoice {
                        name,
                        size: file.size,
                        source,
                    });
                }
                _ => return Err(unusable().into()),
            }
        }
        if choices.is_empty() {
            return Err(unusable().into());
        }
        Ok(choices)
    }

    fn curl(&self, url: &str, header: Option<&str>, limit: usize) -> Result<Reply, FetchFailure> {
        let scratch = scratch_dir()?;
        let headers = scratch.path().join("headers");
        let mut command = Command::new(&self.curl);
        command
            // Must come first: it makes curl ignore ~/.curlrc.
            .arg("-q")
            .args(["--silent", "--show-error", "--globoff"])
            .args(["--proto", "=https", "--proto-redir", "=https"])
            .args(["--location", "--max-redirs", "5"])
            .args(["--connect-timeout", "5", "--max-time", "20"])
            .args(["--max-filesize", &limit.to_string()])
            .arg("--dump-header")
            .arg(&headers);
        if let Some(header) = header {
            command.args(["--header", header]);
        }
        command.args(["--url", url]);

        let output =
            run(command, limit, self.deadline, scratch.path()).map_err(|error| match error {
                RunError::Missing => Transient::CurlMissing,
                RunError::TimedOut => Transient::Timeout,
                RunError::Failed(message) => Transient::Failed(message),
            })?;
        let head = read_capped(&headers, MAX_HEADER_BYTES as u64)
            .ok()
            .and_then(|bytes| Head::parse(&bytes));
        // Some curl builds report an oversized HTTP/2 body as exit 56, not 63.
        let too_large = output.overflow
            || output.status.code() == Some(63)
            || output.stderr.contains("Maximum file size exceeded");
        if !too_large && !output.status.success() {
            return Err(curl_failure(output.status, &output.stderr).into());
        }
        let head = head.ok_or_else(|| Transient::Failed("no HTTP response".to_owned()))?;
        Ok(Reply {
            head,
            body: output.stdout,
            too_large,
        })
    }

    /// Read a file that raw.githubusercontent.com does not show to anonymous
    /// visitors, with the user's `gh` login.
    fn gh_contents(&self, owner: &str, repo: &str, rest: &str) -> Result<Fetched, FetchFailure> {
        let gone = UpstreamProblem::Gone { github: true };
        let segments: Vec<&str> = rest.split('/').collect();
        for split in (ref_len(&segments)..segments.len()).take(MAX_REF_GUESSES) {
            let path: Vec<String> = segments[split..]
                .iter()
                .map(|segment| percent_encode(&percent_decode(segment)))
                .collect();
            let reference = percent_encode(&percent_decode(&segments[..split].join("/")));
            let endpoint = format!(
                "repos/{owner}/{repo}/contents/{}?ref={reference}",
                path.join("/")
            );
            let Some(reply) = self.gh(&endpoint)? else {
                return Err(gone.into());
            };
            match reply.head.status {
                404 => continue,
                // The login is expired, or not allowed to see the repository.
                401 | 403 if !reply.head.rate_limited => return Err(gone.into()),
                _ => {}
            }
            reply.head.check_status()?;
            // A directory is listed as JSON whatever was asked for.
            if reply.head.content_type == "application/json" {
                return Err(UpstreamProblem::Directory.into());
            }
            return accept_body(reply, Transport::Gh);
        }
        Err(gone.into())
    }

    /// `None` means that `gh` is not installed or has no login.
    fn gh(&self, endpoint: &str) -> Result<Option<Reply>, FetchFailure> {
        let scratch = scratch_dir()?;
        let mut command = Command::new(&self.gh);
        command
            .args(["api", "--hostname", "github.com", "--method", "GET"])
            // Not `raw+json`: gh rewrites escapes such as \u001b in any
            // response whose type ends in `+json`, which changes the file.
            .args(["--header", "Accept: application/vnd.github.raw"])
            .args(["--include", endpoint])
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_PAGER", "")
            .env("NO_COLOR", "1");
        let limit = MAX_HEADER_BYTES + MAX_BODY_BYTES;
        let output = match run(command, limit, self.deadline, scratch.path()) {
            Ok(output) => output,
            Err(RunError::Missing) => return Ok(None),
            Err(RunError::TimedOut) => return Err(Transient::Timeout.into()),
            Err(RunError::Failed(message)) => return Err(Transient::Failed(message).into()),
        };
        let Some((head, body)) = split_included(&output.stdout) else {
            if output.stderr.contains("auth login") || output.stderr.contains("not logged") {
                return Ok(None);
            }
            if output.stderr.contains("error connecting") {
                return Err(Transient::Offline.into());
            }
            return Err(Transient::Failed(summary(&output.stderr, "gh")).into());
        };
        // gh exits with an error for any status outside 2xx, which the status
        // describes better. After a 2xx it means that the body was cut short.
        let too_large = output.overflow || body.len() > MAX_BODY_BYTES;
        if head.is_success() && !too_large && !output.status.success() {
            return Err(Transient::Failed(summary(&output.stderr, "gh")).into());
        }
        Ok(Some(Reply {
            body: body.to_vec(),
            head,
            too_large,
        }))
    }
}

fn binary(value: Option<OsString>, default: &str) -> PathBuf {
    value
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.into())
        .into()
}

struct Reply {
    head: Head,
    body: Vec<u8>,
    /// The body was longer than allowed, and `body` is incomplete.
    too_large: bool,
}

fn accept_body(reply: Reply, via: Transport) -> Result<Fetched, FetchFailure> {
    if matches!(
        reply.head.content_type.as_str(),
        "text/html" | "application/xhtml+xml"
    ) {
        return Err(UpstreamProblem::Html.into());
    }
    if reply.too_large {
        return Err(UpstreamProblem::TooLarge.into());
    }
    if reply.body.is_empty() {
        return Err(UpstreamProblem::Empty.into());
    }
    if reply.body.contains(&0) {
        return Err(UpstreamProblem::Nul.into());
    }
    let digest = digest(&reply.body);
    let text = String::from_utf8(reply.body).map_err(|_| UpstreamProblem::NotUtf8)?;
    Ok(Fetched {
        text,
        digest,
        // The API's ETags mean nothing to the raw host, which is asked first.
        etag: reply.head.etag.filter(|_| via == Transport::Curl),
        via,
    })
}

#[derive(Debug, Default, Eq, PartialEq)]
struct Head {
    status: u16,
    /// Lowercase, without parameters.
    content_type: String,
    etag: Option<String>,
    rate_limited: bool,
}

impl Head {
    /// Parse the last response in a header dump, which also holds one block for
    /// every redirect and proxy reply before it.
    fn parse(bytes: &[u8]) -> Option<Self> {
        let text = String::from_utf8_lossy(bytes);
        let mut head = None;
        for line in text.lines() {
            if line.starts_with("HTTP/") {
                head = Some(Self {
                    status: line.split_whitespace().nth(1)?.parse().ok()?,
                    ..Self::default()
                });
                continue;
            }
            let (Some(head), Some((name, value))) = (head.as_mut(), line.split_once(':')) else {
                continue;
            };
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "content-type" => {
                    let media_type = value.split(';').next().unwrap_or_default();
                    head.content_type = media_type.trim().to_ascii_lowercase();
                }
                "etag" if is_etag(value) => head.etag = Some(value.to_owned()),
                "retry-after" => head.rate_limited = true,
                "x-ratelimit-remaining" if value == "0" => head.rate_limited = true,
                _ => {}
            }
        }
        head
    }

    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn check_status(&self) -> Result<(), FetchFailure> {
        Err(match self.status {
            200..=299 => return Ok(()),
            404 | 410 => UpstreamProblem::Gone { github: false }.into(),
            408 => Transient::Timeout.into(),
            429 => Transient::RateLimited.into(),
            403 if self.rate_limited => Transient::RateLimited.into(),
            status @ 500..=599 => Transient::Server(status).into(),
            status => Transient::Rejected(status).into(),
        })
    }
}

/// Split `gh api --include` output into its headers and the untouched body.
fn split_included(output: &[u8]) -> Option<(Head, &[u8])> {
    let mut start = 0;
    loop {
        let length = output[start..].iter().position(|byte| *byte == b'\n')?;
        let line = &output[start..start + length];
        start += length + 1;
        if matches!(line, b"" | b"\r") {
            let head = Head::parse(&output[..start])?;
            return Some((head, &output[start..]));
        }
    }
}

/// An ETag is sent back as a header, so it must not be able to contain one.
fn is_etag(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn curl_failure(status: ExitStatus, stderr: &str) -> Transient {
    match status.code() {
        Some(5..=7) => Transient::Offline,
        Some(28) => Transient::Timeout,
        _ => Transient::Failed(summary(stderr, "curl")),
    }
}

/// The first line a tool printed, made safe to show and store.
fn summary(stderr: &str, tool: &str) -> String {
    let line = stderr.lines().find(|line| !line.trim().is_empty());
    let line = line.map(str::trim).unwrap_or_default();
    let line = line.strip_prefix(&format!("{tool}: ")).unwrap_or(line);
    if line.is_empty() {
        return format!("{tool} exited with an error");
    }
    printable(&line.chars().take(200).collect::<String>())
}

/// Encode everything but unreserved characters. This also keeps `gh` from
/// expanding placeholders such as `{owner}`.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn scratch_dir() -> Result<tempfile::TempDir, Transient> {
    tempfile::tempdir()
        .map_err(|error| Transient::Failed(format!("cannot create a temporary directory: {error}")))
}

fn read_capped(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

struct Output {
    /// At most `limit` bytes.
    stdout: Vec<u8>,
    /// There was more; the process was stopped.
    overflow: bool,
    status: ExitStatus,
    stderr: String,
}

enum RunError {
    Missing,
    TimedOut,
    Failed(String),
}

/// Run to completion, reading no more than `limit` bytes of stdout and waiting
/// no longer than `deadline`. Stderr goes to a file in `scratch`, so a chatty
/// process cannot block on a full pipe.
fn run(
    mut command: Command,
    limit: usize,
    deadline: Duration,
    scratch: &Path,
) -> Result<Output, RunError> {
    let failed = |error: std::io::Error| RunError::Failed(error.to_string());
    let expires = Instant::now() + deadline;
    let stderr_path = scratch.join("stderr");
    let stderr = File::create(&stderr_path).map_err(failed)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .map_err(|error| match error.kind() {
            IoErrorKind::NotFound => RunError::Missing,
            _ => failed(error),
        })?;
    let Some(stdout) = child.stdout.take() else {
        stop(&mut child);
        return Err(RunError::Failed("stdout is unavailable".to_owned()));
    };

    // Not joined: after a timeout, a grandchild may still hold the pipe open.
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout.take(limit as u64 + 1).read_to_end(&mut bytes);
        let _ = sender.send(result.map(|_| bytes));
    });
    let mut stdout = match receiver.recv_timeout(deadline) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            stop(&mut child);
            return Err(failed(error));
        }
        Err(_) => {
            stop(&mut child);
            return Err(RunError::TimedOut);
        }
    };
    let overflow = stdout.len() > limit;
    if overflow {
        stdout.truncate(limit);
        let _ = child.kill();
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < expires => std::thread::sleep(Duration::from_millis(2)),
            Ok(None) => {
                stop(&mut child);
                return Err(RunError::TimedOut);
            }
            Err(error) => {
                stop(&mut child);
                return Err(failed(error));
            }
        }
    };
    let stderr = read_capped(&stderr_path, MAX_STDERR_BYTES).unwrap_or_default();
    Ok(Output {
        stdout,
        overflow,
        status,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_can_be_overridden() {
        assert_eq!(binary(Some("/x/curl".into()), "curl"), Path::new("/x/curl"));
        assert_eq!(binary(Some("".into()), "curl"), Path::new("curl"));
        assert_eq!(binary(None, "gh"), Path::new("gh"));
    }

    #[test]
    fn headers_come_from_the_last_response() {
        let dump = b"HTTP/1.1 200 Connection established\r\n\r\n\
            HTTP/2 302 \r\nlocation: /b\r\ncontent-type: text/html\r\netag: \"old\"\r\n\r\n\
            HTTP/2 200 \r\nContent-Type: Text/Plain; charset=utf-8\r\nETag: W/\"new\"\r\n\r\n";
        assert_eq!(
            Head::parse(dump),
            Some(Head {
                status: 200,
                content_type: "text/plain".to_owned(),
                etag: Some("W/\"new\"".to_owned()),
                rate_limited: false,
            })
        );
        assert_eq!(Head::parse(b""), None);
        assert_eq!(Head::parse(b"HTTP/2 abc\r\n"), None);
    }

    #[test]
    fn included_headers_are_split_from_an_exact_body() {
        let (head, body) =
            split_included(b"HTTP/2.0 200 OK\nEtag: \"x\"\r\n\r\n\r\nline\r\n\r\n").unwrap();
        assert_eq!(head.status, 200);
        assert_eq!(body, b"\r\nline\r\n\r\n");
        assert!(split_included(b"").is_none());
        assert!(split_included(b"HTTP/2.0 200 OK\n").is_none());
    }

    #[test]
    fn etags_that_could_break_a_header_are_ignored() {
        assert!(is_etag("W/\"abc\""));
        assert!(!is_etag(""));
        assert!(!is_etag("\"a\"\r\nX: y"));
        assert!(!is_etag(&"a".repeat(513)));
    }

    #[test]
    fn failures_become_errors_with_a_matching_kind() {
        use crate::error::ErrorKind;
        let error = SnipError::from(FetchFailure::from(UpstreamProblem::Gone { github: true }));
        assert_eq!(error.kind, ErrorKind::NotFound);
        assert!(error.hint.unwrap().contains("gh auth login"));
        let error = SnipError::from(FetchFailure::from(UpstreamProblem::Html));
        assert_eq!(error.kind, ErrorKind::Validation);
        let error = SnipError::from(FetchFailure::from(Transient::CurlMissing));
        assert_eq!(error.kind, ErrorKind::Io);
        assert!(error.hint.unwrap().contains("SNIP_CURL_BIN"));
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_never_finishes_is_stopped() {
        let scratch = tempfile::tempdir().unwrap();
        for script in ["sleep 30", "exec >&-; sleep 30"] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            let started = Instant::now();
            let result = run(command, 10, Duration::from_millis(200), scratch.path());
            assert!(matches!(result, Err(RunError::TimedOut)), "{script}");
            assert!(started.elapsed() < Duration::from_secs(10), "{script}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn reading_stops_at_the_limit() {
        let scratch = tempfile::tempdir().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "while :; do echo endless; done"]);
        let output = run(command, 10, Duration::from_secs(20), scratch.path());
        let Ok(output) = output else { panic!() };
        assert!(output.overflow);
        assert_eq!(output.stdout, b"endless\nen");
    }
}
