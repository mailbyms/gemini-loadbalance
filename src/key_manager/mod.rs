//! 密钥管理模块
//!
//! 负责管理Gemini API密钥的生命周期，包括：
//! - 状态追踪 (RPM/RPD计数)
//! - 负载均衡选择
//! - 互斥访问控制

mod pool;
mod selector;
mod state;

#[allow(unused_imports)]
pub use pool::{KeyEntry, KeyGuard, KeyPool};
pub use selector::KeySelector;
#[allow(unused_imports)]
pub use state::{KeyState, KeyStatus};
