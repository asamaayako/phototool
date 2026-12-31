//! 仅由 CLI / worker 入口安装。信号处理器只设置标志，文件清理由正常控制流执行。
use std::sync::atomic::{AtomicBool, Ordering};

pub const CANCELLED: u8 = 130;
static STOP: AtomicBool = AtomicBool::new(false);

pub fn requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub fn request() {
    STOP.store(true, Ordering::Relaxed);
}

pub fn install_signals() {
    #[cfg(unix)]
    {
        use std::ffi::c_int;
        extern "C" fn stop(_: c_int) {
            request();
        }
        unsafe extern "C" {
            fn signal(sig: c_int, handler: extern "C" fn(c_int)) -> usize;
        }
        // SAFETY: SIGINT (2) 和 SIGTERM (15) 只在独立工具进程中注册。
        // 静态 C 回调只做无锁原子写入，不使用分配、锁或 I/O。
        unsafe {
            signal(2, stop);
            signal(15, stop);
        }
    }
}

#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("已取消，已发布的文件保留")
    }
}

impl std::error::Error for Cancelled {}

pub fn checkpoint() -> Result<(), Cancelled> {
    if requested() { Err(Cancelled) } else { Ok(()) }
}

pub fn cancelled(output: &std::path::Path) -> u8 {
    eprintln!("{}。输出目录 {}", Cancelled, output.display());
    CANCELLED
}
