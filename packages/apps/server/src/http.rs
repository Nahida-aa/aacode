//! HTTP 端点与静态资源：健康检查、环境描述、Web 字体、Web 客户端页面。
//!
//! 认证不在这里：`/ws` 只是升级入口，凭据校验由 [`crate::auth`] 在连接内完成。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

use crate::environment::ServerDescriptor;
use crate::state::ServerState;
use crate::ws::ws_upgrade;

/// 启动 HTTP 服务。
///
/// axum 统一承载 HTTP + WebSocket：API、静态资源、健康检查都在同一台 server 上，
/// 不再手搓 TcpStream / WebSocket 升级。
pub(crate) async fn serve(
    listener: TcpListener,
    state: Arc<ServerState>,
    web_dir: Option<PathBuf>,
) -> Result<(), String> {
    let app = Router::new()
        .target("/healthz", get(|| async { "ok" }))
        .target("/environment", get(environment_handler))
        .target("/font", get(font_handler))
        .target("/ws", get(ws_upgrade));

    // Web 客户端：页面与 API 同源，浏览器不需要猜 server 地址，也没有 CORS。
    let app = match &web_dir {
        Some(dir) => {
            eprintln!("web: 托管 {}", dir.display());
            app.fallback_service(ServeDir::new(dir))
        }
        None => app,
    };
    let app = app.with_state(state);

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|error| format!("server 运行失败: {error}"))
}

/// Web 客户端的构建产物目录：`--web-dir` > `AACODE_WEB_DIST` > 源码树里的默认位置。
///
/// 没构建过（目录不存在）就返回 None：server 照常提供 API，只是不托管页面。
pub(crate) fn default_web_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("AACODE_WEB_DIST") {
        return Some(PathBuf::from(dir));
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/dist");
    dir.is_dir().then_some(dir)
}

/// 找一个支持中文的系统字体，给浏览器端用（wasm 里没有系统字体，中文会渲染成方块）。
///
/// 用 fontconfig 的 `fc-match` 问宿主机；没有 fontconfig 或找不到就返回 None，
/// 页面照常可用，只是中文缺字。字体只在启动时读一次，随状态常驻。
pub(crate) fn find_system_font() -> Option<(String, Bytes)> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", "sans-serif:lang=zh-cn"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    if path.is_empty() {
        return None;
    }
    let font = std::fs::read(&path).ok()?;
    Some((path, Bytes::from(font)))
}

/// 未认证的 server 描述：客户端配对前就能识别身份与协议版本。
async fn environment_handler(State(state): State<Arc<ServerState>>) -> Json<ServerDescriptor> {
    Json(state.descriptor.clone())
}

/// 给 Web 客户端的中文字体：原样返回启动时选中的那份。
async fn font_handler(State(state): State<Arc<ServerState>>) -> Response {
    match &state.web_font {
        Some(font) => (
            [
                (header::CONTENT_TYPE, "font/ttf"),
                (header::CACHE_CONTROL, "public, max-age=86400"),
            ],
            font.clone(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
