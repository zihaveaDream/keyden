//! Windows 全局热键注册子项。
//!
//! 仅在拥有隐藏窗口的 UI 线程使用；本类型不拥有也不销毁窗口。

use super::accelerator::Accelerator;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};

const FIRST_ID: i32 = 101;
const SECOND_ID: i32 = 102;

/// 隔离 Win32 热键调用，便于测试注入且禁止真实注册。
trait HotkeyBackend {
    /// 注册热键。
    ///
    /// # Safety
    /// 必须在拥有 `hwnd` 的 UI 线程调用；`hwnd` 必须是非拥有的有效隐藏窗口句柄，
    /// 且生命周期覆盖本次调用。
    unsafe fn register(
        &self,
        hwnd: HWND,
        id: i32,
        modifiers: HOT_KEY_MODIFIERS,
        key: u32,
    ) -> Result<(), String>;

    /// 注销热键。
    ///
    /// # Safety
    /// 必须在拥有 `hwnd` 的 UI 线程调用；`hwnd` 必须是非拥有的有效隐藏窗口句柄，
    /// 且生命周期覆盖本次调用。
    unsafe fn unregister(&self, hwnd: HWND, id: i32) -> Result<(), String>;
}

struct Win32Backend;

impl HotkeyBackend for Win32Backend {
    unsafe fn register(
        &self,
        hwnd: HWND,
        id: i32,
        modifiers: HOT_KEY_MODIFIERS,
        key: u32,
    ) -> Result<(), String> {
        // SAFETY: 调用方保证当前位于拥有 hwnd 的 UI 线程，且 hwnd 是非拥有的有效隐藏窗口句柄，生命周期覆盖本次调用；这里只注册热键，不销毁窗口。
        unsafe { RegisterHotKey(Some(hwnd), id, modifiers, key) }
            .map_err(|err| format!("Win32 RegisterHotKey 失败：{err}"))
    }

    unsafe fn unregister(&self, hwnd: HWND, id: i32) -> Result<(), String> {
        // SAFETY: 调用方保证当前位于拥有 hwnd 的 UI 线程，且 hwnd 是非拥有的有效隐藏窗口句柄，生命周期覆盖本次调用；这里只注销热键，不销毁窗口。
        unsafe { UnregisterHotKey(Some(hwnd), id) }
            .map_err(|err| format!("Win32 UnregisterHotKey 失败：{err}"))
    }
}

/// 非拥有隐藏窗口句柄上的全局热键状态。
///
/// 必须在拥有 `hwnd` 的 UI 线程创建、使用和释放；`hwnd` 的生命周期必须覆盖本类型。
/// 本类型只注册和注销热键，不销毁窗口。
pub struct Hotkey {
    hwnd: HWND,
    current: Option<(i32, Accelerator)>,
    pending_cleanup: Vec<i32>,
    backend: Box<dyn HotkeyBackend>,
}

impl Hotkey {
    /// 创建热键管理器。
    ///
    /// 必须传入 UI 线程拥有的非拥有隐藏窗口句柄，并在同一 UI 线程调用本类型方法。
    pub fn new(hwnd: HWND) -> Self {
        Self::with_backend(hwnd, Box::new(Win32Backend))
    }

    fn with_backend(hwnd: HWND, backend: Box<dyn HotkeyBackend>) -> Self {
        Self {
            hwnd,
            current: None,
            pending_cleanup: Vec::new(),
            backend,
        }
    }

    /// 判断热键消息 ID 是否属于当前生效的注册。
    pub fn accepts(&self, id: i32) -> bool {
        matches!(self.current, Some((active_id, _)) if active_id == id)
    }

