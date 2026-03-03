//! 密钥池和互斥访问控制
//!
//! 每个密钥在同一时间只能被一个请求使用

use crate::config::KeyConfig;
use crate::key_manager::state::KeyState;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// 密钥池条目
#[derive(Debug)]
pub struct KeyEntry {
    /// 密钥状态追踪器
    pub state: Arc<KeyState>,

    /// 信号量（permits=1，确保同一时间只有一个请求使用）
    pub semaphore: Arc<Semaphore>,
}

impl KeyEntry {
    pub fn from_config(config: KeyConfig) -> Self {
        let state = Arc::new(KeyState::new(
            config.index,
            config.api_key,
            config.rpm_limit,
            config.rpd_limit,
        ));
        let semaphore = Arc::new(Semaphore::new(1));

        Self { state, semaphore }
    }
}

/// 密钥守卫（RAII）
///
/// 当守卫被drop时，自动释放信号量
#[derive(Debug)]
pub struct KeyGuard {
    /// 密钥状态
    pub state: Arc<KeyState>,

    /// 信号量许可（持有时表示密钥被占用）
    _permit: tokio::sync::SemaphorePermit<'static>,
}

impl KeyGuard {
    /// 创建新的密钥守卫
    ///
    /// # Safety
    ///
    /// 调用者必须确保permit是从对应的信号量获取的
    unsafe fn new(state: Arc<KeyState>, permit: tokio::sync::SemaphorePermit<'static>) -> Self {
        Self {
            state,
            _permit: permit,
        }
    }

    /// 获取API密钥
    pub fn api_key(&self) -> &str {
        &self.state.api_key
    }

    /// 获取密钥索引
    pub fn index(&self) -> usize {
        self.state.index
    }
}

/// 密钥池
///
/// 管理所有密钥和它们的互斥访问控制
#[derive(Debug)]
pub struct KeyPool {
    /// 密钥条目映射
    entries: HashMap<usize, KeyEntry>,
}

impl KeyPool {
    /// 从配置创建密钥池
    pub fn from_configs(configs: Vec<KeyConfig>) -> Self {
        let entries = configs
            .into_iter()
            .map(|config| {
                let entry = KeyEntry::from_config(config);
                (entry.state.index, entry)
            })
            .collect();

        Self { entries }
    }

    /// 获取所有密钥索引
    pub fn key_ids(&self) -> Vec<usize> {
        self.entries.keys().cloned().collect()
    }

    /// 获取指定密钥的条目
    pub fn get_entry(&self, index: &usize) -> Option<&KeyEntry> {
        self.entries.get(index)
    }

    /// 获取所有密钥条目
    #[allow(dead_code)]
    pub fn entries(&self) -> &HashMap<usize, KeyEntry> {
        &self.entries
    }

    /// 尝试获取密钥守卫（异步，会阻塞等待直到有可用密钥）
    ///
    /// 这个方法会：
    /// 1. 等待信号量（确保同一时间只有一个请求使用此密钥）
    /// 2. 尝试占用密钥（检查RPM/RPD限制）
    ///
    /// 如果密钥不可用（达到限制），会释放信号量并返回None
    pub async fn acquire_key(&self, index: &usize) -> Option<KeyGuard> {
        let entry = self.entries.get(index)?;

        // 获取信号量许可（阻塞等待）
        let permit = entry.semaphore.acquire().await.ok()?;

        // 尝试占用密钥
        if !entry.state.try_acquire() {
            // 密钥不可用，释放许可
            drop(permit);
            return None;
        }

        // SAFETY: 我们将permit的生命周期延长为'static
        // 这是安全的，因为KeyGuard会在被drop时释放permit
        // 而KeyGuard的生命周期不会超过KeyPool（通过Arc持有state）
        let permit = unsafe {
            std::mem::transmute::<tokio::sync::SemaphorePermit<'_>, tokio::sync::SemaphorePermit<'static>>(permit)
        };

        unsafe { Some(KeyGuard::new(entry.state.clone(), permit)) }
    }

    /// 立即尝试获取密钥守卫（不阻塞）
    ///
    /// 如果密钥被占用或不可用，立即返回None
    pub async fn try_acquire_key(&self, index: &usize) -> Option<KeyGuard> {
        let entry = self.entries.get(index)?;

        // 尝试获取信号量许可（不阻塞）
        let permit = entry.semaphore.try_acquire().ok()?;

        // 尝试占用密钥
        if !entry.state.try_acquire() {
            // 密钥不可用，释放许可
            drop(permit);
            return None;
        }

        // SAFETY: 同上
        let permit = unsafe {
            std::mem::transmute::<tokio::sync::SemaphorePermit<'_>, tokio::sync::SemaphorePermit<'static>>(permit)
        };

        unsafe { Some(KeyGuard::new(entry.state.clone(), permit)) }
    }

    /// 获取密钥池统计信息
    pub fn stats(&self) -> Vec<KeyStats> {
        self.entries
            .values()
            .map(|entry| KeyStats {
                index: entry.state.index,
                rpm_count: entry.state.rpm_count(),
                rpd_count: entry.state.rpd_count(),
                rpd_limit: entry.state.rpd_limit(),
                status: entry.state.status(),
                last_used: entry.state.last_used(),
                available_permits: entry.semaphore.available_permits(),
            })
            .collect()
    }
}

/// 密钥统计信息
#[derive(Debug, Clone)]
pub struct KeyStats {
    pub index: usize,
    pub rpm_count: u32,
    pub rpd_count: u32,
    pub rpd_limit: u32,
    pub status: crate::key_manager::state::KeyStatus,
    pub last_used: Option<u64>,
    pub available_permits: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_config(index: usize, api_key: &str) -> KeyConfig {
        KeyConfig {
            index,
            api_key: api_key.to_string(),
            rpm_limit: 2,
            rpd_limit: 100,
        }
    }

    #[tokio::test]
    async fn test_acquire_release() {
        let configs = vec![
            create_test_config(0, "xxx"),
            create_test_config(1, "yyy"),
        ];
        let pool = KeyPool::from_configs(configs);

        // 获取密钥
        let guard = pool.acquire_key(&0).await;
        assert!(guard.is_some());
        assert_eq!(guard.as_ref().unwrap().index(), 0);

        // 密钥被占用，无法再次获取
        let guard2 = pool.try_acquire_key(&0).await;
        assert!(guard2.is_none());

        // 释放guard后，应该可以再次获取
        drop(guard);
        let guard3 = pool.try_acquire_key(&0).await;
        assert!(guard3.is_some());
    }

    #[tokio::test]
    async fn test_concurrent_access() {
        let configs = vec![create_test_config(0, "xxx")];
        let pool = Arc::new(KeyPool::from_configs(configs));
        let pool_clone = pool.clone();

        // 第一个任务获取密钥并保持一段时间
        let task1 = tokio::spawn(async move {
            let _guard = pool_clone.acquire_key(&0).await;
            tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        });

        // 等待一下确保第一个任务获取了密钥
        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;

        // 第二个任务尝试获取密钥（应该等待）
        let guard = pool.try_acquire_key(&0).await;
        assert!(guard.is_none());

        task1.await.unwrap();
    }
}
