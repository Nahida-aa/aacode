//! server 端项目注册表：项目 = 命名后的工作目录。
//!
//! 对齐 t3code：项目归 environment 所有，路径在 server 所在设备上解释。
//! 轻量 JSON 持久化，不需要 SQLite。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::protocol::{Project, ProjectEntry};

const MAX_ENTRIES: usize = 500;

#[derive(serde::Serialize, serde::Deserialize)]
struct ProjectStore {
    sequence: u64,
    projects: Vec<Project>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum StoredProjects {
    Versioned(ProjectStore),
    Legacy(Vec<Project>),
}

pub struct ProjectRegistry {
    path: PathBuf,
    projects: Mutex<std::collections::HashMap<String, Project>>,
    sequence: Mutex<u64>,
}

fn store_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_PROJECTS") {
        return Ok(PathBuf::from(path));
    }
    dirs::config_dir()
        .map(|dir| dir.join("aacode").join("projects.json"))
        .ok_or_else(|| "无法定位配置目录".into())
}

impl ProjectRegistry {
    pub fn load() -> Result<Self, String> {
        let path = store_path()?;
        let (projects, sequence) = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<StoredProjects>(&text)
                .map_err(|error| format!("解析 {} 失败: {error}", path.display()))?
            {
                StoredProjects::Versioned(store) => (
                    store.projects.into_iter()
                        .map(|project| (project.id.clone(), project))
                        .collect(),
                    store.sequence,
                ),
                StoredProjects::Legacy(items) => (
                    items.into_iter()
                        .map(|project| (project.id.clone(), project))
                        .collect(),
                    0,
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (HashMap::new(), 0),
            Err(error) => return Err(format!("读取 {} 失败: {error}", path.display())),
        };
        Ok(Self {
            path,
            projects: Mutex::new(projects),
            sequence: Mutex::new(sequence),
        })
    }

    fn persist(&self, projects: &std::collections::HashMap<String, Project>, sequence: u64) -> Result<(), String> {
        let mut items: Vec<_> = projects.values().cloned().collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        let store = ProjectStore { sequence, projects: items };
        let text = serde_json::to_string_pretty(&store)
            .map_err(|error| format!("序列化项目失败: {error}"))?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        let temp = self.path.with_extension("tmp");
        std::fs::write(&temp, text)
            .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
        std::fs::rename(&temp, &self.path)
            .map_err(|error| format!("重命名 {} 失败: {error}", self.path.display()))?;
        Ok(())
    }

    fn bump(&self) -> u64 {
        let mut sequence = self.sequence.lock().expect("sequence 锁被污染");
        *sequence += 1;
        *sequence
    }

    pub fn sequence(&self) -> u64 {
        *self.sequence.lock().expect("sequence 锁被污染")
    }

    pub fn list(&self) -> Vec<Project> {
        let projects = self.projects.lock().expect("projects 锁被污染");
        let mut items: Vec<_> = projects.values().cloned().collect();
        items.sort_by(|a, b| a.path.cmp(&b.path));
        items
    }

    pub fn get(&self, id: &str) -> Option<Project> {
        self.projects.lock().expect("projects 锁被污染").get(id).cloned()
    }

    /// path 必须是 server 所在设备上的绝对路径且真实存在。返回 (项目, 新 sequence)。
    pub fn add(&self, path: &str, title: Option<String>) -> Result<(Project, u64), String> {
        let pathbuf = PathBuf::from(path);
        if !pathbuf.is_absolute() || !pathbuf.is_dir() {
            return Err(format!("非法项目路径 {path}: 需要绝对路径且目录存在"));
        }
        let normalized = pathbuf.to_string_lossy().trim_end_matches('/').to_owned();
        let mut projects = self.projects.lock().expect("projects 锁被污染");
        if let Some(existing) = projects.values().find(|project| project.path == normalized) {
            return Ok((existing.clone(), self.sequence()));
        }
        let project = Project {
            id: format!("p{:x}", rand::random::<u64>()),
            path: normalized,
            title: title.unwrap_or_else(|| {
                pathbuf.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "project".into())
            }),
            created_at: now(),
            // 仓库摘要只在推送前临时探测，不进持久化数据。
            repository: None,
        };
        projects.insert(project.id.clone(), project.clone());
        let sequence = self.bump();
        self.persist(&projects, sequence)?;
        Ok((project, sequence))
    }

    /// 改标题；返回 (项目, 新 sequence)。
    pub fn update(&self, id: &str, title: String) -> Result<(Project, u64), String> {
        let mut projects = self.projects.lock().expect("projects 锁被污染");
        let project = projects.get_mut(id).ok_or_else(|| format!("未知项目: {id}"))?;
        project.title = title;
        let cloned = project.clone();
        let sequence = self.bump();
        self.persist(&projects, sequence)?;
        Ok((cloned, sequence))
    }

    /// 删除项目元数据（不动磁盘目录）；返回新 sequence。
    pub fn remove(&self, id: &str) -> Result<u64, String> {
        let mut projects = self.projects.lock().expect("projects 锁被污染");
        if projects.remove(id).is_none() {
            return Err(format!("未知项目: {id}"));
        }
        let sequence = self.bump();
        self.persist(&projects, sequence)?;
        Ok(sequence)
    }

    /// 导入会话时按 cwd 找项目；没有就自动建。返回 (项目, 是否新建, sequence)。
    pub fn ensure(&self, path: &str) -> Result<(Project, bool, u64), String> {
        let normalized = PathBuf::from(path).to_string_lossy().trim_end_matches('/').to_owned();
        if let Some(project) = self.list().into_iter().find(|project| project.path == normalized) {
            return Ok((project, false, self.sequence()));
        }
        let (project, sequence) = self.add(&normalized, None)?;
        Ok((project, true, sequence))
    }

    /// 浏览 server 所在设备的目录。
    pub fn browse(&self, path: &str) -> Result<(Vec<ProjectEntry>, bool), String> {
        let pathbuf = PathBuf::from(path);
        if !pathbuf.is_absolute() || !pathbuf.is_dir() {
            return Err(format!("非法目录 {path}: 需要绝对路径且目录存在"));
        }
        let mut entries = Vec::new();
        let mut truncated = false;
        for item in std::fs::read_dir(&pathbuf)
            .map_err(|error| format!("读取目录 {} 失败: {error}", pathbuf.display()))?
        {
            let item = item.map_err(|error| format!("读取目录项失败: {error}"))?;
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let kind = match item.file_type() {
                Ok(kind) if kind.is_dir() => "dir",
                Ok(kind) if kind.is_file() => "file",
                _ => "other",
            };
            entries.push(ProjectEntry {
                name,
                path: item.path().to_string_lossy().into_owned(),
                kind: kind.to_owned(),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        if entries.len() > MAX_ENTRIES {
            entries.truncate(MAX_ENTRIES);
            truncated = true;
        }
        Ok((entries, truncated))
    }
}

fn now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("{seconds}")
}
