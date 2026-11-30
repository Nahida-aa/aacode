//! 仓库与 git worktree 的领域层。
//!
//! 只做两件事：探测项目所在仓库的摘要（供 UI 决定是否显示 worktree 入口、
//! 列出可作 base 的分支），以及创建 linked worktree。git 命令走 aa-stack 的
//! `aa_git`，目录创建走 `aa_fs`；不依赖 iced / server / 协议传输。

use std::path::{Path, PathBuf};

use aa_fs::{CreateOptions, Fs};
use aacode_contracts::RepositorySummary;

/// Zed `git.worktree_directory` 的默认值：仓库旁边的 `worktrees` 目录。
const WORKTREE_DIRECTORY: &str = "worktrees";

/// 探测 `path` 所在的 git 仓库；不在仓库内返回 None。
///
/// 默认分支取 `origin/HEAD`，没有远端时回退当前分支（Zed 同样以远端 HEAD
/// 作为 worktree 的默认 base）。
pub async fn repository_summary(path: &Path) -> Option<RepositorySummary> {
    let repo = aa_git::Repository::discover(path).await.ok()?;
    let current_branch = repo.current_branch().await.ok()?;
    let default_branch = repo
        .run(&[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .await
        .ok()
        // "origin/main" → "main"；某些配置下直接就是分支名。
        .and_then(|name| name.rsplit('/').next().map(str::to_owned))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| current_branch.clone());
    // 主检出的 git-dir 就是 common-dir；linked worktree 的 git-dir 在
    // `.git/worktrees/<name>` 下，两者不同。
    let git_dir = repo.run(&["rev-parse", "--absolute-git-dir"]).await.ok();
    let common_dir = repo
        .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .await
        .ok();
    Some(RepositorySummary {
        root: repo.root().to_string_lossy().into_owned(),
        default_branch,
        current_branch,
        is_linked_worktree: matches!((git_dir, common_dir), (Some(a), Some(b)) if a != b),
    })
}

/// 在 `project_path` 所在仓库创建一个 linked worktree，返回新工作树目录。
///
/// 目录对齐 Zed `git.worktree_directory` 默认值（`../worktrees`）：
/// `<仓库父目录>/worktrees/<仓库名>/<name>`，多仓库并排时不会撞名。
/// 新建分支 `name`，基于 `base_branch`（空 = HEAD）。
pub async fn create_linked_worktree(
    project_path: &str,
    name: &str,
    base_branch: &str,
) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("worktree 名不能为空".into());
    }
    // 名字同时是目录名和分支名：不允许路径分隔符，否则会跳出 worktrees 目录。
    if name.contains(['/', '\\']) || name == "." || name == ".." {
        return Err(format!("非法 worktree 名: {name}"));
    }
    let repo = aa_git::Repository::discover(Path::new(project_path))
        .await
        .map_err(|error| format!("{project_path} 不是 git 仓库: {error}"))?;
    let root = repo.root().to_path_buf();
    let repo_name = root
        .file_name()
        .map(|dir| dir.to_string_lossy().into_owned())
        .ok_or_else(|| format!("仓库根目录缺少目录名: {}", root.display()))?;
    let parent = root
        .parent()
        .ok_or_else(|| format!("仓库根目录没有父目录: {}", root.display()))?;
    let worktree = parent.join(WORKTREE_DIRECTORY).join(repo_name).join(name);
    if worktree.exists() {
        return Err(format!("{} 已存在", worktree.display()));
    }
    // `git worktree add` 不会创建中间的 `worktrees/<仓库名>` 目录。
    let fs = aa_fs::RealFs::new();
    fs.create_dir(
        worktree.parent().unwrap_or(&worktree),
        CreateOptions {
            recursive: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|error| format!("创建 {} 失败: {error}", worktree.display()))?;
    let worktree_path = worktree.to_string_lossy().into_owned();
    let base = if base_branch.trim().is_empty() {
        "HEAD"
    } else {
        base_branch.trim()
    };
    repo.run(&["worktree", "add", "-b", name, "--", &worktree_path, base])
        .await
        .map_err(|error| format!("git worktree add 失败: {error}"))?;
    Ok(worktree)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个带一次提交的临时仓库，配置好提交身份。
    async fn temp_repo(dir: &Path) {
        let repo = aa_git::Repository::init(dir).await.unwrap();
        repo.run(&["config", "user.email", "test@example.com"])
            .await
            .unwrap();
        repo.run(&["config", "user.name", "Test"]).await.unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        repo.run(&["add", "-A"]).await.unwrap();
        repo.run(&["commit", "-m", "initial"]).await.unwrap();
    }

    #[test]
    fn creates_worktree_with_branch_and_detects_it_as_linked() {
        futures::executor::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let repo_dir = dir.path().join("demo");
            temp_repo(&repo_dir).await;

            let base = aa_git::Repository::open(&repo_dir)
                .current_branch()
                .await
                .unwrap();
            let path = create_linked_worktree(&repo_dir.to_string_lossy(), "nimble-sky", &base)
                .await
                .unwrap();
            assert_eq!(
                path,
                dir.path()
                    .join(WORKTREE_DIRECTORY)
                    .join("demo")
                    .join("nimble-sky")
            );
            assert!(path.join("a.txt").is_file());

            let repo = aa_git::Repository::discover(&path).await.unwrap();
            assert_eq!(repo.current_branch().await.unwrap(), "nimble-sky");

            let summary = repository_summary(&path).await.expect("新 worktree 也是仓库");
            assert_eq!(summary.current_branch, "nimble-sky");
            // 没有远端时默认分支回退当前分支。
            assert_eq!(summary.default_branch, "nimble-sky");
            assert!(summary.is_linked_worktree, "新建的应是 linked worktree");

            // 原仓库仍是主检出。
            let main = repository_summary(&repo_dir).await.unwrap();
            assert!(!main.is_linked_worktree);
        });
    }

    #[test]
    fn rejects_bad_names() {
        futures::executor::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            temp_repo(dir.path()).await;

            for name in ["", "  ", "..", "../escape", "feature/../escape"] {
                assert!(
                    create_linked_worktree(&dir.path().to_string_lossy(), name, "")
                        .await
                        .is_err(),
                    "{name:?} 应被拒绝"
                );
            }
        });
    }

    #[test]
    fn non_repository_has_no_summary() {
        futures::executor::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            assert!(repository_summary(dir.path()).await.is_none());
        });
    }
}
