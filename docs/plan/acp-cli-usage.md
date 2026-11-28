# aacode-cli：ACP 客户端使用说明

> 状态：2026-11-29。aacode 是**纯 ACP 客户端**，不内嵌自研 agent。
> 自研 agent 是独立项目 `aa-agent-cli`，以普通 ACP server 身份接入。

## 1. 启动

```bash
# 连 opencode 的 ACP server（稳定版 ACP v1）
aacode-cli acp "opencode acp"

# 连自写的 v2 agent（stdio）
aacode-cli acp ./target/debug/examples/permission_agent
```

进入交互模式后：

- 输入一行 = 发一条 prompt
- `/exit` 或 `/quit` 退出
- Ctrl-C = 请求取消当前回合（发协议级 `session/cancel`，不杀进程）
- 权限请求会显示选项，按数字选择；其它输入 = 拒绝

## 2. 参数

| 参数 | 作用 |
|---|---|
| `--cwd <PATH>` | 子进程工作目录（与 ACP session cwd 是两个东西） |
| `--env K=V` | 传给子进程的环境变量，可重复 |
| `--env-clear` | 不继承当前环境变量，只保留 `--env` |
| `--no-process-group` | 关闭独立进程组（不推荐：wrapper 可能残留 agent） |
| `--session NAME` | 恢复/保存本地会话记录 |
| `--` | 之后的内容全部当作 prompt |

## 3. 会话恢复

```bash
# 第一次：发消息，agent 报告 session id 后自动存本地
aacode-cli acp --session demo "opencode acp"

# 之后：恢复历史并继续
aacode-cli acp --session demo "opencode acp"
```

记录存在 `$AACODE_SESSIONS/<name>.json`，否则 `{config_dir}/aacode/sessions/<name>.json`：

```json
{
  "agent_command": "opencode acp",
  "session_id": "ses_ddc07a85...",
  "cwd": "/home/aa/repos/ide_ls/aacode"
}
```

恢复时 client 用这个 id 发 `session/load`（v1）/ `session/resume`（v2），agent 重放历史。

## 4. 支持的协议版本

ACP v1（稳定版）和 v2（draft）都支持，自动选择：

- 先按 v2 初始化
- 只在 agent 明确说「我只支持 v1」（错误消息含 `peer negotiated 1`）时，重启进程走 v1
- 反过来的误判已修：v2-only agent 报 `requested 1, supported [2]` 时不会被降级

SDK 不支持在同一连接上从 v2 切 v1，所以降级必然重启 agent 进程。

## 5. 当前限制

- **elicitation 自动 decline**：agent 请求结构化输入（form / url）时直接拒绝，不渲染表单。协议合法，agent 会走备选路径。
- **没有 agent registry**：用命令行显式指定 agent 启动命令。registry 是「有很多 agent 之后」的问题。
- **权限交互用单行数字选项**：只支持 agent 给出的 allow/reject 类选项，按数字选择。
  如果 agent 需要用户输入自由文本参数（如「允许哪个命令」「输入批准理由」「自定义路径」），
  当前无法表达——非数字输入一律当作取消。ACP 标准 `PermissionOption` 主要是选项列表模型，
  标准 kind 就是 allow/reject 四种，自由文本属于部分 agent 的扩展用法，暂未支持。
- **session 记录不含 transcript**：只存 agent 的 session id；历史由 agent 自己保存和重放。

## 6. 代码结构

```text
packages/acp_client/
├── src/
│   ├── spawn.rs       # AcpAgentSpec：command/args/cwd/env/process_group
│   ├── entries.rs     # ThreadEntry + 投影（v1/v2 共用 push_*）
│   ├── permission.rs  # PermissionPrompt/Decision + channel
│   ├── session.rs     # one-shot run_prompt / auto
│   ├── session_v1.rs  # v1 one-shot
│   └── session_loop.rs# 多轮会话 v1/v2/auto + resume
└── examples/
    ├── one_shot.rs        # one-shot 演示
    └── permission_agent.rs# 离线 v2 测试 agent（会请求权限）
```
