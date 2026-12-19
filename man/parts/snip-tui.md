%%DESCRIPTION
Open the interactive terminal browser for the resolved library. It browses, previews, and edits snippets, and has panels for trash, Git, gists, subscriptions, themes, and key help. Plain snip opens it when run in an interactive terminal.

Bindings are loaded from keys.toml beside config.toml. Use snip keys list to inspect effective bindings and snip keys export to create an editable starting point. The TUI requires a terminal and fails fast when standard input or output is not interactive.

When the TUI starts, it goes through the subscriptions in the background, as snip subscribe sync does: each is left alone, checked, or updated according to its rule, or else to subscribe.update in config.toml. It waits for the Git check and an automatic pull, and is skipped while the repository has conflicts or an unfinished merge or rebase. Nothing is requested if every rule is manual. Progress is shown only in the sidebar and in the panel, and quitting never waits for the network.

A subscribed snippet is tagged [sub] in the preview, followed by where it comes from. With one selected in the list or the preview, u updates it, c checks it, D shows the diff against upstream, and o opens the source in a browser.

ctrl-f opens the panel for the selected snippet and for all subscriptions. It takes the same keys, with U and C for every subscription, and sets what happens on startup. New snippets can be created from a URL there, and an update can be reviewed as a diff; applying it writes exactly the version that was shown. Updating a locally modified snippet shows the diff first. See snip-subscribe(1).

%%EXAMPLES
Open the resolved library:

    snip tui

Open a named library with square bar caps for terminals without Powerline glyphs:

    snip --library ~/Work.sniplib --simplified-ui tui

%%SEE ALSO
snip(1), snip-keys(1), snip-subscribe(1), snip-theme(1), snip-keys(5), snip-theme(5)
