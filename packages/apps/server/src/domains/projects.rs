//! 项目与 worktree：列表、增删改、目录浏览、新建 linked worktree。

use std::path::Path;

use aacode_contracts::{
    Project, ProjectAddRequest, ProjectBrowseRequest, ProjectEntries, ProjectRemoveRequest,
    ProjectUpdateRequest, ResourceKind, ResponseError, ShellEvent, WorktreeCreateRequest,
    WorktreeCreated,
};
use aacode_rpc::method::{
    ProjectAdd, ProjectBrowse, ProjectList, ProjectRemove, ProjectUpdate, WorktreeCreate,
};
use aacode_worktree::{create_linked_worktree, repository_summary};

use super::{Ctx, Handler, not_found};
use crate::state::{publish_project, publish_shell};

impl Handler for ProjectList {
    async fn handle(ctx: &Ctx<'_>, _request: ()) -> Result<Vec<Project>, ResponseError> {
        // picker 用：**全部**登记过的项目（含已移出侧边栏的），
        // 客户端自己减去当前打开的项目就是「Recently Opened」。
        Ok(with_repositories(ctx.state.projects.list()).await)
    }
}

impl Handler for ProjectAdd {
    async fn handle(ctx: &Ctx<'_>, request: ProjectAddRequest) -> Result<(), ResponseError> {
        let project = ctx
            .state
            .projects
            .add(&request.path, request.title)
            .map_err(ResponseError::rejected)?;
        publish_project(ctx.state, project).await;
        Ok(())
    }
}

impl Handler for ProjectUpdate {
    async fn handle(ctx: &Ctx<'_>, request: ProjectUpdateRequest) -> Result<(), ResponseError> {
        let project = ctx
            .state
            .projects
            .update(&request.id, request.title)
            .map_err(ResponseError::rejected)?;
        publish_project(ctx.state, project).await;
        Ok(())
    }
}

impl Handler for WorktreeCreate {
    async fn handle(
        ctx: &Ctx<'_>,
        request: WorktreeCreateRequest,
    ) -> Result<WorktreeCreated, ResponseError> {
        let Some(source) = ctx.state.projects.get(&request.project_id) else {
            return Err(not_found(ResourceKind::Project, request.project_id));
        };
        let worktree = create_linked_worktree(&source.path, &request.name, &request.base_branch)
            .await
            .map_err(ResponseError::rejected)?;
        let title = request.name.trim().to_owned();
        let project = ctx
            .state
            .projects
            .add(&worktree.to_string_lossy(), Some(title))
            .map_err(ResponseError::rejected)?;
        // 其它客户端靠壳流里的 project.updated 更新项目表；发起方拿应答
        // 切过去并新建会话（应答只发给它，天然就是 origin）。
        publish_project(ctx.state, project.clone()).await;
        Ok(WorktreeCreated { project })
    }
}

impl Handler for ProjectRemove {
    async fn handle(ctx: &Ctx<'_>, request: ProjectRemoveRequest) -> Result<(), ResponseError> {
        ctx.state
            .projects
            .close(&request.id)
            .map_err(ResponseError::rejected)?;
        publish_shell(
            ctx.state,
            ShellEvent::ProjectRemoved {
                project_id: request.id,
            },
        );
        Ok(())
    }
}

impl Handler for ProjectBrowse {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ProjectBrowseRequest,
    ) -> Result<ProjectEntries, ResponseError> {
        let (entries, truncated) = ctx
            .state
            .projects
            .browse(&request.path)
            .map_err(ResponseError::rejected)?;
        Ok(ProjectEntries { entries, truncated })
    }
}

/// 补上仓库摘要（分支 / worktree 随时会变，不落盘，每次下发前重新探测）。
pub(super) async fn with_repositories(mut projects: Vec<Project>) -> Vec<Project> {
    for project in projects.iter_mut() {
        project.repository = repository_summary(Path::new(&project.path)).await;
    }
    projects
}
