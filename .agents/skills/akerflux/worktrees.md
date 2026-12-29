# Akerflux: worktrees for subagents

Use one when children change the same repository at the same time.

- `af new CONNECTOR "Title" --worktree NAME "Assignment"` gives the child a Git worktree and a branch, both called NAME, in the Akerflux profile. It starts at the commit you have checked out, so commit first what the child needs. The output has the path. The child is told to commit there. A branch that exists already is refused.
- Before the first worktree of a project, ask the user once whether agents in worktrees may write to the main checkout. Save the answer with `af worktree protect on` (they may not) or `af worktree protect off`. The answer is kept for the project, and `af skill show subagents` shows it. With `on`, the system refuses their writes there; you are not affected, and only the user can turn it off again.
- `af worktree` lists them with what is not merged yet. Merge the branch, then `af rm ID`. Akerflux removes the worktree and its branch once its chat is deleted, every commit is in the branch it started from (or its upstream) and no file is changed. Files that Git ignores go with it. `af worktree rm NAME` does the same at once.
- Only the user can discard unmerged or uncommitted work, in the project settings. A new child with the same `--worktree NAME` goes on with the worktree of a deleted one.
- `af worktree clean` lists build folders in worktrees that are unused for 14 days (`--days N`). It deletes them only with `--remove`. This frees most of the disk space without touching any work.
- Do not run `git worktree remove` or `git worktree prune` for these, and leave worktrees alone that `af worktree` does not list.
