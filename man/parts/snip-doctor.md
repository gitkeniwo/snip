%%DESCRIPTION
Validate library manifests, semantic metadata, paths, content, and interrupted transaction state. The report includes checked snippets, checked trash entries, errors, warnings, pending transactions, repairs, and an overall ok flag.

Beyond what an ordinary scan checks, doctor also verifies timestamps, gist records and their pushed digests, the tag registry, duplicate snippet UUIDs, canonical package names, and folder portability. Trash entries are validated like live packages, including entries snip trash skips because trash.toml or package/ is missing.

Portability warnings cover names that are distinct here but merge or fail on another filesystem: sibling names that differ only in case, sibling names that differ only in Unicode composition (NFC versus NFD), Windows device names such as CON or LPT1 with or without an extension, and names ending in a dot or space. These are warnings, not errors, and do not change ok. Ordinary scans keep structurally safe content readable when only semantic timestamps or remote metadata are malformed; doctor reports those integrity errors and sets ok to false.

With --repair, snip finishes or rolls back interrupted staged writes. It does not invent missing snippet content or bypass ordinary validation failures.

%%EXAMPLES
Check the resolved library and emit a machine-readable report:

    snip --output json doctor

Repair interrupted transactions in a specific library:

    snip --library ~/Notes.sniplib doctor --repair

%%SEE ALSO
snip(1), snip-init(1), snip-edit(1), sniplib(5)
