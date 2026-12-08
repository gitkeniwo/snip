%%DESCRIPTION
Run Git backup operations scoped to the resolved library. clone fetches a library from a remote without resolving an existing one; --gh clones through the GitHub CLI and --set-default records the clone as default_library. status reports the branch, upstream, ahead and behind counts, uncommitted changes, and conflicts. init is idempotent. commit stages and commits library content. backup commits when dirty and pushes when ahead. push retries a push without committing, fetch updates remote-tracking refs, and pull fetches and merges the configured upstream.

CLI Git commands disable credential prompts and fail fast. They never switch branches. Use --ff-only with pull to reject divergence instead of creating a merge commit.

%%EXAMPLES
Initialize Git and commit the current library:

    snip git init
    snip git commit -m "Back up snippets"

Fetch remote status without changing worktree files, then make an idempotent backup:

    snip git fetch
    snip git backup

Restore a backed-up library on another machine and make it the default:

    snip git clone OWNER/Notes.sniplib --gh --set-default

%%SEE ALSO
snip(1), snip-init(1), snip-doctor(1), snip-config(5), sniplib(5)
