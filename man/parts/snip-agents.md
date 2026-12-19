%%DESCRIPTION
snip exposes deterministic JSON and JSONL output, stable exit codes, UUID selectors, and optimistic concurrency for scripts and agents. Use structured output for anything parsed; human output is not an API.

%%OUTPUT MODES
--output json emits one JSON value. --output jsonl emits one object per line for streaming lists. Diagnostics go to standard error so standard output remains parseable. Any error under structured output is an object with error.code, error.message, and optional error.hint.

Stable codes are io_error exit 1, usage_error exit 2, no_library or not_found exit 3, conflict exit 4, and validation_error exit 5.

%%SELECTORS
Prefer the UUID returned by list, search, or show. A package path relative to snippets and an exact case-sensitive title are also accepted. UUID prefixes require at least eight hexadecimal digits. An ambiguous title is not_found (exit 3), never a guess; its hint lists the candidate package paths.

Fragments use a 1-based index or fragment UUID prefix. A citation such as 937caecb#2 combines a snippet prefix with a fragment selector; every list, show, and search row carries a ready-made citation field. Trash restore and purge use entry_id, not snippet_id.

%%READ CONTRACTS
list emits summaries with id, citation, title, folder, tags, fragment count, pinned, locked, subscribed, timestamps, fingerprint, and path. folder is an empty string for Uncategorized.

search emits one row per matching line with snippet_id, citation, title, folder, fingerprint, field, optional fragment metadata, line, excerpt, optional context arrays, and score. field is title, tag, readme, content, or note.

search --brief emits an object with total, the number of matching snippets before --limit, and results, one row per snippet with id, citation, title, folder, tags, languages, fragments, bytes, fingerprint (16-character prefix), modified_at, fields, matched_fragments (1-based index and up to five line numbers), and excerpt when it differs from title. modified_at has whole-second precision. In JSONL mode only the rows are emitted. bytes is what a complete read of the snippet costs in text, which is how an agent chooses between show and a fragment or line-range read. list --brief emits id, citation, title, folder, tags, fragments, bytes, fingerprint, and modified_at.

show --outline and show --max-bytes emit a budgeted view: snippet metadata, readme_bytes, and a fragments array of index, id, title, language, bytes, lines, has_note, truncated, and, only when text fits, content and note. Top-level truncated and omitted_bytes report what was left out. A truncated read is not the content: read the remainder before quoting or editing it. In JSON mode, brief search/list and budgeted show print compact one-line JSON.

show emits a complete snippet, including package_path, optional readme, fingerprint, and loaded_fragments. Each loaded fragment contains id, title, language, relative file, content, optional note_content, and absolute_path. cat is preferable when only raw fragment bytes are needed.

%%WRITE CONTRACT
Mutations emit snippet plus changes. changes contains fields, old_fingerprint, new_fingerprint, old_path, and new_path; create uses null because no prior snippet exists. Carry new_fingerprint into the next write. With --brief on create, edit, or fragment, snippet is the list --brief row without its citation instead of the full snippet.

Read the current record before replacing content. Assert its fingerprint with --if-hash. A conflict means another writer changed or locked the target; re-read and reassess rather than automatically adding --force.

    record=$(snip --output json show 79d92dea)
    hash=$(printf '%s' "$record" | jq -r .fingerprint)
    snip --output json edit 79d92dea --title "Greeter v2" --if-hash "$hash"

--if-hash accepts the full fingerprint or a prefix of at least 16 hexadecimal characters, which is what brief rows print.

Search results can supply a fingerprint directly for metadata changes. Replacing content still requires reading the content being overwritten.

When subscribed is true, one fragment follows a remote file. Replacing its content is a conflict that --force does not bypass: change it upstream, or ask before running snip subscribe detach. subscribe pull and sync emit one result per subscription, with an action to branch on; pull fails if any item failed and sync does not. Starting the TUI runs the same sync in the background, so a subscription whose rule is apply can change while a person has it open; --if-hash detects that. See snip-subscribe(1).

%%CONTENT INPUT
Content, notes, and READMEs accept inline flags or corresponding --*-file paths. A path of - reads UTF-8 from standard input. The inline and file forms conflict. Commands that would launch an editor require a terminal and fail fast under automation.

    snip edit 79d92dea --content-file - --if-hash "$hash" <<'EOF'
    replacement content
    EOF

%%JSON EXAMPLES
List one folder recursively and stream results:

    snip --output jsonl list --folder Scripts

Search selected fields with bounded output:

    snip --output json search deploy --field title --field tag --limit 10

%%SAFETY
Use --force only with explicit authority to overwrite. delete is reversible; purge and gist delete are not. gist push --public and --new publish to GitHub, and visibility cannot be changed afterwards. subscribe pull --force discards local edits. Give a subscription the apply rule only when its source is trusted, because sync then writes whatever upstream publishes. For bulk direct filesystem writes, ensure no TUI is open and run snip doctor afterward.

Across multi-step writes, carry the newest fingerprint forward. Leave locked snippets and unknown TOML fields alone unless told otherwise. Never parse human tables or scrape package directory names for identity.

%%SEE ALSO
snip(1), snip-query(1), snip-create(1), snip-edit(1), snip-trash(1), snip-subscribe(1), sniplib(5)
