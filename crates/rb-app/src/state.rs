//! 扫描状态管理：按代际隔离的取消标志与扫描中标记。
//!
//! 取消必须绑定到「领取扫描权那一刻的代际」：上一轮迟到的取消请求
//! 不得落到紧随其后的新一轮（批量体检衔接时尤其容易触发）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Default)]
struct ScanSlot {
    generation: u64,
    scanning: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
}

/// 扫描运行时状态。代际、扫描中标记与取消标志在同一把锁下更新，
/// 使「校验代际 + 置取消」成为单个临界区；引擎侧只拿到本代专属的
/// `Arc<AtomicBool>`，不共享给其它代。
///
/// `Send + Sync` 安全，经 `tauri::Builder::manage` 注入。
pub struct ScanState {
    slot: Mutex<ScanSlot>,
}

impl ScanState {
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(ScanSlot::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ScanSlot> {
        // 锁中毒只可能是先前持锁线程 panic；恢复内部状态继续，不让后续扫描永久卡死。
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 领取扫描权：返回本轮代际号与专属取消标志；已有扫描在跑时返回 Err。
    ///
    /// 已置取消标志、但尚未收尾退出的旧轮次可以被新扫描取代：取消是用户明确
    /// 意图，若仍报「已有扫描正在进行」，快速「取消 → 立即重扫」会偶发失败。
    /// 代际号递增后，旧轮 `finish_scan(旧代)` 不会清理新轮状态，旧轮迟到
    /// 事件也由前端代际过滤丢弃。
    pub fn begin_scan(&self) -> Result<(u64, Arc<AtomicBool>), String> {
        let mut slot = self.lock();
        if slot.scanning {
            let superseded_cancelled = slot
                .cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst));
            if !superseded_cancelled {
                return Err("已有扫描正在进行，请先等待完成或取消".to_owned());
            }
        }
        slot.scanning = true;
        slot.generation += 1;
        // 每一代都新建一个取消标志，绝不复用——否则迟到的取消会污染新一轮。
        let cancel_flag = Arc::new(AtomicBool::new(false));
        slot.cancel_flag = Some(Arc::clone(&cancel_flag));
        Ok((slot.generation, cancel_flag))
    }

    /// 取消指定代际：代际校验与置位在同一临界区完成。
    /// 旧代的迟到取消返回 Err，不会碰到新一代的标志。
    pub fn cancel_scan(&self, generation: u64) -> Result<(), String> {
        let slot = self.lock();
        if !slot.scanning || slot.generation != generation {
            return Err("当前没有匹配的进行中扫描，取消未生效".to_owned());
        }
        if let Some(flag) = &slot.cancel_flag {
            flag.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// 结束指定代际：仅当代际匹配才清理状态，返回该轮是否被取消。
    pub fn finish_scan(&self, generation: u64) -> bool {
        let mut slot = self.lock();
        if slot.generation != generation {
            return false;
        }
        let cancelled = slot
            .cancel_flag
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false);
        slot.scanning = false;
        slot.cancel_flag = None;
        cancelled
    }
}

impl Default for ScanState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 取消只作用于本代_迟到取消不影响下一轮() {
        let state = ScanState::new();
        let (gen1, flag1) = state.begin_scan().expect("第一轮应领取成功");
        assert!(!flag1.load(Ordering::SeqCst));
        state.cancel_scan(gen1).expect("第一轮取消应生效");
        assert!(flag1.load(Ordering::SeqCst));
        assert!(state.finish_scan(gen1));

        let (gen2, flag2) = state.begin_scan().expect("第二轮应领取成功");
        assert_ne!(gen1, gen2);
        assert!(!flag2.load(Ordering::SeqCst), "新一轮取消标志应全新");
        assert!(
            state.cancel_scan(gen1).is_err(),
            "旧代取消必须被拒绝，不得落到新代"
        );
        assert!(!flag2.load(Ordering::SeqCst), "旧代取消泄漏到新代");
        assert!(!state.finish_scan(gen1), "旧代收尾不得清掉新代状态");
        assert!(state.cancel_scan(gen2).is_ok());
        assert!(state.finish_scan(gen2));
        assert!(state.cancel_scan(gen2).is_err(), "结束后再取消应拒绝");
    }

    #[test]
    fn 并发扫描权只允许一个领取者() {
        let state = ScanState::new();
        let (gen, _flag) = state.begin_scan().expect("首次领取成功");
        assert!(state.begin_scan().is_err(), "已有扫描时不得再领取");
        assert!(state.cancel_scan(gen + 1).is_err(), "错误代际取消应拒绝");
        assert!(!state.finish_scan(gen), "未取消的扫描收尾应返回 false");
    }

    #[test]
    fn 已取消但未退出的旧轮可被新扫描取代() {
        let state = ScanState::new();
        let (gen1, flag1) = state.begin_scan().expect("首轮领取成功");
        state.cancel_scan(gen1).expect("取消首轮");
        // 首轮尚未 finish（取消响应有延迟）时即可领新一轮，不再报占用。
        let (gen2, flag2) = state.begin_scan().expect("取消后的旧轮不得阻塞新扫描");
        assert!(gen2 > gen1);
        assert!(flag1.load(Ordering::SeqCst), "旧轮取消标志应保持置位");
        assert!(!flag2.load(Ordering::SeqCst), "新轮取消标志必须全新");
        // 旧轮迟到收尾不得清掉新轮状态。
        assert!(!state.finish_scan(gen1));
        assert!(state.cancel_scan(gen2).is_ok(), "新轮仍应处于可取消状态");
        assert!(state.finish_scan(gen2));
        assert!(state.cancel_scan(gen2).is_err(), "结束后再取消应拒绝");
    }

    #[test]
    fn 换代瞬间并发取消不泄漏到新代() {
        let state = Arc::new(ScanState::new());
        let (gen1, flag1) = state.begin_scan().expect("首轮领取成功");
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let s = Arc::clone(&state);
        let b = Arc::clone(&barrier);
        let handle = std::thread::spawn(move || {
            b.wait();
            for _ in 0..1000 {
                let _ = s.cancel_scan(gen1);
            }
        });
        barrier.wait();
        // 首轮是否被取消取决于并发时序；这里只关心换代后标志不泄漏。
        state.finish_scan(gen1);
        let (gen2, flag2) = state.begin_scan().expect("第二轮领取成功");
        assert!(gen2 > gen1, "换代必须单调递增");
        handle.join().expect("取消线程应正常结束");
        assert!(
            !flag2.load(Ordering::SeqCst),
            "旧代并发取消不得污染新代标志"
        );
        // 首轮标志是否被置位取决于线程时序，不影响新代结论。
        let _ = flag1;
    }
}