    /// 替换或禁用当前热键。
    ///
    /// 相同组合只保存；不同组合先注册新项再保存，保存成功后才注销旧项。
    /// `next` 为 `None` 表示禁用，同样先保存再注销。保存失败保留旧项。
    /// 注销失败会明确返回错误并保留待清理 ID，不吞错误。
    pub fn replace(
        &mut self,
        next: Option<Accelerator>,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(next_acc) = next else {
            return self.disable(save);
        };

        if let Some((_, active_acc)) = self.current {
            if active_acc == next_acc {
                return save();
            }
        }

        let new_id = self.next_id();
        if self.pending_cleanup.contains(&new_id) {
            self.try_unregister(new_id)
                .map_err(|err| format!("注册新热键前清理待清理项失败：{err}"))?;
        }

        let modifiers = HOT_KEY_MODIFIERS(next_acc.modifiers) | MOD_NOREPEAT;
        // SAFETY: Hotkey 约定仅在拥有 self.hwnd 的 UI 线程调用；hwnd 是调用方提供且不由本类型拥有的隐藏窗口句柄，生命周期覆盖本次调用。
        if let Err(err) = unsafe {
            self.backend
                .register(self.hwnd, new_id, modifiers, next_acc.key)
        } {
            return Err(format!("注册热键失败（ID {new_id}）：{err}"));
        }

        if let Err(save_err) = save() {
            return match self.try_unregister(new_id) {
                Ok(()) => Err(save_err),
                Err(rollback_err) => Err(format!(
                    "保存热键配置失败：{save_err}；回滚注销新热键失败：{rollback_err}"
                )),
            };
        }

        let old_id = self.current.map(|(id, _)| id);
        self.current = Some((new_id, next_acc));
        if let Some(old_id) = old_id {
            if let Err(err) = self.try_unregister(old_id) {
                return Err(format!("新热键已保存并切换，但注销旧热键失败：{err}"));
            }
        }
        Ok(())
    }

    fn disable(&mut self, save: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let Some((old_id, _)) = self.current else {
            return save();
        };
        save()?;
        self.current = None;
        self.try_unregister(old_id)
    }

    fn next_id(&self) -> i32 {
        if self.current.is_some_and(|(id, _)| id == FIRST_ID) {
            SECOND_ID
        } else {
            FIRST_ID
        }
    }

    fn record_pending(&mut self, id: i32) {
        if !self.pending_cleanup.contains(&id) {
            self.pending_cleanup.push(id);
        }
    }

