//! 同一个 home 只允许一个 server：启动时对 `{home}/server.lock` 加独占 flock。
//!
//! 用 flock 而不是「pid 文件 + 存活检查」：进程退出（含崩溃）时内核自动释放，
//! 不会留下陈旧锁。锁文件里的 pid 只用于报错时告诉用户是谁占着。

use std::path::{Path, PathBuf};

pub struct ServerLock {
    path: PathBuf,
    // 持有到进程结束，Drop 时解锁并删文件。
    _file: std::fs::File,
}

impl ServerLock {
    pub fn acquire(home: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(home)
            .map_err(|error| format!("创建 {} 失败: {error}", home.display()))?;
        let path = home.join("server.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| format!("打开 {} 失败: {error}", path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: flock 只对 fd 加咨询锁，不读写内存。
            let acquired =
                unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
            if !acquired {
                let owner = std::fs::read_to_string(&path).unwrap_or_default();
                let owner = owner.trim();
                let hint = if owner.is_empty() {
                    String::new()
                } else {
                    format!("（pid {owner}）")
                };
                return Err(format!(
                    "{} 已有 aacode-server 在运行{hint}。\n\
                     同一 home 只允许一个 server：先停掉它（just stop），\
                     或换一个 AACODE_HOME 再启动。",
                    home.display()
                ));
            }
        }

        // 持锁期间把 pid 写进文件，仅供排查/报错展示。
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut file_ref = &file;
            let _ = file_ref.set_len(0);
            let _ = file_ref.seek(SeekFrom::Start(0));
            let _ = write!(file_ref, "{}", std::process::id());
        }
        Ok(Self { path, _file: file })
    }
}

impl Drop for ServerLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
