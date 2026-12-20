//! Windows 当前用户开机启动项。
//!
//! 仅读写 HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Run 下的 `keyden` 值，
//! 不触碰其他值、其他用户、任务计划或 StartupApproved 覆盖项。

use std::path::Path;

#[cfg(not(feature = "migration-fixture"))]
use windows::core::PCWSTR;
#[cfg(not(feature = "migration-fixture"))]
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    ERROR_UNSUPPORTED_TYPE,
};
#[cfg(not(feature = "migration-fixture"))]
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};

/// 当前用户 Run 子键。
#[cfg(not(feature = "migration-fixture"))]
const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
/// 既有自启项值名。
#[cfg(not(feature = "migration-fixture"))]
const VALUE_NAME: &str = "keyden";

/// 静默启动参数（含前导空格）。
const HIDDEN_SUFFIX: &str = " --hidden";
/// 意外内容固定错误码。
const ERR_CONFLICT: &str = "conflict";
/// 当前程序路径无效。
const ERR_PATH: &str = "autostart_path_invalid";
/// 读取注册表失败。
const ERR_READ: &str = "autostart_read_failed";
/// 写入启动项失败。
const ERR_WRITE: &str = "autostart_write_failed";
/// 删除启动项失败。
const ERR_DELETE: &str = "autostart_delete_failed";
/// 回读结果与预期不符。
const ERR_VERIFY: &str = "autostart_verify_failed";

/// 可识别的当前可执行文件名（候选、安装与便携）。
const CURRENT_EXE_NAMES: [&str; 3] = ["keyden.exe", "keyden-app.exe", "keyden-gpui.exe"];
/// 升级前旧版可执行文件名后缀。
const LEGACY_EXE_NAMES: [&str; 2] = ["keyden.exe", "keyden-app.exe"];

/// 读取结果：缺失、字符串值或其他意外内容。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadState {
    Missing,
    Value(String),
    Unexpected,
}

/// 启动项存储抽象；正常构建使用 Win32，单测注入内存替身。
trait AutostartBackend {
    fn read(&self) -> Result<ReadState, ()>;
    fn write(&self, value: &str) -> Result<(), ()>;
    fn delete(&self) -> Result<(), ()>;
}

/// 查询当前用户是否已启用 keyden 开机自启。
#[cfg(not(feature = "migration-fixture"))]
pub fn enabled() -> Result<bool, String> {
    enabled_with(&Win32Backend, &current_executable()?)
}

/// 查询夹具进程内的启动项状态（不访问系统）。
#[cfg(feature = "migration-fixture")]
pub fn enabled() -> Result<bool, String> {
    enabled_with(&fixture::FixtureBackend, fixture::EXE)
}

/// 启用或关闭当前用户的 keyden 开机自启。
#[cfg(not(feature = "migration-fixture"))]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    set_enabled_with(&Win32Backend, &current_executable()?, enabled)
}

/// 在夹具进程内切换启动项（不访问系统）。
#[cfg(feature = "migration-fixture")]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    set_enabled_with(&fixture::FixtureBackend, fixture::EXE, enabled)
}

fn enabled_with<B: AutostartBackend>(backend: &B, exe: &str) -> Result<bool, String> {
    validate_exe(exe)?;
    match backend.read().map_err(|_| ERR_READ.to_string())? {
        ReadState::Missing => Ok(false),
        ReadState::Value(value) if matches_current(&value, exe) => Ok(true),
        ReadState::Value(_) | ReadState::Unexpected => Err(ERR_CONFLICT.to_string()),
    }
}

