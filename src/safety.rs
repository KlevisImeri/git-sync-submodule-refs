//! Pure change classification, shared by the CLI and the Lean translation.

pub enum ChangeStatus {
    Unmodified,
    Modified,
    Other,
}

fn status_allowed(status: ChangeStatus) -> bool {
    match status {
        ChangeStatus::Unmodified | ChangeStatus::Modified => true,
        ChangeStatus::Other => false,
    }
}

pub fn allowed_change(is_submodule: bool, index: ChangeStatus, worktree: ChangeStatus) -> bool {
    is_submodule && status_allowed(index) && status_allowed(worktree)
}

/// A failed check cannot be cleared by a later successful check.
pub enum Validation {
    Passed,
    Failed,
}

impl Validation {
    pub fn check(self, accepted: bool) -> Self {
        match self {
            Self::Passed if accepted => Self::Passed,
            _ => Self::Failed,
        }
    }

    pub fn passed(&self) -> bool {
        matches!(self, Self::Passed)
    }
}

/// A staged reference must either be unchanged or match the current checkout.
pub fn staged_reference_allowed(
    index_matches_recorded: bool,
    index_matches_checkout: bool,
) -> bool {
    index_matches_recorded || index_matches_checkout
}

fn is_unmodified(status: ChangeStatus) -> bool {
    match status {
        ChangeStatus::Unmodified => true,
        ChangeStatus::Modified | ChangeStatus::Other => false,
    }
}

/// Pull refuses all ordinary-file edits and all staged changes; only an unstaged
/// submodule reference difference is allowed.
pub fn pull_allowed_change(
    is_submodule: bool,
    index: ChangeStatus,
    worktree: ChangeStatus,
) -> bool {
    is_submodule && is_unmodified(index) && status_allowed(worktree)
}

/// Fast-forward pull accepts linear ancestry (behind, same, or ahead) and rejects divergence.
pub fn fast_forward_allowed(behind_or_same: bool, ahead_or_same: bool) -> bool {
    behind_or_same || ahead_or_same
}

/// Switching branches is safe when on a named branch or when a detached HEAD
/// is reachable from an existing ref.
pub fn branch_switch_safe(on_named_branch: bool, detached_reachable: bool) -> bool {
    on_named_branch || detached_reachable
}
