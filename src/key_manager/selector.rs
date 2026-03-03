//! 密钥选择器
//!
//! 实现负载均衡策略，选择最合适的密钥

use crate::key_manager::pool::{KeyGuard, KeyPool};
use crate::key_manager::state::KeyStatus;
use std::sync::Arc;
use tokio::time::Duration;

/// 密钥选择器
///
/// 实现负载均衡策略：
/// 1. 优先选择使用次数少的密钥（加权最少连接）
/// 2. 同等权重时随机选择
/// 3. 所有密钥不可用时排队等待
#[derive(Debug)]
pub struct KeySelector {
    /// 密钥池
    pool: Arc<KeyPool>,

    /// 选择策略
    strategy: SelectionStrategy,
}

/// 选择策略
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionStrategy {
    /// 加权最少连接（默认）
    WeightedLeastConnection,
    /// 轮询
    #[allow(dead_code)]
    RoundRobin,
    /// 随机
    #[allow(dead_code)]
    Random,
}

impl KeySelector {
    /// 创建新的选择器
    pub fn new(pool: Arc<KeyPool>) -> Self {
        Self {
            pool,
            strategy: SelectionStrategy::WeightedLeastConnection,
        }
    }

    /// 设置选择策略
    #[allow(dead_code)]
    pub fn with_strategy(mut self, strategy: SelectionStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// 选择一个可用的密钥（阻塞等待直到有可用密钥）
    ///
    /// # 行为
    ///
    /// 1. 尝试立即获取可用密钥
    /// 2. 如果没有可用密钥，等待一小段时间后重试
    /// 3. 重复步骤1-2，直到获取到密钥或超时
    pub async fn select_key(&self) -> KeyGuard {
        let mut attempt = 0;
        let max_wait = Duration::from_secs(30); // 最大等待30秒
        let retry_interval = Duration::from_millis(100); // 每100ms重试一次

        loop {
            // 尝试选择密钥
            if let Some(guard) = self.try_select_key().await {
                return guard;
            }

            // 没有可用密钥，等待后重试
            attempt += 1;

            if attempt % 10 == 0 {
                tracing::warn!(
                    "等待可用密钥... 已等待 {}ms",
                    attempt * retry_interval.as_millis()
                );
            }

            // 计算剩余等待时间
            let elapsed = Duration::from_millis(attempt as u64 * retry_interval.as_millis() as u64);
            if elapsed >= max_wait {
                tracing::error!("等待密钥超时，已等待 {:?}", max_wait);
                // 继续等待，因为这是唯一的办法
            }

            tokio::time::sleep(retry_interval).await;
        }
    }

    /// 尝试选择一个可用的密钥（不阻塞）
    ///
    /// 如果没有可用密钥，返回None
    pub async fn try_select_key(&self) -> Option<KeyGuard> {
        match self.strategy {
            SelectionStrategy::WeightedLeastConnection => self.select_weighted().await,
            SelectionStrategy::RoundRobin => self.select_round_robin().await,
            SelectionStrategy::Random => self.select_random().await,
        }
    }

    /// 加权最少连接选择
    async fn select_weighted(&self) -> Option<KeyGuard> {
        let key_ids = self.pool.key_ids();
        if key_ids.is_empty() {
            return None;
        }

        // 收集所有密钥的状态信息
        let mut candidates: Vec<(usize, u32)> = Vec::new();

        for &id in &key_ids {
            if let Some(entry) = self.pool.get_entry(&id) {
                // 只考虑可用的密钥
                if entry.state.status() == KeyStatus::Available {
                    // 使用当前RPM计数作为权重（越低越好）
                    let weight = entry.state.rpm_count();
                    candidates.push((id, weight));
                }
            }
        }

        if candidates.is_empty() {
            return None;
        }

        // 按权重排序（RPM计数越低越好）
        candidates.sort_by_key(|(_, weight)| *weight);

        // 找到最小权重
        let min_weight = candidates[0].1;

        // 收集所有最小权重的密钥
        let best_candidates: Vec<usize> = candidates
            .iter()
            .filter(|(_, w)| *w == min_weight)
            .map(|(id, _)| *id)
            .collect();

        // 从最佳候选中随机选择一个
        let selected_index = fastrand::usize(..best_candidates.len());
        let selected_id = best_candidates[selected_index];

        // 尝试获取密钥
        self.pool.acquire_key(&selected_id).await
    }

    /// 轮询选择
    async fn select_round_robin(&self) -> Option<KeyGuard> {
        // 使用thread_local存储索引
        thread_local! {
            static ROUND_ROBIN_INDEX: std::cell::RefCell<usize> = std::cell::RefCell::new(0);
        }

        let key_ids = self.pool.key_ids();
        if key_ids.is_empty() {
            return None;
        }

        // 获取并更新索引
        let index = ROUND_ROBIN_INDEX.with(|idx| {
            let mut idx = idx.borrow_mut();
            let current = *idx;
            *idx = (*idx + 1) % key_ids.len();
            current
        });

        // 从索引开始尝试所有密钥
        for i in 0..key_ids.len() {
            let id = key_ids[(index + i) % key_ids.len()];
            if let Some(guard) = self.pool.try_acquire_key(&id).await {
                return Some(guard);
            }
        }

        None
    }

    /// 随机选择
    async fn select_random(&self) -> Option<KeyGuard> {
        let mut key_ids = self.pool.key_ids();
        if key_ids.is_empty() {
            return None;
        }

        // 随机打乱顺序
        fastrand::shuffle(&mut key_ids);

        // 按随机顺序尝试获取密钥
        for id in key_ids {
            if let Some(guard) = self.pool.try_acquire_key(&id).await {
                return Some(guard);
            }
        }

        None
    }

    /// 获取选择器统计信息
    pub fn stats(&self) -> SelectorStats {
        let key_stats = self.pool.stats();
        let available_count = key_stats
            .iter()
            .filter(|s| s.status == KeyStatus::Available)
            .count();
        let disabled_count = key_stats
            .iter()
            .filter(|s| s.status == KeyStatus::Disabled)
            .count();
        let rate_limited_count = key_stats
            .iter()
            .filter(|s| s.status == KeyStatus::RateLimited)
            .count();

        SelectorStats {
            total_keys: key_stats.len(),
            available_count,
            disabled_count,
            rate_limited_count,
            key_stats,
        }
    }
}

/// 选择器统计信息
#[derive(Debug, Clone)]
pub struct SelectorStats {
    pub total_keys: usize,
    pub available_count: usize,
    pub disabled_count: usize,
    pub rate_limited_count: usize,
    pub key_stats: Vec<crate::key_manager::pool::KeyStats>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeyConfig;

    fn create_test_config(index: usize, api_key: &str) -> KeyConfig {
        KeyConfig {
            index,
            api_key: api_key.to_string(),
            rpm_limit: 15,
            rpd_limit: 1500,
        }
    }

    #[tokio::test]
    async fn test_select_weighted() {
        let configs = vec![
            create_test_config(0, "xxx"),
            create_test_config(1, "yyy"),
            create_test_config(2, "zzz"),
        ];
        let pool = Arc::new(KeyPool::from_configs(configs));
        let selector = KeySelector::new(pool);

        // 应该能成功选择密钥
        let guard = selector.select_key().await;
        assert!(guard.api_key().len() > 0);
    }

    #[tokio::test]
    async fn test_stats() {
        let configs = vec![
            create_test_config(0, "xxx"),
            create_test_config(1, "yyy"),
        ];
        let pool = Arc::new(KeyPool::from_configs(configs));
        let selector = KeySelector::new(pool);

        let stats = selector.stats();
        assert_eq!(stats.total_keys, 2);
        assert_eq!(stats.available_count, 2);
    }
}