fn set_enabled_with<B: AutostartBackend>(
    backend: &B,
    exe: &str,
    enable: bool,
) -> Result<(), String> {
    let expected = command_line(exe)?;
    if enable {
        match backend.read().map_err(|_| ERR_READ.to_string())? {
            ReadState::Missing => {}
            ReadState::Value(value) if matches_current(&value, exe) => {}
            ReadState::Value(_) | ReadState::Unexpected => return Err(ERR_CONFLICT.to_string()),
        }
        backend
            .write(&expected)
            .map_err(|_| ERR_WRITE.to_string())?;
        match backend.read().map_err(|_| ERR_READ.to_string())? {
            ReadState::Value(value) if value == expected => Ok(()),
            _ => Err(ERR_VERIFY.to_string()),
        }
    } else {
        match backend.read().map_err(|_| ERR_READ.to_string())? {
            ReadState::Missing => return Ok(()),
            ReadState::Value(value) if matches_current(&value, exe) => {}
            ReadState::Value(_) | ReadState::Unexpected => return Err(ERR_CONFLICT.to_string()),
        }
        backend.delete().map_err(|_| ERR_DELETE.to_string())?;
        match backend.read().map_err(|_| ERR_READ.to_string())? {
            ReadState::Missing => Ok(()),
            _ => Err(ERR_VERIFY.to_string()),
        }
    }
}

/// 校验程序路径为可写入 Run 项的绝对路径。
fn validate_exe(exe: &str) -> Result<(), String> {
    let path = Path::new(exe);
    if exe.is_empty()
        || exe.contains('"')
        || exe.contains('\0')
        || exe.ends_with('\\')
        || exe.ends_with('/')
        || !path.is_absolute()
        || path.file_name().is_none()
        || path.parent().is_none()
    {
        return Err(ERR_PATH.to_string());
    }
    Ok(())
}

/// 生成启用时的固定命令行。
fn command_line(exe: &str) -> Result<String, String> {
    validate_exe(exe)?;
    Ok(format!("\"{}\"{}", exe, HIDDEN_SUFFIX))
}

/// 判断既有值是否属于当前程序。
fn matches_current(value: &str, exe: &str) -> bool {
    let Some((candidate, quoted)) = value_path(value) else {
        return false;
    };
    if candidate.eq_ignore_ascii_case(exe) {
        return true;
    }
    !quoted && legacy_same_program(candidate, exe)
}

/// 解析 `"<路径>" --hidden` 或无引号的 `<路径> --hidden`，返回路径及是否带引号。
fn value_path(value: &str) -> Option<(&str, bool)> {
    let (path, quoted, tail) = if let Some(rest) = value.strip_prefix('"') {
        let close = rest.find('"')?;
        (&rest[..close], true, rest.get(close + 1..)?)
    } else {
        (value.strip_suffix(HIDDEN_SUFFIX)?, false, HIDDEN_SUFFIX)
    };
    if tail != HIDDEN_SUFFIX
        || path.is_empty()
        || path.contains('"')
        || path.contains('\0')
        || path.ends_with('\\')
        || path.ends_with('/')
    {
        return None;
    }
    Some((path, quoted))
}

/// 识别升级前同目录的 keyden.exe / keyden-app.exe 旧项。
fn legacy_same_program(candidate: &str, current: &str) -> bool {
    let (Some((candidate_dir, candidate_name)), Some((current_dir, current_name))) =
        (split_path(candidate), split_path(current))
    else {
        return false;
    };
    candidate_dir.eq_ignore_ascii_case(current_dir)
        && LEGACY_EXE_NAMES
            .iter()
            .any(|name| candidate_name.eq_ignore_ascii_case(name))
        && CURRENT_EXE_NAMES
            .iter()
            .any(|name| current_name.eq_ignore_ascii_case(name))
}

/// 拆分绝对路径为目录与文件名，供不依赖文件系统的比较使用。
fn split_path(text: &str) -> Option<(&str, &str)> {
    let path = Path::new(text);
    if !path.is_absolute() {
        return None;
    }
    Some((path.parent()?.to_str()?, path.file_name()?.to_str()?))
}

#[cfg(not(feature = "migration-fixture"))]
fn current_executable() -> Result<String, String> {
    let path = std::env::current_exe().map_err(|_| ERR_PATH.to_string())?;
    let exe = path.to_str().ok_or_else(|| ERR_PATH.to_string())?;
    validate_exe(exe)?;
    Ok(exe.to_string())
}

#[cfg(not(feature = "migration-fixture"))]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(not(feature = "migration-fixture"))]
struct Win32Backend;

