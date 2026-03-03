//! 密钥状态追踪
//!
//! 实现RPM（每分钟请求数）和RPD（每日请求数）的精确追踪

use chrono::{Datelike, Utc};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// 太平洋时区（自动处理PST/PDT夏令时）
use chrono_tz::America::Los_Angeles;

/// 密钥状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStatus {
    /// 可用
    Available,
    /// 达到RPM限制
    RateLimited,
    /// 达到RPD限制（已禁用）
    Disabled,
}

/// 滑动窗口计数器
///
/// 用于精确控制时间窗口内的请求数
#[derive(Debug)]
struct SlidingWindowCounter {
    /// 时间窗口长度（毫秒）
    window_ms: u64,

    /// 请求时间戳队列
    timestamps: Arc<Mutex<VecDeque<Instant>>>,

    /// 当前计数（原子操作优化）
    count: AtomicU32,
}

impl SlidingWindowCounter {
    fn new(window: Duration) -> Self {
        Self {
            window_ms: window.as_millis() as u64,
            timestamps: Arc::new(Mutex::new(VecDeque::new())),
            count: AtomicU32::new(0),
        }
    }

    /// 尝试增加计数（如果未超限）
    fn try_increment(&self, limit: u32) -> bool {
        let now = Instant::now();
        let cutoff = now - Duration::from_millis(self.window_ms);

        // 清理过期的请求记录
        {
            let mut timestamps = self.timestamps.lock().unwrap();
            while let Some(&ts) = timestamps.front() {
                if ts < cutoff {
                    timestamps.pop_front();
                    self.count.fetch_sub(1, Ordering::Relaxed);
                } else {
                    break;
                }
            }
        }

        // 检查是否超限
        if self.count.load(Ordering::Relaxed) >= limit {
            return false;
        }

        // 增加计数
        {
            let mut timestamps = self.timestamps.lock().unwrap();
            timestamps.push_back(now);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// 获取当前计数
    fn count(&self) -> u32 {
        let now = Instant::now();
        let cutoff = now - Duration::from_millis(self.window_ms);

        // 清理过期记录
        {
            let mut timestamps = self.timestamps.lock().unwrap();
            while let Some(&ts) = timestamps.front() {
                if ts < cutoff {
                    timestamps.pop_front();
                    self.count.fetch_sub(1, Ordering::Relaxed);
                } else {
                    break;
                }
            }
        }

        self.count.load(Ordering::Relaxed)
    }
}

/// 每日计数器
///
/// 每日太平洋时间午夜自动重置（处理PST/PDT夏令时）
#[derive(Debug)]
struct DailyCounter {
    /// 重置日期（太平洋时间日期的YYYYMMDD格式）
    reset_date: Arc<AtomicU64>,

    /// 当日计数
    count: AtomicU32,

    /// 每日限制
    limit: u32,
}

impl DailyCounter {
    fn new(limit: u32) -> Self {
        let now = Utc::now().with_timezone(&Los_Angeles);
        Self {
            reset_date: Arc::new(AtomicU64::new(date_to_u64(now))),
            count: AtomicU32::new(0),
            limit,
        }
    }

    /// 检查并重置（如果需要）
    fn check_reset(&self) {
        // 获取太平洋时间的当前日期
        let now_pt = Utc::now().with_timezone(&Los_Angeles);
        let today = date_to_u64(now_pt);
        let stored = self.reset_date.load(Ordering::Relaxed);

        if today != stored {
            // 尝试更新日期（只更新一次）
            if let Err(_) = self.reset_date.compare_exchange(
                stored,
                today,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                return; // 其他线程已经重置了
            }

            // 重置计数
            self.count.store(0, Ordering::Release);
            tracing::info!("每日计数器已重置 (太平洋时间)");
        }
    }

    /// 尝试增加计数
    fn try_increment(&self) -> bool {
        self.check_reset();

        let current = self.count.fetch_add(1, Ordering::Relaxed);

        if current >= self.limit {
            // 超限，回滚
            self.count.fetch_sub(1, Ordering::Relaxed);
            false
        } else {
            true
        }
    }

    /// 获取当前计数
    fn count(&self) -> u32 {
        self.check_reset();
        self.count.load(Ordering::Relaxed)
    }

    /// 是否已禁用（达到限制）
    fn is_disabled(&self) -> bool {
        self.check_reset();
        self.count.load(Ordering::Relaxed) >= self.limit
    }
}

/// 将日期转换为u64（YYYYMMDD格式）
fn date_to_u64<D>(dt: D) -> u64
where
    D: Datelike,
{
    (dt.year() as u64) * 10000 + (dt.month() as u64) * 100 + (dt.day() as u64)
}

/// 密钥状态追踪器
///
/// 追踪单个密钥的使用情况和限制状态
#[derive(Debug)]
pub struct KeyState {
    /// 密钥索引
    pub index: usize,

    /// API密钥
    pub api_key: String,

    /// RPM计数器
    rpm: SlidingWindowCounter,

    /// RPD计数器
    rpd: DailyCounter,

    /// 最后使用时间
    last_used: Arc<AtomicU64>,
}

impl KeyState {
    pub fn new(index: usize, api_key: String, _rpm_limit: u32, rpd_limit: u32) -> Self {
        Self {
            index,
            api_key,
            rpm: SlidingWindowCounter::new(Duration::from_secs(60)),
            rpd: DailyCounter::new(rpd_limit),
            last_used: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 获取当前状态
    pub fn status(&self) -> KeyStatus {
        if self.rpd.is_disabled() {
            return KeyStatus::Disabled;
        }
        if self.rpm.count() >= self.rpd.limit {
            return KeyStatus::RateLimited;
        }
        KeyStatus::Available
    }

    /// 尝试占用此密钥（发送请求前调用）
    pub fn try_acquire(&self) -> bool {
        // 先检查RPD
        if !self.rpd.try_increment() {
            tracing::warn!("密钥 {} 已达到每日限制", self.index);
            return false;
        }

        // 再检查RPM
        if !self.rpm.try_increment(self.rpd.limit) {
            // 回滚RPD计数
            self.rpd.count.fetch_sub(1, Ordering::Relaxed);
            tracing::warn!("密钥 {} 已达到每分钟限制", self.index);
            return false;
        }

        // 记录使用时间
        self.last_used.store(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            Ordering::Relaxed,
        );

        true
    }

    /// 释放此密钥（请求完成后调用）
    #[allow(dead_code)]
    pub fn release(&self) {
        // 当前设计中，请求完成后不需要特殊处理
        // 因为计数器是滑动窗口，会自动过期
    }

    /// 获取RPM计数
    pub fn rpm_count(&self) -> u32 {
        self.rpm.count()
    }

    /// 获取RPD计数
    pub fn rpd_count(&self) -> u32 {
        self.rpd.count()
    }

    /// 获取RPD限制
    pub fn rpd_limit(&self) -> u32 {
        self.rpd.limit
    }

    /// 最后使用时间（Unix时间戳）
    pub fn last_used(&self) -> Option<u64> {
        let ts = self.last_used.load(Ordering::Relaxed);
        if ts == 0 {
            None
        } else {
            Some(ts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sliding_window() {
        let counter = SlidingWindowCounter::new(Duration::from_millis(100));

        // 100ms窗口内最多5个请求
        for _ in 0..5 {
            assert!(counter.try_increment(5));
        }

        // 第6个应该被拒绝
        assert!(!counter.try_increment(5));

        // 等待窗口过期
        std::thread::sleep(Duration::from_millis(110));

        // 现在应该可以再次添加
        assert!(counter.try_increment(5));
    }

    #[test]
    fn test_daily_counter_limit() {
        let counter = DailyCounter::new(10);

        for _ in 0..10 {
            assert!(counter.try_increment());
        }

        // 第11个应该被拒绝
        assert!(!counter.try_increment());

        // 计数应该是10
        assert_eq!(counter.count(), 10);
    }
}
