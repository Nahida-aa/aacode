# 桌面端与本地 server 的生命周期

事实来源：t3code 代码（`/home/aa/repos/ade_ls/learn_ls/t3code`）与本仓库 `packages/apps/desktop/src/local_server.rs`。

## t3code 的做法

### 启动：桌面端一定自己 spawn

- 入口：`apps/desktop/src/app/DesktopApp.ts:202-306` 的 `startLocalBackend`；
  `settings.localEnvironmentEnabled === false` 时直接返回，不启动任何 backend（`:225-228`）。
- 真正 fork：`apps/desktop/src/backend/DesktopBackendManager.ts:790-905`。用 Electron 可执行文件加
  `ELECTRON_RUN_AS_NODE=1` 跑 server 入口，bootstrap JSON 通过 fd3 传给子进程。
- **不复用外部 server 当 primary backend**：
  - home 被别的 server 持有所有权锁 → 弹框并退出桌面端，不接管、不 kill
    （`apps/desktop/src/backend/DesktopHomeOwner.ts:38-79, 94-136`）；
  - 端口被占 → 从默认端口往上扫可用端口后 spawn 自己的（`DesktopApp.ts:91-125`）；
  - 上次遗留的孤儿 backend → 启动时 SIGTERM，5s 后 SIGKILL 清掉，再 spawn 新的
    （`apps/desktop/src/backend/DesktopBackendRecovery.ts:138-164`）。
- 意外退出会指数退避重启（500ms→10s，`DesktopBackendManager.ts:1138-1200`）。

### 退出/重启：停的是“自己管理的那批”

- 对所有 pool 中自己 `makeBackendInstance` 出来的实例 `stop()`：
  `DesktopApp.ts:164-174` 的 `stopAllPoolInstances`；
  `DesktopBackendManager.ts:1198-1284` 的 `stop()` → `closeRun()` → scope 释放 →
  进程组 SIGTERM，5s 后 SIGKILL（`DEFAULT_BACKEND_TERMINATE_GRACE`）。
- Quit / Cmd-Q / SIGTERM / relaunch（`DesktopLifecycle.ts:154-249`）/ 更新安装
  （`DesktopUpdates.ts:940-971`）都走这条路径。
- 用户手动启动、未被 pool track 的 server 不在 pool 里，不会被 kill；若它持有 home 锁，
  桌面端反而弹框退出。

### 结论

**重启桌面 = 重启“它自己 spawn 并管理的 backend”**，不等于重启任意机器上/任意方式运行的
T3 Code server。home 被占用、本地环境被禁用时，桌面重启不涉及本地 server。

## 我们的做法（最小版，有意差异）

`packages/apps/desktop/src/local_server.rs:60`：

- 若引导文件有效且端口可达 → **直接复用已有 server**（`:61`），不接管、不 kill；
  这种情况下重启桌面端完全不会动那个 server，descriptor 也不会刷新。
- 否则才 spawn 本机 server：子进程带 `kill_on_drop(true)`，句柄存进 `CHILD`；
  应用退出 `App::drop → stop_local_server()` 调 `start_kill()`（`:94-99`）。
  这种情况下重启桌面端会杀掉旧的并拉起新的。

所以：**“重启桌面端”只有在 server 是本次桌面自己拉起的时候才等于“重启 server”。**

### 开发模式（dev 通道）

dev 构建与上面不同，目的是“永远连到这次构建的 server”，数据也和正式环境分开：

- **home**：所有状态（`settings.jsonc` / `server_id` / `server_token` / `local_server.json` /
  `server.json` / `server.lock`）都由一个 home 派生，优先级
  `--user-data-dir` > `$AACODE_HOME` > `{config_dir}/aacode`。桌面端拉起 server 时通过
  `AACODE_HOME` 传下去，保证两端看到同一份数据。
- **隔离**：`just dev` 把 home 指到仓库下的 `.aacode-dev/`（已 gitignore），不碰正式数据；
  多个 worktree 并行开发互不覆盖。
- **归属锁**：server 启动时对 `{home}/server.lock` 加独占 `flock`，同一 home 第二个 server
  直接拒绝启动并报出持有者 pid；进程崩溃时内核自动释放，不会留下陈旧锁。
- **dev 默认不复用**：`just dev` 由桌面端自己起 server（`--port=0`，不抢 19999）；
  若该 home 已有 server，会提示用 `just dev-attach` 复用或 `just stop` 停掉。
- **attach**：`just dev-attach`（`AACODE_ATTACH_LOCAL=1`）复用已有 server；找不到就报错，
  不会悄悄另起一个。
- **停止**：`just stop` 按 `local_server.json` 里的 pid 停掉本机 server
  （SIGTERM → 5s → SIGKILL）并删文件。
- 桌面端状态栏在 dev 下显示 server 版本与 pid（复用时标“复用本机 server”）。
- **崩溃恢复**：自己拉起的 dev server 意外退出时，桌面端自动重启（500ms → 1s 退避，
  最多 3 次，对齐 t3code 的 `STARTUP_FAILURE_RESTART_ATTEMPTS`），状态栏显示“正在重启”；
  复用/attach 的 server 不自动重启（可能是手动起的），超过上限后提示用 `just dev` 重新启动。

这个差异来自最小版设计（自动连接已有 server），见 `docs/plan/remote-minimal-design.md`。
如果要严格对齐 t3code，需要改 boot 行为：发现已有 server 时不复用，改为自己起一个或拒绝启动；
那会影响自动连接远端 server 的设计，目前没做。

## 环境名与设备类型从哪里来

server 启动算好写进 `ServerDescriptor`（`packages/apps/server/src/environment.rs`），
桌面端在握手时收到并存进 `connection.environment_label / environment_machine`：

- 名字：显式配置 → 友好机器名（PRETTY_HOSTNAME / hostnamectl --pretty / macOS scutil）
  → hostname（WSL 加后缀）→ `/etc/hostname` → `aacode`。
- 设备类型：显式配置 → WSL → DMI 虚拟化标记（cloud）→ 完整 chassis_type 映射表
  → 图形会话（desktop）→ linux。未知时客户端回退 `server` 图标。

## 怎么让新的 descriptor 生效

1. server 是桌面端拉起的：退出桌面端 → `stop_local_server()` 杀掉子进程 → 再次启动桌面端。
2. server 是手动/外部启动的：必须单独重启那个进程（比如杀掉 19999 端口上的进程再启动），
   光重启桌面端没用。
3. 只想临时改显示：给 server 进程设 `AACODE_SERVER_LABEL` / `AACODE_SERVER_MACHINE`。