#[cfg(not(feature = "migration-fixture"))]
impl AutostartBackend for Win32Backend {
    fn read(&self) -> Result<ReadState, ()> {
        let key = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        let mut bytes: u32 = 0;
        // SAFETY: key/name 是带空终止符且存活到调用结束的 UTF-16 缓冲区；
        // 首次调用不写入数据，仅通过 pcbdata 查询所需字节数，系统不保留任何指针。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut bytes),
            )
        };
        match status {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_NOT_FOUND => {
                return Ok(ReadState::Missing)
            }
            ERROR_UNSUPPORTED_TYPE => return Ok(ReadState::Unexpected),
            _ => return Err(()),
        }
        if bytes == 0 || bytes % 2 != 0 {
            return Ok(ReadState::Unexpected);
        }
        let mut buffer = vec![0u16; bytes as usize / 2];
        // SAFETY: key/name 缓冲区仍在调用期间存活；buffer 长度与 bytes 字节数匹配且可写，
        // RegGetValueW 最多写入 bytes 字节并在返回后不保留指针。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
                Some(&mut bytes),
            )
        };
        if status != ERROR_SUCCESS {
            return match status {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_NOT_FOUND => {
                    Ok(ReadState::Missing)
                }
                ERROR_UNSUPPORTED_TYPE => Ok(ReadState::Unexpected),
                _ => Err(()),
            };
        }
        let read_bytes = bytes as usize;
        if read_bytes == 0 || read_bytes % 2 != 0 || read_bytes > buffer.len() * 2 {
            return Ok(ReadState::Unexpected);
        }
        let mut text = match String::from_utf16(&buffer[..read_bytes / 2]) {
            Ok(text) => text,
            Err(_) => return Ok(ReadState::Unexpected),
        };
        if text.ends_with('\0') {
            text.pop();
        }
        Ok(ReadState::Value(text))
    }

    fn write(&self, value: &str) -> Result<(), ()> {
        let key = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = u32::try_from(data.len() * 2).map_err(|_| ())?;
        // SAFETY: key/name/data 均为带空终止符且在调用期间存活的 UTF-16 缓冲区；
        // data 长度为 bytes 字节，RegSetKeyValueW 复制数据且不保留指针。
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                REG_SZ.0,
                Some(data.as_ptr().cast::<std::ffi::c_void>()),
                bytes,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(())
        }
    }

    fn delete(&self) -> Result<(), ()> {
        let key = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        // SAFETY: key/name 是带空终止符且在调用期间存活的 UTF-16 缓冲区；
        // RegDeleteKeyValueW 仅删除指定值，不保留指针，缺失视为已关闭。
        let status = unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
            )
        };
        if status == ERROR_SUCCESS
            || status == ERROR_FILE_NOT_FOUND
            || status == ERROR_PATH_NOT_FOUND
            || status == ERROR_NOT_FOUND
        {
            Ok(())
        } else {
            Err(())
        }
    }
}

/// 隔离夹具：只在进程内存中保存状态，不调用任何系统接口。
#[cfg(feature = "migration-fixture")]
mod fixture {
    use std::sync::Mutex;

    use super::{AutostartBackend, ReadState};

    /// 夹具固定程序路径（含空格），不读取真实运行环境。
    pub(super) const EXE: &str = r"C:\Program Files\keyden\keyden-gpui.exe";

    static STORE: Mutex<Option<String>> = Mutex::new(None);

    pub(super) struct FixtureBackend;

    impl AutostartBackend for FixtureBackend {
        fn read(&self) -> Result<ReadState, ()> {
            let guard = STORE.lock().map_err(|_| ())?;
            Ok(match guard.as_deref() {
                None => ReadState::Missing,
                Some(value) => ReadState::Value(value.to_string()),
            })
        }

        fn write(&self, value: &str) -> Result<(), ()> {
            let mut guard = STORE.lock().map_err(|_| ())?;
            *guard = Some(value.to_string());
            Ok(())
        }

