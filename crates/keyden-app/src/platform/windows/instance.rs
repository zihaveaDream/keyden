//! Windows 单实例协调。
//!
//! 命名对象固定为 `Local\keyden-gpui-<SID>-<profile>-mutex` 与同前缀 `-wake`。
//! 主实例持有互斥体与唤醒/停止事件，后台线程阻塞等待唤醒并投递到异步通道。

use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::slice;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use async_channel::{Sender, TrySendError};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Security::{
    GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcessToken, SetEvent,
    WaitForMultipleObjects, INFINITE,
};

/// 单实例守卫；仅在成功成为主实例时返回。
pub struct Instance {
    // 字段声明顺序即析构顺序：先释放互斥体，再释放本实例对两类事件的强引用。
    _mutex: OwnedHandle,
    // 主实例持有唤醒事件强引用；等待线程也持有自己的 Arc 克隆，
    // 因此即使异常路径跳过 join，句柄也会在线程退出后才真正关闭。
    _wake_event: Arc<OwnedHandle>,
    // 停止事件由主实例与等待线程共享强引用，用于通知线程退出并保障其等待期间句柄存活。
    stop_event: Arc<OwnedHandle>,
    wait_thread: Option<JoinHandle<()>>,
}

impl Instance {
    /// 尝试成为当前用户、当前 profile 的主实例。
    ///
    /// 若已有主实例则仅唤醒它并返回 `Ok(None)`。
    pub fn acquire(wake: Sender<()>) -> Result<Option<Self>, String> {
        let sid = current_sid_hex()?;
        let profile = if cfg!(feature = "migration-fixture") {
            "fixture"
        } else {
            "app"
        };
        let prefix = format!("Local\\keyden-gpui-{sid}-{profile}");
        let mutex_name = format!("{prefix}-mutex");
        let wake_name = format!("{prefix}-wake");
        acquire_named(&mutex_name, &wake_name, wake)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // 先通知等待线程停止，再 join；只有停止成功才等待线程退出。
        let stop_handle = HANDLE(self.stop_event.as_raw_handle());
        // SAFETY: stop_event 由本实例与等待线程的 Arc 强引用共同保障有效。
        if let Err(err) = unsafe { SetEvent(stop_handle) } {
            // 不 join：等待线程仍持有事件强引用，避免关闭其正在等待的句柄。
            eprintln!("keyden: 通知单实例等待线程停止失败：{err}");
            return;
        }
        if let Some(join) = self.wait_thread.take() {
            if join.join().is_err() {
                eprintln!("keyden: 单实例唤醒线程异常退出");
            }
        }
    }
}

/// 使用给定对象名执行单实例获取；测试通过独立前缀复用该入口。
fn acquire_named(
    mutex_name: &str,
    wake_name: &str,
    wake: Sender<()>,
) -> Result<Option<Instance>, String> {
    let mutex_wide = wide(mutex_name);
    let wake_wide = wide(wake_name);

    // 先创建自动重置唤醒事件；双方都持有其句柄直到各自流程结束，避免启动竞态。
    // SAFETY: 传入合法的 UTF-16 空终止字符串指针，属性为空指针。
    let wake_raw = unsafe { CreateEventW(None, false, false, PCWSTR(wake_wide.as_ptr())) }
        .map_err(|e| format!("创建唤醒事件失败：{e}"))?;
    // SAFETY: wake_raw 为刚创建的合法事件句柄，仅在此处交给 OwnedHandle 接管一次。
    let wake_event = Arc::new(unsafe { OwnedHandle::from_raw_handle(wake_raw.0) });

    // 创建非拥有互斥体，并立即读取 GetLastError 判断是否已存在。
    // SAFETY: 传入合法的 UTF-16 空终止字符串指针，属性为空指针。
    let mutex_raw = unsafe { CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr())) }
        .map_err(|e| format!("创建单实例互斥体失败：{e}"))?;
    // SAFETY: 紧随 CreateMutexW 调用 GetLastError，期间无其他可能改写错误码的调用。
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: mutex_raw 为刚创建的合法互斥体句柄，仅在此处交给 OwnedHandle 接管一次。
    let mutex = unsafe { OwnedHandle::from_raw_handle(mutex_raw.0) };

    if already_exists {
        // 已有主实例：只唤醒它，随后由 RAII 关闭本地句柄。
        let wake_handle = HANDLE(wake_event.as_raw_handle());
        // SAFETY: wake_event 由本地 Arc 强引用持有且有效。
        unsafe { SetEvent(wake_handle) }.map_err(|e| format!("唤醒主实例失败：{e}"))?;
        return Ok(None);
    }

    // 主实例：停止事件不命名，仅在本进程内使用且初始未触发。
    // SAFETY: 匿名事件无需名称指针，属性为空指针。
    let stop_raw = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
        .map_err(|e| format!("创建停止事件失败：{e}"))?;
    // SAFETY: stop_raw 为刚创建的合法事件句柄，仅在此处交给 OwnedHandle 接管一次。
    let stop_event = Arc::new(unsafe { OwnedHandle::from_raw_handle(stop_raw.0) });

    // 等待线程持有各自专用的 Arc 强引用，保证其阻塞等待期间事件句柄始终有效。
    let stop_for_thread = Arc::clone(&stop_event);
    let wake_for_thread = Arc::clone(&wake_event);
    let wait_thread = thread::Builder::new()
        .name("keyden-instance-wake".to_string())
        .spawn(move || wait_for_wake(stop_for_thread, wake_for_thread, wake))
        .map_err(|e| format!("启动唤醒线程失败：{e}"))?;

    Ok(Some(Instance {
        _mutex: mutex,
        _wake_event: wake_event,
        stop_event,
        wait_thread: Some(wait_thread),
    }))
}

