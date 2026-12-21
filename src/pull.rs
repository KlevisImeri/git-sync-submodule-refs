use crate::{
    ValidationReport,
    git::{bytes, command, git, head, predicate},
    head_has_remote_tag, modules, parse, safety, workflow,
};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

struct PullRepo {
    path: PathBuf,
    module_paths: Vec<String>,
    current_branch: Option<String>,
    target_branch: String,
    is_root: bool,
}

struct PullTarget {
    remote_ref: String,
    local_branch_exists: bool,
}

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

async fn check_clean_repo(
    path: &Path,
    module_paths: &[String],
    errors: &mut ValidationReport,
) -> Result<()> {
    for state in ACTIVE_GIT_STATES {
        let state_path = git(path, &["rev-parse", "--git-path", state]).await?;
        if path
            .join(state_path.strip_suffix('\n').unwrap_or(&state_path))
            .exists()
        {
            errors.reject(format!(
                "{}: unfinished or active Git operation ({state})",
                path.display()
            ));
        }
    }
    let status = bytes(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
    .await?;
    for entry in parse::status(&status)
        .with_context(|| format!("{}: cannot inspect working tree", path.display()))?
    {
        let is_module = module_paths.iter().any(|p| p == &entry.path);
        if !safety::pull_allowed_change(is_module, entry.index.into(), entry.worktree.into()) {
            errors.reject(format!(
                "{}: uncommitted work: {:?} ({:?}/{:?})",
                path.display(),
                entry.path,
                entry.index,
                entry.worktree
            ));
        }
    }
    Ok(())
}

async fn gitmodules_branches(repo: &Path) -> Result<BTreeMap<String, Option<String>>> {
    let gitmodules = repo.join(".gitmodules");
    if !gitmodules.exists() {
        return Ok(BTreeMap::new());
    }
    let args = [
        "config",
        "--file",
        ".gitmodules",
        "--null",
        "--get-regexp",
        "^submodule\\.",
    ];
    let output = command(repo, &args).await?;
    if output.exit_code == 1 && output.stdout.is_empty() {
        return Ok(BTreeMap::new());
    }
    let raw = crate::git::check(repo, &args, output)?;
    parse::gitmodules_branches(&raw)
        .with_context(|| format!("{}: cannot parse .gitmodules", repo.display()))
}

async fn inspect_pull(
    path: &Path,
    configured_branch: Option<String>,
    repos: &mut Vec<PullRepo>,
    errors: &mut ValidationReport,
) -> Result<()> {
    let top = git(path, &["rev-parse", "--show-toplevel"]).await?;
    if Path::new(top.strip_suffix('\n').unwrap_or(&top))
        .canonicalize()
        .with_context(|| format!("Cannot resolve repository {}", path.display()))?
        != path.canonicalize()?
    {
        bail!("{}: submodule is not initialized", path.display());
    }
    head(path).await?;
    let mods = modules(path).await?;
    let module_paths: Vec<String> = mods.iter().map(|m| m.path.clone()).collect();
    check_clean_repo(path, &module_paths, errors).await?;

    let branch_args = ["symbolic-ref", "--quiet", "--short", "HEAD"];
    let current_branch = if predicate(path, &branch_args).await? {
        Some(git(path, &branch_args).await?.trim().to_owned())
    } else {
        None
    };

    let is_root = configured_branch.is_none();
    let target_branch = match configured_branch {
        Some(branch) => Some(branch),
        None => {
            if current_branch.is_none() {
                errors.reject(format!(
                    "{}: root repository is on a detached HEAD; check out a branch first",
                    path.display()
                ));
            }
            current_branch.clone()
        }
    };

    if let Some(target) = &target_branch {
        repos.push(PullRepo {
            path: path.to_owned(),
            module_paths,
            current_branch,
            target_branch: target.clone(),
            is_root,
        });
    }

    let branch_map = if mods.is_empty() {
        BTreeMap::new()
    } else {
        gitmodules_branches(path).await?
    };

    for module in &mods {
        let child = path.join(&module.path);
        if !child.join(".git").exists() {
            errors.reject(format!("{}: submodule is not initialized", child.display()));
            continue;
        }
        let child_branch = match branch_map.get(&module.path).and_then(|b| b.as_deref()) {
            Some(".") => match &target_branch {
                Some(parent_branch) => parent_branch.clone(),
                None => {
                    errors.reject(format!(
                        "{}: .gitmodules branch '.' requires parent to be on a branch",
                        child.display()
                    ));
                    continue;
                }
            },
            Some(branch) => branch.to_owned(),
            None => {
                errors.reject(format!(
                    "{}: no branch configured in .gitmodules (set submodule.<name>.branch)",
                    child.display()
                ));
                continue;
            }
        };
        if let Err(e) = Box::pin(inspect_pull(&child, Some(child_branch), repos, errors)).await {
            errors.reject(format!("{e:#}"));
        }
    }

    Ok(())
}

async fn pull_tree(root: &Path) -> Result<Vec<PullRepo>> {
    let mut repos = Vec::new();
    let mut errors = ValidationReport::new();
    if let Err(e) = inspect_pull(root, None, &mut repos, &mut errors).await {
        errors.reject(format!("{e:#}"));
    }
    errors.finish()?;
    Ok(repos)
}

async fn check_not_diverged(path: &Path, local_ref: &str, remote_ref: &str) -> Result<()> {
    let behind_or_same = predicate(
        path,
        &["merge-base", "--is-ancestor", local_ref, remote_ref],
    )
    .await?;
    let ahead_or_same = predicate(
        path,
        &["merge-base", "--is-ancestor", remote_ref, local_ref],
    )
    .await?;
    if !safety::fast_forward_allowed(behind_or_same, ahead_or_same) {
        bail!(
            "{}: '{local_ref}' has diverged from '{remote_ref}'; reconcile manually",
            path.display()
        );
    }
    Ok(())
}

async fn preflight_target(repo: &PullRepo) -> Result<PullTarget> {
    let path = &repo.path;
    let target = &repo.target_branch;

    if repo.is_root {
        let remote = git(
            path,
            &["config", "--get", &format!("branch.{target}.remote")],
        )
        .await?;
        if remote.trim() == "." || remote.trim().is_empty() {
            bail!("{}: branch must track a remote repository", path.display());
        }
        let remote_ref = git(path, &["rev-parse", "--symbolic-full-name", "@{upstream}"])
            .await
            .with_context(|| format!("{}: branch '{target}' has no upstream", path.display()))?
            .trim()
            .to_owned();
        check_not_diverged(path, "HEAD", &remote_ref).await?;
        return Ok(PullTarget {
            remote_ref,
            local_branch_exists: true,
        });
    }

    let local_ref = format!("refs/heads/{target}");
    let local_branch_exists =
        predicate(path, &["show-ref", "--verify", "--quiet", &local_ref]).await?;

    let remote_ref = if local_branch_exists
        && predicate(
            path,
            &["rev-parse", "--verify", &format!("{target}@{{upstream}}")],
        )
        .await?
    {
        let remote = git(
            path,
            &["config", "--get", &format!("branch.{target}.remote")],
        )
        .await?;
        if remote.trim() == "." || remote.trim().is_empty() {
            bail!(
                "{}: branch '{target}' must track a remote repository",
                path.display()
            );
        }
        git(
            path,
            &[
                "rev-parse",
                "--symbolic-full-name",
                &format!("{target}@{{upstream}}"),
            ],
        )
        .await?
        .trim()
        .to_owned()
    } else {
        let candidate = format!("refs/remotes/origin/{target}");
        if !predicate(path, &["rev-parse", "--verify", &candidate]).await? {
            bail!(
                "{}: remote branch 'origin/{target}' not found",
                path.display()
            );
        }
        candidate
    };

    if local_branch_exists {
        check_not_diverged(path, &local_ref, &remote_ref).await?;
    }

    let detached_reachable = if repo.current_branch.is_none() {
        !git(
            path,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "--contains=HEAD",
                "refs/heads/",
                "refs/remotes/",
            ],
        )
        .await?
        .trim()
        .is_empty()
            || head_has_remote_tag(path).await?
    } else {
        false
    };
    if !safety::branch_switch_safe(repo.current_branch.is_some(), detached_reachable) {
        bail!(
            "{}: detached HEAD has unpublished commits that would be orphaned by switching to '{target}'",
            path.display()
        );
    }

    Ok(PullTarget {
        remote_ref,
        local_branch_exists,
    })
}

