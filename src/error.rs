//! 错误类型定义

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use thiserror::Error;

/// 应用错误类型
#[derive(Error, Debug)]
pub enum AppError {
    #[error("配置错误: {0}")]
    Config(String),

    #[error("没有可用的API密钥")]
    #[allow(dead_code)]
    NoAvailableKey,

    #[error("上游请求失败: {0}")]
    UpstreamRequest(#[from] reqwest::Error),

    #[error("上游返回错误: status={0}, body={1}")]
    #[allow(dead_code)]
    UpstreamError(StatusCode, String),

    #[error("解析错误: {0}")]
    #[allow(dead_code)]
    Parse(String),

    #[error("IO错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("内部错误: {0}")]
    Internal(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match &self {
            AppError::Config(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg.clone()),
            AppError::NoAvailableKey => (
                StatusCode::SERVICE_UNAVAILABLE,
                "No available API key, please try again later".to_string(),
            ),
            AppError::UpstreamRequest(e) => {
                tracing::error!("上游请求失败: {}", e);
                (StatusCode::BAD_GATEWAY, e.to_string())
            }
            AppError::UpstreamError(status, body) => {
                tracing::warn!("上游返回错误: status={}, body={}", status, body);
                (*status, body.clone())
            }
            AppError::Parse(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            AppError::Io(e) => {
                tracing::error!("IO错误: {}", e);
                (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            }
            AppError::Internal(msg) => {
                tracing::error!("内部错误: {}", msg);
                (StatusCode::INTERNAL_SERVER_ERROR, msg.clone())
            }
        };

        let body = json!({
            "error": message,
            "type": std::any::type_name::<AppError>()
        });

        (status, Json(body)).into_response()
    }
}

/// 应用结果类型
pub type AppResult<T> = Result<T, AppError>;
