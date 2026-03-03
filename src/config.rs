//! 配置模块
//!
//! 负责从TOML文件读取和解析配置

use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// 服务配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// 服务器监听端口
    #[serde(default = "default_port")]
    pub server_port: u16,

    /// Gemini API 基础URL
    #[serde(default = "default_gemini_url")]
    pub gemini_base_url: String,

    /// 请求超时时间（毫秒）
    #[serde(default = "default_timeout")]
    pub request_timeout: u64,

    /// 每分钟请求限制 (RPM)
    #[serde(default = "default_rpm_limit")]
    pub rpm_limit: u32,

    /// 每日请求限制 (RPD)
    #[serde(default = "default_rpd_limit")]
    pub rpd_limit: u32,

    /// API密钥数组
    #[serde(default)]
    pub api_keys: Vec<String>,
}

/// 单个密钥配置（内部使用）
#[derive(Debug, Clone)]
pub struct KeyConfig {
    /// 密钥索引
    pub index: usize,

    /// API密钥值
    pub api_key: String,

    /// 每分钟请求限制 (RPM)
    pub rpm_limit: u32,

    /// 每日请求限制 (RPD)
    pub rpd_limit: u32,
}

fn default_port() -> u16 {
    3000
}

fn default_gemini_url() -> String {
    "https://generativelanguage.googleapis.com".to_string()
}

fn default_timeout() -> u64 {
    30000 // 30秒
}

fn default_rpm_limit() -> u32 {
    15 // Gemini免费版默认RPM
}

fn default_rpd_limit() -> u32 {
    1500 // Gemini免费版默认RPD
}

impl Config {
    /// 从TOML文件加载配置
    pub fn from_file<P: AsRef<Path>>(path: P) -> AppResult<Self> {
        let content = fs::read_to_string(path.as_ref())
            .map_err(|e| AppError::Config(format!("无法读取配置文件: {}", e)))?;

        let config: Config = toml::from_str(&content)
            .map_err(|e| AppError::Config(format!("配置解析失败: {}", e)))?;

        config.validate()?;
        Ok(config)
    }

    /// 验证配置有效性
    fn validate(&self) -> AppResult<()> {
        if self.api_keys.is_empty() {
            return Err(AppError::Config("至少需要配置一个API密钥".to_string()));
        }

        for (i, key) in self.api_keys.iter().enumerate() {
            if key.is_empty() {
                return Err(AppError::Config(format!("api_keys[{}] 不能为空", i)));
            }
        }

        if self.rpm_limit == 0 {
            return Err(AppError::Config("rpm_limit 必须大于0".to_string()));
        }

        if self.rpd_limit == 0 {
            return Err(AppError::Config("rpd_limit 必须大于0".to_string()));
        }

        Ok(())
    }

    /// 获取请求超时时长
    pub fn timeout_duration(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.request_timeout)
    }

    /// 转换为KeyConfig列表（供内部使用）
    pub fn to_key_configs(&self) -> Vec<KeyConfig> {
        self.api_keys
            .iter()
            .enumerate()
            .map(|(index, api_key)| KeyConfig {
                index,
                api_key: api_key.clone(),
                rpm_limit: self.rpm_limit,
                rpd_limit: self.rpd_limit,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_config() {
        let toml_content = r#"
            server_port = 3000
            gemini_base_url = "https://generativelanguage.googleapis.com"
            request_timeout = 30000
            rpm_limit = 15
            rpd_limit = 1500

            api_keys = [
                "AIzaSyxxx",
                "AIzaSyyyy",
            ]
        "#;

        let config: Config = toml::from_str(toml_content).unwrap();
        assert_eq!(config.server_port, 3000);
        assert_eq!(config.api_keys.len(), 2);
        assert_eq!(config.api_keys[0], "AIzaSyxxx");
        assert_eq!(config.rpm_limit, 15);
        assert_eq!(config.rpd_limit, 1500);
    }

    #[test]
    fn test_config_defaults() {
        let toml_content = r#"
            api_keys = ["AIzaSyxxx"]
        "#;

        let config: Config = toml::from_str(toml_content).unwrap();
        assert_eq!(config.server_port, 3000);
        assert_eq!(config.request_timeout, 30000);
        assert_eq!(config.rpm_limit, 15);
        assert_eq!(config.rpd_limit, 1500);
        assert_eq!(config.gemini_base_url, "https://generativelanguage.googleapis.com");
    }

    #[test]
    fn test_to_key_configs() {
        let toml_content = r#"
            rpm_limit = 10
            rpd_limit = 500

            api_keys = ["key1", "key2"]
        "#;

        let config: Config = toml::from_str(toml_content).unwrap();
        let key_configs = config.to_key_configs();

        assert_eq!(key_configs.len(), 2);
        assert_eq!(key_configs[0].index, 0);
        assert_eq!(key_configs[0].api_key, "key1");
        assert_eq!(key_configs[0].rpm_limit, 10);
        assert_eq!(key_configs[0].rpd_limit, 500);

        assert_eq!(key_configs[1].index, 1);
        assert_eq!(key_configs[1].api_key, "key2");
    }
}
