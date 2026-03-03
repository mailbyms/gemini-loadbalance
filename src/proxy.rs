//! HTTP代理处理器
//!
//! 处理用户请求，转发到Gemini API

use crate::error::{AppError, AppResult};
use crate::key_manager::KeySelector;
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, Uri},
    response::Response,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use tokio::time::{timeout, Duration};

/// 代理状态
#[derive(Clone)]
pub struct ProxyState {
    /// 密钥选择器
    pub selector: Arc<KeySelector>,

    /// Gemini API 基础URL
    pub gemini_base_url: String,

    /// HTTP客户端（已配置超时）
    pub http_client: reqwest::Client,

    /// 读取响应body的超时时间
    pub read_timeout: Duration,

    /// 请求ID计数器
    pub request_id_counter: Arc<AtomicU32>,
}

/// 代理处理器
pub struct ProxyHandler;

impl ProxyHandler {
    /// 处理代理请求
    pub async fn handle_proxy(
        State(state): State<ProxyState>,
        req: Request,
    ) -> AppResult<Response> {
        // 生成请求ID
        let request_id = state.request_id_counter.fetch_add(1, Ordering::Relaxed);

        let method = req.method().clone();
        let original_uri = req.uri().clone();

        // 打印接收到的请求信息
        tracing::info!("============================================================");
        tracing::info!("[请求#{}] 客户端请求: {} {}", request_id, method, original_uri.path());
        tracing::info!("[请求#{}] 查询参数: {:?}", request_id, original_uri.query());
        tracing::debug!("[请求#{}] 客户端Headers:", request_id);
        for (name, value) in req.headers() {
            if let Ok(val) = value.to_str() {
                tracing::debug!("[请求#{}]   {}: {}", request_id, name, val);
            }
        }

        // 1. 选择可用密钥
        let key_guard = state.selector.select_key().await;
        let api_key = key_guard.api_key();
        let key_index = key_guard.index();
        tracing::info!("[请求#{}] 使用密钥[{}] 处理请求", request_id, key_index);

        // 2. 构建上游请求URL
        let upstream_url = build_upstream_url(&state.gemini_base_url, &original_uri, api_key)?;
        tracing::info!("[请求#{}] -----------------------------------------------------------", request_id);
        tracing::info!("[请求#{}] 转发到上游: {} {}", request_id, method, upstream_url);

        // 3. 构建上游请求
        let mut request_builder = state.http_client.request(
            convert_method(req.method()),
            upstream_url.clone(),
        );

        // 4. 复制headers（过滤掉一些不需要的）
        for (name, value) in req.headers() {
            if should_forward_header(name.as_str()) {
                if let Ok(val) = value.to_str() {
                    request_builder = request_builder.header(name.as_str(), val);
                }
            }
        }

        // 5. 复制请求body
        let body_bytes = axum::body::to_bytes(req.into_body(), usize::MAX).await
            .map_err(|e| AppError::Internal(format!("读取请求体失败: {}", e)))?;

        let body_size = body_bytes.len();
        if body_size > 0 {
            tracing::info!("[请求#{}] 请求Body大小: {} bytes", request_id, body_size);
            // 直接使用Bytes避免复制（reqwest::Body可以从Bytes创建）
            request_builder = request_builder.body(body_bytes.clone());
        } else {
            tracing::info!("[请求#{}] 请求Body: (空)", request_id);
        }

        // 6. 发送请求（客户端已配置超时）
        tracing::info!("[请求#{}] 发送上游请求...", request_id);
        let response = request_builder.send().await
            .map_err(AppError::from)?;

        // 7. 构建响应
        let status = StatusCode::from_u16(response.status().as_u16())
            .map_err(|e| AppError::Internal(format!("无效状态码: {}", e)))?;

        tracing::info!("[请求#{}] -----------------------------------------------------------", request_id);
        tracing::info!("[请求#{}] 上游响应状态: {}", request_id, status);
        tracing::debug!("[请求#{}] 上游响应Headers:", request_id);
        for (name, value) in response.headers() {
            if let Ok(val) = value.to_str() {
                tracing::debug!("[请求#{}]   {}: {}", request_id, name, val);
            }
        }

        let mut response_builder = Response::builder().status(status);

        // 8. 复制响应headers（跳过某些headers让axum自动处理）
        for (name, value) in response.headers() {
            let name_lower = name.as_str().to_lowercase();
            // 跳过这些headers，让axum自动计算
            if matches!(name_lower.as_str(), "content-length" | "transfer-encoding" | "content-encoding") {
                tracing::debug!("[请求#{}] 跳过响应Header: {} (让axum自动处理)", request_id, name);
                continue;
            }
            if let Ok(val) = HeaderValue::from_bytes(value.as_bytes()) {
                tracing::debug!("[请求#{}] 复制响应Header: {} = {:?}", request_id, name, val);
                response_builder = response_builder.header(name.as_str(), val);
            }
        }

        // 添加后端服务器信息头部（记录使用的密钥索引）
        if let Ok(header_value) = HeaderValue::from_str(&key_index.to_string()) {
            response_builder = response_builder.header("X-Backend-Server", header_value);
        }

        // 9. 获取响应body（带超时）
        tracing::info!("[请求#{}] 读取上游响应Body...", request_id);
        let response_body = timeout(state.read_timeout, response.bytes())
            .await
            .map_err(|_| AppError::Internal("读取响应超时".to_string()))?
            .map_err(AppError::from)?;

        let body_size = response_body.len();
        tracing::info!("[请求#{}] 上游响应Body大小: {} bytes", request_id, body_size);

        // 10. 记录上游错误（但仍然返回响应给客户端）
        if status.is_client_error() || status.is_server_error() {
            tracing::warn!("[请求#{}] 上游返回错误Body: {}", request_id, String::from_utf8_lossy(&response_body));
        }

        // 11. 构建返回响应
        tracing::info!("[请求#{}] -----------------------------------------------------------", request_id);
        tracing::info!("[请求#{}] 返回客户端: 状态={}, Body大小={} bytes", request_id, status, body_size);
        tracing::info!("[请求#{}] ============================================================", request_id);

        // 12. 构建响应（直接使用Bytes避免不必要的复制）
        let response = response_builder
            .body(Body::from(response_body.clone()))
            .map_err(|e| AppError::Internal(format!("构建响应失败: {}", e)))?;

        Ok(response)
    }

