//! Gemini API 负载均衡代理
//!
//! 一个带有负载均衡功能的Gemini API HTTP代理服务器
//!
//! # 功能特性
//!
//! - 多密钥负载均衡
//! - RPM（每分钟请求数）限制
//! - RPD（每日请求数）限制
//! - 密钥互斥访问控制
//! - 请求排队机制

#![warn(missing_docs)]

mod config;
mod error;
mod key_manager;
mod proxy;

use axum::{
    routing::{get, post},
    Router,
};
use proxy::ProxyHandler;
use proxy::ProxyState;
use std::net::SocketAddr;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal;
use tower_http::timeout::RequestBodyTimeoutLayer;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 初始化日志
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    tracing::info!("启动 Gemini API 负载均衡代理...");

    // 加载配置
    let config_path = std::env::var("CONFIG_PATH")
        .unwrap_or_else(|_| "config.toml".to_string());

    let config = config::Config::from_file(&config_path)?;
    tracing::info!("配置加载成功: {} 个密钥", config.api_keys.len());

    // 创建密钥池
    let key_pool = Arc::new(key_manager::KeyPool::from_configs(config.to_key_configs()));
    tracing::info!("密钥池初始化完成");

    // 创建密钥选择器
    let selector = Arc::new(key_manager::KeySelector::new(key_pool));

    // 创建代理状态
    let request_timeout = config.timeout_duration();
    let read_timeout = request_timeout;

    // 创建HTTP客户端（配置超时）
    let http_client = reqwest::Client::builder()
        .timeout(request_timeout)
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(10)
        .http2_keep_alive_interval(Duration::from_secs(30))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_adaptive_window(true)
        .build()
        .map_err(|e| anyhow::anyhow!("创建HTTP客户端失败: {}", e))?;

    let proxy_state = ProxyState {
        selector,
        gemini_base_url: config.gemini_base_url.clone(),
        http_client,
        read_timeout,
        request_id_counter: Arc::new(AtomicU32::new(0)),
    };

    // 服务器端超时配置（读取请求body的超时）
    let server_read_timeout = Duration::from_secs(60);

    // 构建路由
    let app = Router::new()
        // 健康检查
        .route("/health", get(ProxyHandler::health_check))
        // 统计信息
        .route("/stats", get(ProxyHandler::stats))
        // 代理所有其他请求（支持所有HTTP方法）
        .route(
            "/*path",
            post(ProxyHandler::handle_proxy)
                .get(ProxyHandler::handle_proxy)
                .put(ProxyHandler::handle_proxy)
                .delete(ProxyHandler::handle_proxy)
                .patch(ProxyHandler::handle_proxy)
                .head(ProxyHandler::handle_proxy)
                .options(ProxyHandler::handle_proxy),
        )
        .with_state(proxy_state)
        // 添加请求超时中间件（防止慢速客户端占用连接）
        .layer(RequestBodyTimeoutLayer::new(server_read_timeout));

    // 启动服务器
    let addr = SocketAddr::from(([0, 0, 0, 0], config.server_port));
    tracing::info!("服务器监听: http://{}", addr);
    tracing::info!("服务器端超时配置:");
    tracing::info!("  - 请求body读取超时: 60秒");
    tracing::info!("  - 上游请求超时: {:?}", request_timeout);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

/// 优雅关闭信号处理
async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("无法监听Ctrl+C信号");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("无法监听TERM信号")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            tracing::info!("收到Ctrl+C信号，开始优雅关闭...");
        },
        _ = terminate => {
            tracing::info!("收到TERM信号，开始优雅关闭...");
        },
    }
}