/// Trusted effect boundary for the translated `PullWorkflow` controller.
struct PullBoundary {
    root: PathBuf,
    repos: Vec<PullRepo>,
    targets: Vec<Option<PullTarget>>,
}

impl PullBoundary {
    async fn validate(&self) -> Result<()> {
        let current = pull_tree(&self.root).await?;
        if current.len() != self.repos.len()
            || current
                .iter()
                .zip(&self.repos)
                .any(|(a, b)| a.path != b.path)
        {
            bail!("Repository tree changed during execution");
        }
        for (parent, repo) in self.repos.iter().enumerate() {
            for module_path in &repo.module_paths {
                let child_path = repo.path.join(module_path);
                let child = self
                    .repos
                    .iter()
                    .position(|r| r.path == child_path)
                    .context("Repository tree is missing a child")?;
                if !workflow::parent_before_child(parent, child) {
                    bail!("Repository order is not parent-first");
                }
            }
        }
        Ok(())
    }

    async fn fetch(&self, index: usize) -> Result<()> {
        git(
            &self.repos[index].path,
            &["fetch", "--all", "--no-recurse-submodules"],
        )
        .await?;
        Ok(())
    }

    async fn preflight(&mut self, index: usize) -> Result<()> {
        let target = preflight_target(&self.repos[index]).await?;
        self.targets[index] = Some(target);
        Ok(())
    }