    /// 健康检查端点
    pub async fn health_check() -> &'static str {
        "OK"
    }

    /// 统计信息端点
    pub async fn stats(State(state): State<ProxyState>) -> Json<serde_json::Value> {
        let stats = state.selector.stats();
        Json(serde_json::json!({
            "total_keys": stats.total_keys,
            "available_count": stats.available_count,
            "disabled_count": stats.disabled_count,
            "rate_limited_count": stats.rate_limited_count,
            "keys": stats.key_stats.iter().map(|s| {
                serde_json::json!({
                    "index": s.index,
                    "rpm_count": s.rpm_count,
                    "rpd_count": s.rpd_count,
                    "rpd_limit": s.rpd_limit,
                    "status": format!("{:?}", s.status),
                    "last_used": s.last_used,
                    "available_permits": s.available_permits,
                })
            }).collect::<Vec<_>>()
        }))
    }
}

/// 构建上游URL
fn build_upstream_url(base_url: &str, original_uri: &Uri, api_key: &str) -> AppResult<String> {
    // 获取原始路径和查询参数
    let path_and_query = original_uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");

    // 解析查询参数
    let mut query_params: Vec<(String, String)> = serde_urlencoded::from_str(
        original_uri
            .query()
            .unwrap_or("")
    ).unwrap_or_default();

    // 移除原有的key参数（如果有）
    query_params.retain(|(k, _)| k != "key");

    // 添加我们的API密钥
    query_params.push(("key".to_string(), api_key.to_string()));

    // 重新构建查询字符串
    let query_string = if query_params.is_empty() {
        String::new()
    } else {
        format!("?{}", serde_urlencoded::to_string(&query_params)
            .map_err(|e| AppError::Internal(format!("构建查询字符串失败: {}", e)))?)
    };

    // 组合完整URL
    let full_path = format!("{}{}{}", base_url, path_and_query.split('?').next().unwrap_or(""), query_string);

    Ok(full_path)
}

/// 转换HTTP方法
fn convert_method(method: &Method) -> reqwest::Method {
    reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap()
}

/// 判断header是否应该转发
fn should_forward_header(name: &str) -> bool {
    // 转换为小写进行比较
    let name_lower = name.to_lowercase();

    // 不应该转发的headers
    !matches!(
        name_lower.as_str(),
        // Host由HTTP客户端自动设置
        "host" |
        // 连接相关
        "connection" | "keep-alive" | "proxy-authorization" | "proxy-connection" |
        // 转发相关（我们会重新设置）
        "x-forwarded-for" | "x-forwarded-host" | "x-forwarded-proto" |
        // Content-Length由HTTP客户端自动设置
        "content-length" |
        // Transfer-Encoding由HTTP客户端自动设置
        "transfer-encoding" |
        // 认证相关（我们使用API密钥，不需要Authorization）
        "authorization" |
        // 内容编码（让上游服务器自行处理）
        "accept-encoding"
    )
}

// 重新导入Json以供stats使用
use axum::Json;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_upstream_url() {
        let base = "https://generativelanguage.googleapis.com";
        let uri: Uri = "/v1beta/models/gemini-pro:generateContent?key=PLACEHOLDER&other=value"
            .parse()
            .unwrap();
        let result = build_upstream_url(base, &uri, "test_key").unwrap();

        assert!(result.contains("key=test_key"));
        assert!(result.contains("other=value"));
        assert!(!result.contains("PLACEHOLDER"));
    }

    #[test]
    fn test_should_forward_header() {
        // 不应该转发的headers
        assert!(!should_forward_header("host"));
        assert!(!should_forward_header("connection"));
        assert!(!should_forward_header("authorization"));
        assert!(!should_forward_header("accept-encoding"));

        // 应该转发的headers
        assert!(should_forward_header("content-type"));
        assert!(should_forward_header("user-agent"));
        assert!(should_forward_header("x-custom-header"));
    }
}