/// 阻塞等待停止或唤醒事件，不轮询。
fn wait_for_wake(stop_event: Arc<OwnedHandle>, wake_event: Arc<OwnedHandle>, wake: Sender<()>) {
    // 本线程持有两类事件的 Arc 强引用，函数返回前句柄不会被关闭。
    let handles = [
        HANDLE(stop_event.as_raw_handle()),
        HANDLE(wake_event.as_raw_handle()),
    ];
    let wake_index = WAIT_OBJECT_0.0 + 1;
    loop {
        // SAFETY: handles 数组有效，等待不会修改句柄状态；INFINITE 表示直到事件触发。
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            // 收到停止信号，退出线程。
            break;
        }
        if waited.0 == wake_index {
            // 仅尝试投递；通道满时合并丢弃，关闭时退出线程。
            match wake.try_send(()) {
                Ok(()) => {}
                Err(TrySendError::Full(())) => {}
                Err(TrySendError::Closed(())) => break,
            }
        } else {
            // SAFETY: 在等待错误路径立即读取 GetLastError 获取错误码。
            let err = unsafe { GetLastError() };
            eprintln!(
                "keyden: 单实例等待失败 wait=0x{:08x} error={}",
                waited.0, err.0
            );
            break;
        }
    }
}

/// 读取当前进程令牌用户 SID，并按实际长度转换为十六进制字符串。
fn current_sid_hex() -> Result<String, String> {
    let mut token_raw = HANDLE::default();
    // SAFETY: 当前进程伪句柄有效，token_raw 指针可写；仅请求 TOKEN_QUERY。
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) }
        .map_err(|e| format!("打开当前进程令牌失败：{e}"))?;
    // SAFETY: token_raw 为刚打开的合法令牌句柄，仅在此处交给 OwnedHandle 接管一次。
    let token = unsafe { OwnedHandle::from_raw_handle(token_raw.0) };
    let token_handle = HANDLE(token.as_raw_handle());

    let mut needed = 0u32;
    // SAFETY: 空缓冲区用于查询所需字节数，返回错误属预期流程。
    let _ = unsafe { GetTokenInformation(token_handle, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return Err("查询令牌用户信息长度失败".to_string());
    }

    // 按 usize 分配以保证 TOKEN_USER 所需指针对齐。
    let words = (needed as usize).div_ceil(size_of::<usize>());
    let mut buffer = vec![0usize; words];
    // SAFETY: 缓冲区按所需长度分配且满足对齐，token 句柄仍然有效。
    unsafe {
        GetTokenInformation(
            token_handle,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .map_err(|e| format!("读取令牌用户信息失败：{e}"))?;

    // SAFETY: buffer 起始地址按 TOKEN_USER 对齐，且长度由系统写入保证。
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: sid 指向缓冲区内的有效 SID 结构。
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    if sid_len == 0 {
        return Err("获取用户 SID 长度失败".to_string());
    }
    // SAFETY: sid 有效且 sid_len 为实际字节长度，生命周期覆盖本次切片读取。
    let bytes = unsafe { slice::from_raw_parts(sid.0 as *const u8, sid_len) };
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// 转为带空终止符的 UTF-16 缓冲区。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    /// 生成独立测试前缀，避免与正式对象名冲突。
    fn test_names() -> (String, String) {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let prefix = format!("Local\\keyden-gpui-test-{pid}-{seq}");
        (format!("{prefix}-mutex"), format!("{prefix}-wake"))
    }

    /// 在 2 秒内等待一次唤醒信号。
    fn recv_within(rx: &async_channel::Receiver<()>) -> Result<(), String> {
        let rx = rx.clone();
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = done_tx.send(rx.recv_blocking().is_ok());
        });
        match done_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(true) => Ok(()),
            Ok(false) => Err("唤醒通道已关闭".to_string()),
            Err(_) => Err("等待唤醒超时（2 秒）".to_string()),
        }
    }

    #[test]
    fn 首次获取_二次唤醒_释放后重入() {
        let (mutex_name, wake_name) = test_names();
        let (tx, rx) = async_channel::bounded(1);

        // 首次获取应成为主实例。
        let first = acquire_named(&mutex_name, &wake_name, tx)
            .expect("首次获取不应失败")
            .expect("首次获取应持有实例");
        assert!(rx.is_empty());

        // 二次获取返回 None 并唤醒主实例。
        let (tx2, _rx2) = async_channel::bounded(1);
        let second = acquire_named(&mutex_name, &wake_name, tx2).expect("二次获取不应失败");
        assert!(second.is_none(), "二次获取不应持有实例");
        recv_within(&rx).expect("二次获取应唤醒主实例");

        // 主实例存活期间再次被唤醒，验证等待线程持续工作。
        let (tx3, _rx3) = async_channel::bounded(1);
        let third = acquire_named(&mutex_name, &wake_name, tx3).expect("再次获取不应失败");
        assert!(third.is_none(), "再次获取不应持有实例");
        recv_within(&rx).expect("再次获取应唤醒主实例");

        // 释放后应可重入并再次响应唤醒。
        drop(first);
        let (tx4, rx4) = async_channel::bounded(1);
        let reentered = acquire_named(&mutex_name, &wake_name, tx4)
            .expect("释放后获取不应失败")
            .expect("释放后应重新持有实例");
        assert!(rx4.is_empty());

        let (tx5, _rx5) = async_channel::bounded(1);
        let other = acquire_named(&mutex_name, &wake_name, tx5).expect("重入后二次获取不应失败");
        assert!(other.is_none(), "重入后二次获取不应持有实例");
        recv_within(&rx4).expect("重入后应被唤醒");

        drop(reentered);
    }
}