    async fn revalidate(&self, index: usize) -> Result<()> {
        let path = &self.repos[index].path;
        let mods = modules(path).await?;
        let module_paths: Vec<String> = mods.iter().map(|m| m.path.clone()).collect();
        let mut errors = ValidationReport::new();
        check_clean_repo(path, &module_paths, &mut errors).await?;
        errors.finish()
    }

    async fn apply(&self, index: usize) -> Result<()> {
        let repo = &self.repos[index];
        let target = self.targets[index]
            .as_ref()
            .context("No preflighted pull target")?;
        let path = &repo.path;
        let branch = &repo.target_branch;
        let before = head(path).await?;

        if repo.is_root {
            git(path, &["merge", "--ff-only", &target.remote_ref]).await?;
        } else if target.local_branch_exists {
            if repo.current_branch.as_deref() != Some(branch.as_str()) {
                git(path, &["checkout", branch]).await?;
            }
            git(path, &["merge", "--ff-only", &target.remote_ref]).await?;
        } else {
            git(
                path,
                &["checkout", "-b", branch, "--track", &target.remote_ref],
            )
            .await?;
        }

        let after = head(path).await?;
        if before != after {
            println!(
                "Updated {} ({branch}: {} -> {})",
                path.display(),
                &before[..7],
                &after[..7]
            );
        } else if repo.current_branch.as_deref() != Some(branch.as_str()) {
            println!("Attached {} to {branch} ({})", path.display(), &after[..7]);
        } else {
            println!("Up to date: {} ({branch})", path.display());
        }
        Ok(())
    }

    async fn execute(&mut self, phase: workflow::PullPhase, index: usize) -> Result<()> {
        use workflow::PullPhase;
        match phase {
            PullPhase::Validate => self.validate().await,
            PullPhase::Fetch => self.fetch(index).await,
            PullPhase::Preflight => self.preflight(index).await,
            PullPhase::Revalidate => self.revalidate(index).await,
            PullPhase::Apply => self.apply(index).await,
            PullPhase::Done | PullPhase::Failed => bail!("Terminal workflow has no Git operation"),
        }
    }
}

pub async fn run(root: &Path) -> Result<()> {
    println!(
        "Validating {} and all nested submodules for pull...",
        root.display()
    );
    let repos = pull_tree(root).await?;
    let total = repos.len();
    let mut state = workflow::PullWorkflow::new(total);
    let mut boundary = PullBoundary {
        root: root.to_owned(),
        repos,
        targets: (0..total).map(|_| None).collect(),
    };
    let mut failure = None;
    loop {
        match state.phase {
            workflow::PullPhase::Done => break,
            workflow::PullPhase::Failed => {
                return Err(failure.context("Workflow rejected its state")?);
            }
            _ => {}
        }
        match boundary.execute(state.phase, state.cursor).await {
            Ok(()) => state = state.respond(true),
            Err(error) => {
                state = state.respond(false);
                failure = Some(error);
            }
        }
    }
    println!("All repositories are up to date on their configured branches.");
    Ok(())
}
