%%DESCRIPTION
Keep a fragment up to date with a text file at a remote URL. The file is stored in the library like any other fragment, so it is searchable, has history in Git, and works offline, but its content is read-only: snip edit refuses to change it, with or without --force. Titles, notes, the README, tags, and the folder stay editable.

add creates a snippet from a link and attach does the same for an existing snippet with one fragment. Both accept the link from the browser: a GitHub file page, a raw GitHub link, a gist, or any other https:// URL that returns text. A link pinned to one commit is changed to follow the latest version, with a note. A gist with several files needs --file. Web pages, binary files, empty files, and files above 1 MiB are refused.

status reports what is known locally: current, update available, edited locally, or problem upstream. --check asks upstream first. diff shows how upstream's version differs from the local content. detach stops following the URL and leaves an ordinary snippet with the same content.

pull updates now, whatever the update rules say. It refuses content that was modified locally, for instance through a symlink, and locked snippets; --force replaces the content in both cases. sync follows each subscription's update rule: manual leaves it alone, check reports that an update is available, and apply writes it. sync always skips locked and locally modified snippets. rule sets one subscription's rule, inherit makes it follow the subscribe.update config key, and the default is check.

If upstream is missing or returns something unusable, the local content stays and the subscription is reported as a problem. Being offline changes nothing. The URL and a digest of the content are recorded in snippet.toml; everything else, such as the time of the last check, is kept in .snip/cache outside Git. Checking therefore never dirties a Git working tree.

A subscribed snippet cannot be published with snip gist.

%%SYMBOLIC LINKS
Updates keep the paths of the package and of the fragment file, so a symbolic link to the file, as printed by snip path, continues to work. Retitling or moving the snippet, renaming its folder, running snip organize, and changing the fragment's language do change these paths and break links to the file.

%%TRANSPORT
Files are fetched with curl, without reading ~/.curlrc and only over HTTPS. A GitHub file that is not publicly visible is fetched with the gh CLI when it is installed and logged in. At most four requests run at once.

SNIP_CURL_BIN and SNIP_GH_BIN override the two executables.

%%OUTPUT
pull and sync emit one result per subscription with id, title, folder, url, action, and state, and, where they apply, reason, message, and hint. action is updated, unchanged, update_available, skipped, or failed. state is current, update, edited, or problem. reason is manual, locked, edited, already_matches, upstream_changed, local_changed, upstream_problem, unreachable, cancelled, or error. With --output json the result is an array; with jsonl each line is printed as soon as it is known.

%%EXIT STATUS
pull exits with an error if any subscription could not be updated: the code in snip(1) that fits the failures when they are all of one kind, such as 4 for local modifications or a lock and 3 for a missing file, and 1 otherwise. Subscriptions that succeeded stay updated.

sync exits 0 even if individual subscriptions fail, so that a hook is not interrupted by a missing network. Failures are in the results and on standard error.

%%EXAMPLES
Subscribe to an agent skill and link it where the agent looks for it:

    snip subscribe add https://github.com/o/r/blob/main/skills/audit/SKILL.md --folder Skills
    mkdir -p ~/.claude/skills/audit
    ln -s "$(snip path audit --fragment 1)" ~/.claude/skills/audit/SKILL.md

Review an update, then apply it:

    snip subscribe status --check
    snip subscribe diff audit
    snip subscribe pull audit

Update everything whose rule is apply at the start of each Claude Code session, in ~/.claude/settings.json:

    {
      "hooks": {
        "SessionStart": [
          { "hooks": [{ "type": "command", "command": "snip subscribe sync" }] }
        ]
      }
    }

%%SEE ALSO
snip(1), snip-edit(1), snip-query(1), snip-gist(1), snip-config(5), sniplib(5), snip-agents(7)