    fn try_unregister(&mut self, id: i32) -> Result<(), String> {
        // SAFETY: Hotkey 约定仅在拥有 self.hwnd 的 UI 线程调用；hwnd 是调用方提供且不由本类型拥有的隐藏窗口句柄，生命周期覆盖本次调用。
        let result = unsafe { self.backend.unregister(self.hwnd, id) };
        match result {
            Ok(()) => {
                self.pending_cleanup.retain(|pending| *pending != id);
                Ok(())
            }
            Err(err) => {
                self.record_pending(id);
                Err(format!("注销热键失败（ID {id}）：{err}"))
            }
        }
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        let mut ids = Vec::new();
        if let Some((active_id, _)) = self.current.take() {
            ids.push(active_id);
        }
        for pending_id in self.pending_cleanup.drain(..) {
            if !ids.contains(&pending_id) {
                ids.push(pending_id);
            }
        }
        for id in ids {
            // SAFETY: Hotkey 约定仅在拥有 self.hwnd 的 UI 线程使用；hwnd 是调用方提供且不由本类型拥有的隐藏窗口句柄，生命周期覆盖本次调用；Drop 只注销热键，不销毁窗口。
            if let Err(err) = unsafe { self.backend.unregister(self.hwnd, id) } {
                // Drop 不能返回错误，直接输出以明确报告，不静默吞错。
                eprintln!("Hotkey 释放时注销热键失败（ID {id}）：{err}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::rc::Rc;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Event {
        Register { id: i32, modifiers: u32, key: u32 },
        Unregister { id: i32 },
        Save,
    }

    #[derive(Default)]
    struct MockState {
        events: Vec<Event>,
        register_results: VecDeque<Result<(), String>>,
        unregister_results: VecDeque<Result<(), String>>,
    }

    struct MockBackend {
        state: Rc<RefCell<MockState>>,
    }

    impl HotkeyBackend for MockBackend {
        unsafe fn register(
            &self,
            _hwnd: HWND,
            id: i32,
            modifiers: HOT_KEY_MODIFIERS,
            key: u32,
        ) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            state.events.push(Event::Register {
                id,
                modifiers: modifiers.0,
                key,
            });
            state.register_results.pop_front().unwrap_or(Ok(()))
        }

        unsafe fn unregister(&self, _hwnd: HWND, id: i32) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            state.events.push(Event::Unregister { id });
            state.unregister_results.pop_front().unwrap_or(Ok(()))
        }
    }

    fn accelerator(modifiers: u32, key: u32) -> Accelerator {
        Accelerator { modifiers, key }
    }

    fn modifiers_with_no_repeat(modifiers: u32) -> u32 {
        (HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT).0
    }

    fn test_hotkey() -> (Hotkey, Rc<RefCell<MockState>>) {
        let state = Rc::new(RefCell::new(MockState::default()));
        // 测试用占位句柄，MockBackend 不会把它传入 Win32。
        let hwnd = HWND(NonNull::<c_void>::dangling().as_ptr());
        let backend = Box::new(MockBackend {
            state: Rc::clone(&state),
        });
        (Hotkey::with_backend(hwnd, backend), state)
    }

    fn save_ok(state: &Rc<RefCell<MockState>>) -> impl FnOnce() -> Result<(), String> {
        let state = Rc::clone(state);
        move || {
            state.borrow_mut().events.push(Event::Save);
            Ok(())
        }
    }

    fn save_err(
        state: &Rc<RefCell<MockState>>,
        message: &'static str,
    ) -> impl FnOnce() -> Result<(), String> {
        let state = Rc::clone(state);
        move || {
            state.borrow_mut().events.push(Event::Save);
            Err(message.to_string())
        }
    }

    #[test]
    fn register_conflict_keeps_old_without_saving() {
        let (mut hotkey, state) = test_hotkey();
        let first = accelerator(0x0002, 0x41);
        let second = accelerator(0x0002, 0x42);

        assert_eq!(hotkey.replace(Some(first), save_ok(&state)), Ok(()));
        assert!(hotkey.accepts(FIRST_ID));

        {
            let mut guard = state.borrow_mut();
            guard.events.clear();
            guard
                .register_results
                .push_back(Err("组合冲突".to_string()));
        }
        let err = hotkey.replace(Some(second), save_ok(&state)).unwrap_err();
        assert!(err.contains("注册热键失败"), "{err}");
        assert!(err.contains("ID 102"), "{err}");
        assert_eq!(
            state.borrow().events,
            vec![Event::Register {
                id: SECOND_ID,
                modifiers: modifiers_with_no_repeat(0x0002),
                key: 0x42,
            }]
        );
        assert!(hotkey.accepts(FIRST_ID));
        assert!(!hotkey.accepts(SECOND_ID));
        assert!(matches!(hotkey.current, Some((FIRST_ID, acc)) if acc == first));
        assert!(hotkey.pending_cleanup.is_empty());
    }

    #[test]
    fn same_accelerator_only_saves() {
        let (mut hotkey, state) = test_hotkey();
        let first = accelerator(0x0002, 0x41);
        hotkey.replace(Some(first), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        assert_eq!(hotkey.replace(Some(first), save_ok(&state)), Ok(()));
        assert_eq!(state.borrow().events, vec![Event::Save]);

        state.borrow_mut().events.clear();
        let err = hotkey
            .replace(Some(first), save_err(&state, "保存失败"))
            .unwrap_err();
        assert_eq!(err, "保存失败");
        assert_eq!(state.borrow().events, vec![Event::Save]);
        assert!(hotkey.accepts(FIRST_ID));
    }

    #[test]
    fn save_failure_rolls_back_new_registration() {
        let (mut hotkey, state) = test_hotkey();
        let first = accelerator(0x0002, 0x41);
        let second = accelerator(0x0002, 0x42);
        hotkey.replace(Some(first), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        let err = hotkey
            .replace(Some(second), save_err(&state, "保存失败"))
            .unwrap_err();
        assert_eq!(err, "保存失败");
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Register {
                    id: SECOND_ID,
                    modifiers: modifiers_with_no_repeat(0x0002),
                    key: 0x42,
                },
                Event::Save,
                Event::Unregister { id: SECOND_ID },
            ]
        );
        assert!(hotkey.accepts(FIRST_ID));
        assert!(!hotkey.accepts(SECOND_ID));
        assert!(matches!(hotkey.current, Some((FIRST_ID, acc)) if acc == first));
        assert!(hotkey.pending_cleanup.is_empty());

        state.borrow_mut().events.clear();
        let err = hotkey
            .replace(None, save_err(&state, "保存失败"))
            .unwrap_err();
        assert_eq!(err, "保存失败");
        assert_eq!(state.borrow().events, vec![Event::Save]);
        assert!(hotkey.accepts(FIRST_ID));
    }

    #[test]
    fn replacement_alternates_ids_and_unregisters_old_after_save() {
        let (mut hotkey, state) = test_hotkey();
        let a = accelerator(0x0001, 0x41);
        let b = accelerator(0x0002, 0x42);
        let c = accelerator(0x0004, 0x43);
        let d = accelerator(0x0008, 0x44);

        hotkey.replace(Some(a), save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Register {
                    id: FIRST_ID,
                    modifiers: modifiers_with_no_repeat(0x0001),
                    key: 0x41,
                },
                Event::Save,
            ]
        );

        state.borrow_mut().events.clear();
        hotkey.replace(Some(b), save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Register {
                    id: SECOND_ID,
                    modifiers: modifiers_with_no_repeat(0x0002),
                    key: 0x42,
                },
                Event::Save,
                Event::Unregister { id: FIRST_ID },
            ]
        );
        assert!(hotkey.accepts(SECOND_ID));
        assert!(!hotkey.accepts(FIRST_ID));

