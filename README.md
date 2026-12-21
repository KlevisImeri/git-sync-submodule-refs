# git-sync-submodule-refs

> [!WARNING]
> This tool is under active development and commits/pushes changes to your repositories. Review your commits first and use at your own risk.

Safely push submodule reference updates up a repository tree, or pull a clean tree onto its configured submodule branches.

## Use cases

### 1. Push submodule commits and update parent references

When you have committed changes inside one or more submodules and want to push everything and update every parent repository's submodule pointers in order:

```sh
git sync-submodule-refs
```

- Runs from anywhere inside the parent repository and covers all nested submodules (never walks above the current repo).
- Refuses to run if there are any uncommitted ordinary file changes, untracked files, conflicts, or unfinished Git operations anywhere in the tree.
- Pushes children before parents, commits updated submodule pointers, and pushes parents — without force-pushing or pulling.

### 2. Pull a clean tree onto configured `.gitmodules` branches

When switching machines, initializing a fresh clone (where submodules start in detached `HEAD`), or catching up with remote branch updates:

```sh
git sync-submodule-refs pull
```

- Verifies the root and every nested submodule have nothing to commit.
- Fetches all remotes and fast-forwards the root and every nested submodule onto its `branch` configured in `.gitmodules` (attaching local branches instead of leaving detached `HEAD`s).
- Refuses diverged branches and unpublished detached commits. Never commits or pushes.

## Install

### Fedora / DNF (RPM)

```sh
sudo dnf install https://github.com/KlevisImeri/git-sync-submodule-refs/releases/latest/download/git-sync-submodule-refs.x86_64.rpm
```

### From source (Cargo)

```sh
cargo install --git https://github.com/KlevisImeri/git-sync-submodule-refs.git --locked
```

Once installed on your `PATH`, Git automatically discovers `git sync-submodule-refs`.

## Optimizations

If your submodules use SSH remotes (such as `git@github.com:...`), enabling OpenSSH connection multiplexing in `~/.ssh/config` avoids repeating the full SSH handshake for every repository and makes multi-submodule syncs noticeably faster:

```sshconfig
Host github.com
  HostName github.com
  User git
  ControlMaster auto
  ControlPath ~/.ssh/cm-%C
  ControlPersist 5m
```

- `ControlMaster auto` reuses an existing SSH connection instead of opening a new one per repository.
- `ControlPath ~/.ssh/cm-%C` stores the temporary local control socket (if `~/.ssh` is tracked in Git, add `cm-*` to `~/.ssh/.gitignore`).
- `ControlPersist 5m` keeps the shared connection alive in the background for 5 minutes of idle time. To close it early (for example after switching networks/VPN), run `ssh -O exit github.com`.

## Documentation

For architecture, detailed behavior, safety guarantees, Lean formal verification, development, and releases, see [AGENTS.md](AGENTS.md) and [verification/README.md](verification/README.md).

## License

MIT — see [LICENSE](LICENSE).