        fn delete(&self) -> Result<(), ()> {
            let mut guard = STORE.lock().map_err(|_| ())?;
            *guard = None;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use super::*;

    const WITH_SPACES: &str = r"C:\Program Files\keyden\keyden-gpui.exe";
    const WITH_CHINESE: &str = r"D:\应用 程序\Keyden 工具\keyden-gpui.exe";

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Event {
        Read,
        Write(String),
        Delete,
    }

    #[derive(Default)]
    struct MockState {
        value: Option<String>,
        reads: VecDeque<Result<ReadState, ()>>,
        writes: VecDeque<Result<(), ()>>,
        deletes: VecDeque<Result<(), ()>>,
        events: Vec<Event>,
    }

    struct MockBackend {
        state: Rc<RefCell<MockState>>,
    }

    impl AutostartBackend for MockBackend {
        fn read(&self) -> Result<ReadState, ()> {
            let mut state = self.state.borrow_mut();
            state.events.push(Event::Read);
            if let Some(scripted) = state.reads.pop_front() {
                return scripted;
            }
            Ok(match state.value.clone() {
                None => ReadState::Missing,
                Some(value) => ReadState::Value(value),
            })
        }

        fn write(&self, value: &str) -> Result<(), ()> {
            let mut state = self.state.borrow_mut();
            state.events.push(Event::Write(value.to_string()));
            let result = state.writes.pop_front().unwrap_or(Ok(()));
            if result.is_ok() {
                state.value = Some(value.to_string());
            }
            result
        }

        fn delete(&self) -> Result<(), ()> {
            let mut state = self.state.borrow_mut();
            state.events.push(Event::Delete);
            let result = state.deletes.pop_front().unwrap_or(Ok(()));
            if result.is_ok() {
                state.value = None;
            }
            result
        }
    }

    fn fake(initial: Option<&str>) -> (MockBackend, Rc<RefCell<MockState>>) {
        let state = Rc::new(RefCell::new(MockState {
            value: initial.map(str::to_string),
            ..MockState::default()
        }));
        (
            MockBackend {
                state: Rc::clone(&state),
            },
            state,
        )
    }

    fn canonical(exe: &str) -> String {
        format!("\"{}\"{}", exe, HIDDEN_SUFFIX)
    }

    fn legacy(exe: &str) -> String {
        format!("{}{}", exe, HIDDEN_SUFFIX)
    }

    #[test]
    fn missing_is_disabled_and_read_failure_differs() {
        let (backend, state) = fake(None);
        assert_eq!(enabled_with(&backend, WITH_SPACES), Ok(false));
        assert_eq!(state.borrow().events, vec![Event::Read]);

        let (backend, state) = fake(None);
        state.borrow_mut().reads.push_back(Err(()));
        assert_eq!(
            enabled_with(&backend, WITH_SPACES),
            Err(ERR_READ.to_string())
        );

        for enable in [true, false] {
            let (backend, state) = fake(None);
            state.borrow_mut().reads.push_back(Err(()));
            assert_eq!(
                set_enabled_with(&backend, WITH_SPACES, enable),
                Err(ERR_READ.to_string())
            );
            assert_eq!(state.borrow().events, vec![Event::Read]);
            assert_eq!(state.borrow().value, None);
        }
    }

    #[test]
    fn enable_writes_quoted_path_and_reads_back() {
        for exe in [WITH_SPACES, WITH_CHINESE] {
            let expected = canonical(exe);
            let (backend, state) = fake(None);
            assert_eq!(set_enabled_with(&backend, exe, true), Ok(()));
            assert_eq!(state.borrow().value.as_deref(), Some(expected.as_str()));
            assert_eq!(
                state.borrow().events,
                vec![Event::Read, Event::Write(expected.clone()), Event::Read]
            );
            assert_eq!(enabled_with(&backend, exe), Ok(true));

            assert_eq!(set_enabled_with(&backend, exe, false), Ok(()));
            assert_eq!(state.borrow().value, None);
            assert_eq!(enabled_with(&backend, exe), Ok(false));
        }
    }

    #[test]
    fn legacy_unquoted_entry_is_compatible() {
        let cases = [
            (r"C:\Program Files\keyden\keyden-app.exe", WITH_SPACES),
            (r"C:\Program Files\keyden\keyden.exe", WITH_SPACES),
            (r"c:\program files\KEYDEN\KEYDEN-APP.EXE", WITH_SPACES),
            (WITH_SPACES, WITH_SPACES),
            (
                r"C:\Program Files\keyden\keyden.exe",
                r"C:\Program Files\keyden\keyden-app.exe",
            ),
            (r"D:\应用 程序\Keyden 工具\keyden-app.exe", WITH_CHINESE),
            (r"D:\应用 程序\Keyden 工具\keyden.exe", WITH_CHINESE),
        ];
        for (legacy_path, exe) in cases {
            let old = legacy(legacy_path);
            let (backend, state) = fake(Some(&old));
            assert_eq!(enabled_with(&backend, exe), Ok(true), "{}", old);

            // 旧项兼容：启用时覆盖为规范格式，关闭时允许删除该值。
            assert_eq!(set_enabled_with(&backend, exe, true), Ok(()));
            assert_eq!(
                state.borrow().value.as_deref(),
                Some(canonical(exe).as_str())
            );

            let (backend, state) = fake(Some(&old));
            assert_eq!(set_enabled_with(&backend, exe, false), Ok(()));
            assert_eq!(state.borrow().value, None);
            assert_eq!(
                state.borrow().events,
                vec![Event::Read, Event::Delete, Event::Read]
            );
        }
    }

    fn assert_conflict(value: &str, exe: &str) {
        let (backend, state) = fake(Some(value));
        assert_eq!(enabled_with(&backend, exe), Err(ERR_CONFLICT.to_string()));
        assert_eq!(state.borrow().events, vec![Event::Read]);

        for enable in [true, false] {
            let (backend, state) = fake(Some(value));
            assert_eq!(
                set_enabled_with(&backend, exe, enable),
                Err(ERR_CONFLICT.to_string())
            );
            assert_eq!(state.borrow().events, vec![Event::Read]);
            assert_eq!(state.borrow().value.as_deref(), Some(value));
        }
    }

    #[test]
    fn unexpected_or_old_conflict_is_refused() {
        let conflicts = [
            legacy(r"C:\Program Files\keyden\keyden-app.exe") + " --extra",
            r"C:\Program Files\keyden\keyden-app.exe".to_string(),
            legacy(r"C:\Program Files\keyden\other.exe"),
            legacy(r"D:\Program Files\keyden\keyden-app.exe"),
            canonical(r"C:\Program Files\keyden\keyden-app.exe"),
            canonical(r"C:\Other\keyden-gpui.exe"),
            String::new(),
            " --hidden".to_string(),
        ];
        for value in &conflicts {
            assert_conflict(value, WITH_SPACES);
        }

        // 当前程序名不是 keyden 系列时，不把同目录旧名视为同一程序。
        let old = legacy(r"C:\Program Files\keyden\keyden-app.exe");
        assert_conflict(&old, r"C:\Program Files\keyden\other.exe");

        // 类型异常等其他意外内容统一按 conflict 拒绝。
        for enable in [true, false] {
            let (backend, state) = fake(None);
            state
                .borrow_mut()
                .reads
                .push_back(Ok(ReadState::Unexpected));
            if enable {
                assert_eq!(
                    set_enabled_with(&backend, WITH_SPACES, true),
                    Err(ERR_CONFLICT.to_string())
                );
            } else {
                assert_eq!(
                    set_enabled_with(&backend, WITH_SPACES, false),
                    Err(ERR_CONFLICT.to_string())
                );
            }
            assert_eq!(state.borrow().events, vec![Event::Read]);
            assert_eq!(state.borrow().value, None);
        }
        let (backend, state) = fake(None);
        state
            .borrow_mut()
            .reads
            .push_back(Ok(ReadState::Unexpected));
        assert_eq!(
            enabled_with(&backend, WITH_SPACES),
            Err(ERR_CONFLICT.to_string())
        );
    }

    #[test]
    fn enable_disable_readback_failures_return_error() {
        let expected = canonical(WITH_SPACES);

        // 启用：写入成功但回读读取失败。
        let (backend, state) = fake(None);
        state
            .borrow_mut()
            .reads
            .extend([Ok(ReadState::Missing), Err(())]);
        assert_eq!(
            set_enabled_with(&backend, WITH_SPACES, true),
            Err(ERR_READ.to_string())
        );
        assert_eq!(state.borrow().value.as_deref(), Some(expected.as_str()));
        assert_eq!(
            state.borrow().events,
            vec![Event::Read, Event::Write(expected.clone()), Event::Read]
        );

        // 启用：回读内容不符。
        let (backend, state) = fake(None);
        state.borrow_mut().reads.extend([
            Ok(ReadState::Missing),
            Ok(ReadState::Value("other".to_string())),
        ]);
        assert_eq!(
            set_enabled_with(&backend, WITH_SPACES, true),
            Err(ERR_VERIFY.to_string())
        );
        assert_eq!(state.borrow().events.len(), 3);

        // 关闭：删除成功但回读读取失败。
        let (backend, state) = fake(Some(&expected));
        state
            .borrow_mut()
            .reads
            .extend([Ok(ReadState::Value(expected.clone())), Err(())]);
        assert_eq!(
            set_enabled_with(&backend, WITH_SPACES, false),
            Err(ERR_READ.to_string())
        );
        assert_eq!(state.borrow().value, None);
        assert_eq!(
            state.borrow().events,
            vec![Event::Read, Event::Delete, Event::Read]
        );

        // 关闭：回读仍存在。
        let (backend, state) = fake(Some(&expected));
        state.borrow_mut().reads.extend([
            Ok(ReadState::Value(expected.clone())),
            Ok(ReadState::Value(expected.clone())),
        ]);
        assert_eq!(
            set_enabled_with(&backend, WITH_SPACES, false),
            Err(ERR_VERIFY.to_string())
        );
        assert_eq!(state.borrow().events.len(), 3);
    }

    #[test]
    fn write_delete_failures_and_disable_missing() {
        let expected = canonical(WITH_SPACES);

        // 写入失败时不进入回读。
        let (backend, state) = fake(None);
        state.borrow_mut().writes.push_back(Err(()));
        assert_eq!(
            set_enabled_with(&backend, WITH_SPACES, true),
            Err(ERR_WRITE.to_string())
        );
        assert_eq!(
            state.borrow().events,
            vec![Event::Read, Event::Write(expected.clone())]
        );
        assert_eq!(state.borrow().value, None);

        // 删除失败时保留原值且不进入回读。
        let (backend, state) = fake(Some(&expected));
        state.borrow_mut().deletes.push_back(Err(()));
        assert_eq!(
            set_enabled_with(&backend, WITH_SPACES, false),
            Err(ERR_DELETE.to_string())
        );
        assert_eq!(state.borrow().events, vec![Event::Read, Event::Delete]);
        assert_eq!(state.borrow().value.as_deref(), Some(expected.as_str()));

        // 缺失时关闭视为已关闭且不执行删除。
        let (backend, state) = fake(None);
        assert_eq!(set_enabled_with(&backend, WITH_SPACES, false), Ok(()));
        assert_eq!(state.borrow().events, vec![Event::Read]);
    }

    #[test]
    fn invalid_path_is_rejected_without_backend_calls() {
        let invalid = [
            "",
            r"relative\keyden.exe",
            r#"C:\bad"name.exe"#,
            r"C:\Program Files\keyden\",
        ];
        for exe in invalid {
            let (backend, state) = fake(None);
            assert_eq!(enabled_with(&backend, exe), Err(ERR_PATH.to_string()));
            assert_eq!(
                set_enabled_with(&backend, exe, true),
                Err(ERR_PATH.to_string())
            );
            assert_eq!(
                set_enabled_with(&backend, exe, false),
                Err(ERR_PATH.to_string())
            );
            assert!(state.borrow().events.is_empty());
        }
    }
}