        state.borrow_mut().events.clear();
        hotkey.replace(Some(c), save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Register {
                    id: FIRST_ID,
                    modifiers: modifiers_with_no_repeat(0x0004),
                    key: 0x43,
                },
                Event::Save,
                Event::Unregister { id: SECOND_ID },
            ]
        );

        state.borrow_mut().events.clear();
        hotkey.replace(Some(d), save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Register {
                    id: SECOND_ID,
                    modifiers: modifiers_with_no_repeat(0x0008),
                    key: 0x44,
                },
                Event::Save,
                Event::Unregister { id: FIRST_ID },
            ]
        );
    }

    #[test]
    fn disable_saves_before_unregistering() {
        let (mut hotkey, state) = test_hotkey();
        let first = accelerator(0x0002, 0x41);
        hotkey.replace(Some(first), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        hotkey.replace(None, save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![Event::Save, Event::Unregister { id: FIRST_ID }]
        );
        assert!(!hotkey.accepts(FIRST_ID));
        assert!(hotkey.current.is_none());

        state.borrow_mut().events.clear();
        hotkey.replace(None, save_ok(&state)).unwrap();
        assert_eq!(state.borrow().events, vec![Event::Save]);
    }

    #[test]
    fn unregister_failure_reports_and_keeps_pending_id() {
        let (mut hotkey, state) = test_hotkey();
        let a = accelerator(0x0001, 0x41);
        let b = accelerator(0x0002, 0x42);
        let c = accelerator(0x0004, 0x43);
        hotkey.replace(Some(a), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        state
            .borrow_mut()
            .unregister_results
            .push_back(Err("旧项注销失败".to_string()));
        let err = hotkey.replace(Some(b), save_ok(&state)).unwrap_err();
        assert!(err.contains("注销旧热键失败"), "{err}");
        assert!(err.contains("ID 101"), "{err}");
        assert!(err.contains("旧项注销失败"), "{err}");
        assert_eq!(hotkey.pending_cleanup, vec![FIRST_ID]);
        assert!(hotkey.accepts(SECOND_ID));
        assert!(!hotkey.accepts(FIRST_ID));

        state.borrow_mut().events.clear();
        hotkey.replace(Some(c), save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Unregister { id: FIRST_ID },
                Event::Register {
                    id: FIRST_ID,
                    modifiers: modifiers_with_no_repeat(0x0004),
                    key: 0x43,
                },
                Event::Save,
                Event::Unregister { id: SECOND_ID },
            ]
        );
        assert!(hotkey.pending_cleanup.is_empty());
    }

    #[test]
    fn disable_unregister_failure_keeps_pending_id() {
        let (mut hotkey, state) = test_hotkey();
        let first = accelerator(0x0002, 0x41);
        hotkey.replace(Some(first), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        state
            .borrow_mut()
            .unregister_results
            .push_back(Err("注销失败".to_string()));
        let err = hotkey.replace(None, save_ok(&state)).unwrap_err();
        assert!(err.contains("ID 101"), "{err}");
        assert!(err.contains("注销失败"), "{err}");
        assert!(hotkey.current.is_none());
        assert!(!hotkey.accepts(FIRST_ID));
        assert_eq!(hotkey.pending_cleanup, vec![FIRST_ID]);
    }

    #[test]
    fn save_failure_and_rollback_failure_keeps_new_pending_id() {
        let (mut hotkey, state) = test_hotkey();
        let a = accelerator(0x0001, 0x41);
        let b = accelerator(0x0002, 0x42);
        let c = accelerator(0x0004, 0x43);
        hotkey.replace(Some(a), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        state
            .borrow_mut()
            .unregister_results
            .push_back(Err("回滚注销失败".to_string()));
        let err = hotkey
            .replace(Some(b), save_err(&state, "保存失败"))
            .unwrap_err();
        assert!(err.contains("保存失败"), "{err}");
        assert!(err.contains("回滚注销新热键失败"), "{err}");
        assert!(err.contains("ID 102"), "{err}");
        assert!(hotkey.accepts(FIRST_ID));
        assert_eq!(hotkey.pending_cleanup, vec![SECOND_ID]);

        state.borrow_mut().events.clear();
        hotkey.replace(Some(c), save_ok(&state)).unwrap();
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Unregister { id: SECOND_ID },
                Event::Register {
                    id: SECOND_ID,
                    modifiers: modifiers_with_no_repeat(0x0004),
                    key: 0x43,
                },
                Event::Save,
                Event::Unregister { id: FIRST_ID },
            ]
        );
    }

    #[test]
    fn drop_unregisters_current_registration_only() {
        let (mut hotkey, state) = test_hotkey();
        let a = accelerator(0x0001, 0x41);
        let b = accelerator(0x0002, 0x42);
        hotkey.replace(Some(a), save_ok(&state)).unwrap();
        hotkey.replace(Some(b), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        drop(hotkey);
        assert_eq!(
            state.borrow().events,
            vec![Event::Unregister { id: SECOND_ID }]
        );
    }

    #[test]
    fn drop_unregisters_current_and_pending_registrations() {
        let (mut hotkey, state) = test_hotkey();
        let a = accelerator(0x0001, 0x41);
        let b = accelerator(0x0002, 0x42);
        hotkey.replace(Some(a), save_ok(&state)).unwrap();

        state.borrow_mut().events.clear();
        state
            .borrow_mut()
            .unregister_results
            .push_back(Err("旧项注销失败".to_string()));
        hotkey.replace(Some(b), save_ok(&state)).unwrap_err();
        assert_eq!(hotkey.pending_cleanup, vec![FIRST_ID]);

        state.borrow_mut().events.clear();
        drop(hotkey);
        assert_eq!(
            state.borrow().events,
            vec![
                Event::Unregister { id: SECOND_ID },
                Event::Unregister { id: FIRST_ID },
            ]
        );
    }
}
