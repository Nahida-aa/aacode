# 为什么不在配方里单独跑 server：server 的生命周期归桌面端（退出即 kill、
# 引导文件由桌面端指定，见 packages/apps/desktop/src/local_server.rs）。
# 另开一个长期运行的 server，桌面端会复用那个旧进程，改了 server 代码也看不到效果。
# 因此本机 server 归「最新启动的桌面端」：后开的 just dev 会停掉旧的 server、
# 用当前构建起一份新的，先开的桌面端自动连过去；server 在自己二进制被重新构建后
# 也会自行退出，让桌面端换上新构建（最后一个客户端断开时同样退出，不留孤儿）。
#
# dev 用独立 home（.aacode-dev）：settings / server_id / 引导文件都不碰正式数据，
# 同一个 home 只允许一个 server（server 侧 flock）。
#
# 开发入口：构建最新 server 与桌面端，然后由桌面端自己拉起 server。
dev *args:
    cargo build -p aacode-server -p aacode-desktop
    AACODE_HOME="$PWD/.aacode-dev" ./target/debug/aacode-desktop {{args}}

# 连到已经在本机跑的 dev server（不构建、不自己起）。
dev-attach *args:
    AACODE_HOME="$PWD/.aacode-dev" AACODE_ATTACH_LOCAL=1 ./target/debug/aacode-desktop {{args}}

# 停掉本机残留的 server：按引导文件里的 pid 先 SIGTERM，5 秒后 SIGKILL，再删文件。
stop:
    #!/usr/bin/env bash
    set -u
    files=(
        "$PWD/.aacode-dev/local_server.json"
        "${AACODE_HOME:-$HOME/.config/aacode}/local_server.json"
    )
    for file in "${files[@]}"; do
        [[ -f $file ]] || continue
        pid=$(grep -o '"pid"[[:space:]]*:[[:space:]]*[0-9]*' "$file" | grep -o '[0-9]*$')
        if [[ -n ${pid:-} ]] && kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null
            for _ in {1..25}; do
                kill -0 "$pid" 2>/dev/null || break
                sleep 0.2
            done
            if kill -0 "$pid" 2>/dev/null; then
                kill -KILL "$pid" 2>/dev/null
                echo "已强制结束 pid $pid（$file）"
            else
                echo "已停止 pid $pid（$file）"
            fi
        fi
        rm -f "$file"
    done
    echo "完成"
