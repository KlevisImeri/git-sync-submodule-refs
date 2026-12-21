use anyhow::{Context, Result, bail};
use git_spawn::{CommandOutput, command::CommandExecutor};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use tokio::task::JoinSet;

/// Cap concurrent remote fetches below OpenSSH's default `MaxSessions` (10)
/// so repositories sharing an SSH `ControlMaster` connection do not exceed
/// the server's multiplexed channel limit.
pub const MAX_CONCURRENT_FETCHES: usize = 8;

const ACTIVE_GIT_STATES: &[&str] = &[
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
    "BISECT_LOG",
    "index.lock",
];

/// Keep exact argument order and bytes; do not use broad workflow shortcuts.
pub async fn command(repo: &Path, args: &[&str]) -> Result<CommandOutput> {
    let executor = CommandExecutor::new()
        .cwd(repo)
        .with_env("GIT_TERMINAL_PROMPT", "0");
    executor
        .execute_command_os_unchecked(args.iter().map(OsString::from).collect())
        .await
        .with_context(|| format!("{}: cannot execute git {}", repo.display(), args.join(" ")))
}

pub fn check(repo: &Path, args: &[&str], output: CommandOutput) -> Result<Vec<u8>> {
    if !output.success {
        bail!(
            "{}: git {} failed ({:?}):\n{}",
            repo.display(),
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub async fn bytes(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    check(repo, args, command(repo, args).await?)
}

pub async fn git(repo: &Path, args: &[&str]) -> Result<String> {
    String::from_utf8(bytes(repo, args).await?)
        .with_context(|| format!("{}: non-UTF-8 Git output is not supported", repo.display()))
}

/// Exit 1 is a documented negative predicate, not a generic command failure.
pub async fn predicate(repo: &Path, args: &[&str]) -> Result<bool> {
    let output = command(repo, args).await?;
    match output.exit_code {
        0 => Ok(true),
        1 => Ok(false),
        _ => {
            check(repo, args, output)?;
            unreachable!("unexpected exit status passed the success check")
        }
    }
}

pub async fn head(repo: &Path) -> Result<String> {
    Ok(git(repo, &["rev-parse", "--verify", "HEAD"])
        .await?
        .trim()
        .into())
}

/// Return any active/unfinished Git state markers present in `repo`'s git dir.
pub async fn active_git_states(repo: &Path) -> Result<Vec<&'static str>> {
    let raw_dir = git(repo, &["rev-parse", "--git-dir"]).await?;
    let git_dir = repo.join(raw_dir.strip_suffix('\n').unwrap_or(&raw_dir));
    Ok(ACTIVE_GIT_STATES
        .iter()
        .copied()
        .filter(|state| git_dir.join(state).exists())
        .collect())
}

/// Fetch all remotes across `paths` concurrently, bounded by `MAX_CONCURRENT_FETCHES`.
pub async fn fetch_all(paths: &[PathBuf]) -> Result<()> {
    let mut pending = paths.iter().cloned();
    let mut tasks = JoinSet::new();

    for path in pending.by_ref().take(MAX_CONCURRENT_FETCHES) {
        tasks.spawn(async move {
            git(&path, &["fetch", "--all", "--no-recurse-submodules"]).await?;
            Ok::<(), anyhow::Error>(())
        });
    }

    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(Ok(())) => {
                if let Some(path) = pending.next() {
                    tasks.spawn(async move {
                        git(&path, &["fetch", "--all", "--no-recurse-submodules"]).await?;
                        Ok::<(), anyhow::Error>(())
                    });
                }
            }
            Ok(Err(error)) => {
                tasks.abort_all();
                return Err(error);
            }
            Err(join_error) => {
                tasks.abort_all();
                return Err(join_error).context("Fetch task failed");
            }
        }
    }
    Ok(())
}
