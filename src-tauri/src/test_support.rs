//! 测试专用共享设施(仅 cfg(test) 编译)。

/// 进程级测试状态锁: server 运行时 LIFECYCLE(stop_generation/stopping 标志、
/// running_slot 单例)、share 域 pairing/connect runtime、worker manager、
/// supervisor 单例、日志文件都是全局, 并行测试线程互相清场/启停会把别的测试打到
/// "pairing-not-found"/"connect-runtime-stopped"/503"服务正在停止"/端口漂移。
/// 走这些全局的测试持有本锁到测试结束(2026-12-25 并行 flake 12/12 复现实锤;
/// CI 的 --test-threads=1 一直在绕这个问题)。纯函数测试不取锁, 保持并行。
/// server::tests::SERIAL 是本锁的重导出别名(同一把锁, 勿再新建串行锁)。
#[cfg(test)]
pub(crate) static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn state_lock() -> std::sync::MutexGuard<'static, ()> {
    STATE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
