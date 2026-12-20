//! 设置持久化服务：内存中保存最新设置与折叠键，后台单线程串行写盘。
//!
//! 所有错误只返回固定英文错误码，不携带路径或设置内容；打开时只读，
//! 写入使用同目录临时文件 create_new + sync_all + rename，失败不破坏原有有效文件。

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use keyden_core::settings::{Language, Settings, ThemeMode};

mod window_position;

use window_position::{encode_window_position, load_window_position, remove_window_position};
#[allow(unused_imports)]
pub use window_position::{
    DockEdge, WindowPositionRecord, WINDOW_POSITION_FILE, WINDOW_POSITION_VERSION,
};

const SETTINGS_FILE: &str = "settings.json";
const UI_STATE_FILE: &str = "ui-state.json";
/// 有界写队列容量；队列满时 apply 立即返回错误，不阻塞界面。
const QUEUE_CAPACITY: usize = 64;
/// 同级临时文件独占创建的最大重试次数。
const MAX_TEMP_ATTEMPTS: u32 = 32;
/// 字号落盘防抖窗口。
const FONT_DEBOUNCE: Duration = Duration::from_millis(200);
/// 窗口尺寸落盘防抖窗口。
const SIZE_DEBOUNCE: Duration = Duration::from_millis(500);
const MAX_COLLAPSED_KEYS: usize = 4096;
const MAX_COLLAPSED_KEY_CHARS: usize = 256;
const FONT_SCALE_MIN: f64 = 0.85;
const FONT_SCALE_MAX: f64 = 1.30;

const ERR_SETTINGS_READ: &str = "settings_read_failed";
const ERR_SETTINGS_INVALID: &str = "settings_invalid";
const ERR_UI_STATE_READ: &str = "ui_state_read_failed";
const ERR_UI_STATE_INVALID: &str = "ui_state_invalid";
const ERR_ENCODE_FAILED: &str = "encode_failed";
const ERR_CREATE_DIR_FAILED: &str = "create_dir_failed";
const ERR_TEMP_CREATE_FAILED: &str = "temp_create_failed";
const ERR_WRITE_FAILED: &str = "write_failed";
const ERR_SYNC_FAILED: &str = "sync_failed";
const ERR_RENAME_FAILED: &str = "rename_failed";
const ERR_TEMP_CLEANUP_FAILED: &str = "temp_cleanup_failed";
const ERR_INVALID_FONT: &str = "invalid_font_scale";
const ERR_INVALID_SIZE: &str = "invalid_window_size";
const ERR_INVALID_SORT: &str = "invalid_sort_mode";
const ERR_QUEUE_FULL: &str = "write_queue_full";
const ERR_CLOSED: &str = "preferences_closed";
const ERR_WORKER_UNAVAILABLE: &str = "worker_unavailable";
const ERR_WORKER_PANICKED: &str = "worker_panicked";
const ERR_SPAWN_FAILED: &str = "worker_spawn_failed";
const ERR_REVISION_OVERFLOW: &str = "revision_overflow";
const ERR_INCONSISTENT_STATE: &str = "inconsistent_state";
const ERR_POSITION_READ: &str = "window_position_read_failed";
const ERR_POSITION_INVALID: &str = "window_position_invalid";
const ERR_POSITION_VERSION: &str = "window_position_unsupported_version";
const ERR_POSITION_REMOVE_FAILED: &str = "window_position_remove_failed";

/// 单次设置修改；仅改动对应字段，校验失败时不改变任何状态。
pub enum Edit {
    Theme(ThemeMode),
    Language(Language),
    Sort(String),
    Font(f64),
    Size(f64, f64),
    Hotkey { enabled: bool, accel: String },
    AutoSync(bool),
    Proxy(String),
    Collapsed(HashSet<String>),
}

/// 设置与折叠键的持有者：内存立即生效，后台单工作线程负责合并防抖与落盘。
pub struct Preferences {
    sender: Option<SyncSender<Command>>,
    worker: Option<JoinHandle<()>>,
    settings: Settings,
    collapsed: HashSet<String>,
    /// 私有窗口位置记录；`None` 表示跟随托盘或已恢复默认。
    window_position: Option<WindowPositionRecord>,
    /// 加载位置文件时的固定错误码；成功加载或用户显式恢复默认后清空。
    /// 加载失败后的会话内位置更新不清除该错误，原始文件保持受保护。
    window_position_error: Option<String>,
    /// 本地递增修订号，每次成功入队加一。
    revision: u64,
}

impl Preferences {
    /// 严格加载 `dir/settings.json` 与 `dir/ui-state.json`。
    ///
    /// 文件缺失时使用默认值；读取失败或内容损坏时返回错误且不改写任何文件。
    /// 首次打开只读，不创建、不规范化写回文件。
    pub fn open(dir: PathBuf) -> Result<Self, String> {
        let loaded = load_settings(&dir)?;
        let (collapsed_set, collapsed_sorted) = load_collapsed(&dir)?;
        // 私有窗口位置损坏不阻断主程序：记录错误码并保留原文件，窗口按默认定位。
        let (window_position, window_position_error) = load_window_position(&dir);
        let position_protected = window_position_error.is_some();
        let writer = Writer::new(
            dir,
            loaded.clone(),
            collapsed_sorted,
            window_position.clone(),
            position_protected,
        );
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let worker = thread::Builder::new()
            .name("keyden-preferences".to_owned())
            .spawn(move || writer.run(receiver))
            .map_err(|_| ERR_SPAWN_FAILED.to_owned())?;
        Ok(Preferences {
            sender: Some(sender),
            worker: Some(worker),
            settings: loaded,
            collapsed: collapsed_set,
            window_position,
            window_position_error,
            revision: 0,
        })
    }

    /// 返回内存中的最新设置（含尚未落盘的防抖值）。
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// 返回内存中已规范化（过滤、去重、排序、限数）的折叠键集合。
    pub fn collapsed(&self) -> &HashSet<String> {
        &self.collapsed
    }

    /// 返回内存中的私有窗口位置记录；`None` 表示跟随托盘或已重置。
    pub fn window_position(&self) -> Option<&WindowPositionRecord> {
        self.window_position.as_ref()
    }

    /// 返回加载 `window-position.json` 时的固定错误码；有效或缺失时为 `None`。
    /// 加载失败的原始文件在用户显式恢复默认前持续受保护，会话内保存不会清除该错误。
    pub fn window_position_error(&self) -> Option<&str> {
        self.window_position_error.as_deref()
    }

    /// 返回原始位置文件是否因加载失败而处于受保护状态。
    pub fn window_position_protected(&self) -> bool {
        self.window_position_error.is_some()
    }

    /// 校验并入队一次用户位置记录；成功入队后内存立即生效。
    /// 若打开时加载失败，原始文件在用户显式恢复默认前不会被覆盖，仅更新会话内位置。
    pub fn apply_window_position(&mut self, record: WindowPositionRecord) -> Result<(), String> {
        record.validate()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ERR_REVISION_OVERFLOW.to_owned())?;
        self.send(revision, CommandKind::WindowPosition(Some(record.clone())))?;
        self.window_position = Some(record);
        // 加载失败后保留错误码，直到用户显式恢复默认。
        self.revision = revision;
        Ok(())
    }

    /// 恢复默认窗口位置：清除内存记录、解除原件保护并后台移除私有文件，窗口回到跟随托盘。
    pub fn reset_window_position(&mut self) -> Result<(), String> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ERR_REVISION_OVERFLOW.to_owned())?;
        self.send(revision, CommandKind::WindowPosition(None))?;
        self.window_position = None;
        self.window_position_error = None;
        self.revision = revision;
        Ok(())
    }

    /// 校验并入队一次修改；字号、尺寸由后台线程按字段积累最新值并防抖。
    pub fn apply(&mut self, edit: Edit) -> Result<(), String> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ERR_REVISION_OVERFLOW.to_owned())?;
        match edit {
            Edit::Theme(mode) => {
                self.send(revision, CommandKind::Theme(mode))?;
                self.settings.theme = mode;
            }
            Edit::Language(language) => {
                self.send(revision, CommandKind::Language(language))?;
                self.settings.language = language;
            }
            Edit::Sort(mode) => {
                validate_sort(&mode)?;
                self.send(revision, CommandKind::Sort(mode.clone()))?;
                self.settings.sort_mode = mode;
            }
            Edit::Font(scale) => {
                validate_font(scale)?;
                self.send(revision, CommandKind::Font(scale))?;
                self.settings.font_scale = scale;
            }
            Edit::Size(width, height) => {
                validate_size(width, height)?;
                self.send(revision, CommandKind::Size(width, height))?;
                self.settings.window_width = width;
                self.settings.window_height = height;
            }
            Edit::Hotkey { enabled, accel } => {
                self.send(
                    revision,
                    CommandKind::Hotkey {
                        enabled,
                        accel: accel.clone(),
                    },
                )?;
                self.settings.hotkey_enabled = enabled;
                self.settings.hotkey_accel = accel;
            }
            Edit::AutoSync(enabled) => {
                self.send(revision, CommandKind::AutoSync(enabled))?;
                self.settings.auto_sync = enabled;
            }
            Edit::Proxy(proxy) => {
                self.send(revision, CommandKind::Proxy(proxy.clone()))?;
                self.settings.proxy = proxy;
            }
            Edit::Collapsed(keys) => {
                let (set, sorted) = normalize_collapsed(keys);
                self.send(revision, CommandKind::Collapsed(sorted))?;
                self.collapsed = set;
            }
        }
        self.revision = revision;
        Ok(())
    }

    /// UI 非阻塞提交落盘屏障，队列满时立即返回，由前台任务异步等待回执。
    pub(crate) fn request_flush(
        &self,
    ) -> Result<async_channel::Receiver<Result<(), String>>, String> {
        let (ack, receiver) = async_channel::bounded(1);
        let target = self.revision;
        self.send(target, CommandKind::Flush { target, ack })?;
        Ok(receiver)
    }

    /// 等待后台线程排空当前修订并强制落盘防抖值，回报期间发生的保存错误。
    /// 会阻塞调用线程，应在后台线程使用；错误最多回报一次。
    pub fn flush(&mut self) -> Result<(), String> {
        let Some(sender) = self.sender.as_ref() else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = async_channel::bounded(1);
        let target = self.revision;
        sender
            .send(Command {
                revision: target,
                kind: CommandKind::Flush {
                    target,
                    ack: ack_tx,
                },
            })
            .map_err(|_| ERR_WORKER_UNAVAILABLE.to_owned())?;
        ack_rx
            .recv_blocking()
            .map_err(|_| ERR_WORKER_UNAVAILABLE.to_owned())?
    }

    /// 排空剩余任务与防抖值、退出工作线程并 join；可重复调用。
    pub fn shutdown(&mut self) -> Result<(), String> {
        let send_result = match self.sender.take() {
            Some(sender) => {
                let (ack_tx, ack_rx) = mpsc::sync_channel(1);
                let target = self.revision;
                let sent = sender.send(Command {
                    revision: target,
                    kind: CommandKind::Shutdown {
                        target,
                        ack: ack_tx,
                    },
                });
                drop(sender);
                match sent {
                    Ok(()) => ack_rx
                        .recv()
                        .map_err(|_| ERR_WORKER_UNAVAILABLE.to_owned())?,
                    Err(_) => Err(ERR_WORKER_UNAVAILABLE.to_owned()),
                }
            }
            None => Ok(()),
        };
        let join_result = match self.worker.take() {
            Some(handle) => handle.join().map_err(|_| ERR_WORKER_PANICKED.to_owned()),
            None => Ok(()),
        };
        send_result.and(join_result)
    }

    /// 非阻塞地把命令放入有界队列；成功后才由调用方提交内存状态。
    fn send(&self, revision: u64, kind: CommandKind) -> Result<(), String> {
        let sender = self.sender.as_ref().ok_or_else(|| ERR_CLOSED.to_owned())?;
        sender
            .try_send(Command { revision, kind })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => ERR_QUEUE_FULL.to_owned(),
                mpsc::TrySendError::Disconnected(_) => ERR_WORKER_UNAVAILABLE.to_owned(),
            })
    }
}

impl Drop for Preferences {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// 发往后台工作线程的命令；revision 为入队时的本地修订号。
struct Command {
    revision: u64,
    kind: CommandKind,
}

enum CommandKind {
    Theme(ThemeMode),
    Language(Language),
    Sort(String),
    Font(f64),
    Size(f64, f64),
    Hotkey {
        enabled: bool,
        accel: String,
    },
    AutoSync(bool),
    Proxy(String),
    Collapsed(Vec<String>),
    /// `Some` 保存位置记录，`None` 移除记录（恢复默认）。
    WindowPosition(Option<WindowPositionRecord>),
    Flush {
        target: u64,
        ack: async_channel::Sender<Result<(), String>>,
    },
    Shutdown {
        target: u64,
        ack: SyncSender<Result<(), String>>,
    },
}

/// 后台单写线程的状态：独立维护落盘模型与待合并的防抖值。
struct Writer {
    dir: PathBuf,
    /// 已折入模型（已落盘或待落盘）的设置。
    model: Settings,
    /// 已规范化排序的折叠键。
    collapsed: Vec<String>,
    /// 已折入模型（已落盘或待落盘）的私有窗口位置记录。
    window_position: Option<WindowPositionRecord>,
    /// 加载失败后的原始文件保护：仅显式重置解除，期间位置保存只停留内存。
    position_protected: bool,
    /// 已收到的最新修订号。
    revision: u64,
    /// 已接受的最新位置命令修订号，用于丢弃过期位置写入。
    position_revision: u64,
    /// 已完整成功落盘到的修订号。
    saved_revision: u64,
    settings_dirty: bool,
    collapsed_dirty: bool,
    position_dirty: bool,
    font_pending: Option<f64>,
    font_due: Option<Instant>,
    size_pending: Option<(f64, f64)>,
    size_due: Option<Instant>,
    /// 自上次 flush 以来的首个保存错误码。
    error: Option<String>,
}

impl Writer {
    fn new(
        dir: PathBuf,
        model: Settings,
        collapsed: Vec<String>,
        window_position: Option<WindowPositionRecord>,
        position_protected: bool,
    ) -> Self {
        Writer {
            dir,
            model,
            collapsed,
            window_position,
            position_protected,
            revision: 0,
            position_revision: 0,
            saved_revision: 0,
            settings_dirty: false,
            collapsed_dirty: false,
            position_dirty: false,
            font_pending: None,
            font_due: None,
            size_pending: None,
            size_due: None,
            error: None,
        }
    }

    fn run(mut self, receiver: Receiver<Command>) {
        loop {
            // 防抖到期后折入模型并写盘；写失败保留脏标记，等待下次触发或 flush 重试。
            if self.fold_due(Instant::now()) {
                self.write_pending();
            }
            let received = match self.next_timeout() {
                Some(timeout) => receiver.recv_timeout(timeout),
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(command) => {
                    if self.handle(command) {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // 发送端意外断开时仍排空待写值，避免 Drop 丢失防抖中的修改。
                    self.fold_font();
                    self.fold_size();
                    self.write_pending();
                    break;
                }
            }
        }
    }

    /// 处理一条命令；返回 true 表示退出循环。
    fn handle(&mut self, command: Command) -> bool {
        self.revision = self.revision.max(command.revision);
        // 过期位置命令不得覆盖更新的位置或重置结果。
        if matches!(&command.kind, CommandKind::WindowPosition(_))
            && command.revision < self.position_revision
        {
            return false;
        }
        match command.kind {
            CommandKind::Theme(mode) => {
                self.model.theme = mode;
                self.mark_settings_and_write();
            }
            CommandKind::Language(language) => {
                self.model.language = language;
                self.mark_settings_and_write();
            }
            CommandKind::Sort(mode) => {
                self.model.sort_mode = mode;
                self.mark_settings_and_write();
            }
            CommandKind::Hotkey { enabled, accel } => {
                self.model.hotkey_enabled = enabled;
                self.model.hotkey_accel = accel;
                self.mark_settings_and_write();
            }
            CommandKind::AutoSync(enabled) => {
                self.model.auto_sync = enabled;
                self.mark_settings_and_write();
            }
            CommandKind::Proxy(proxy) => {
                self.model.proxy = proxy;
                self.mark_settings_and_write();
            }
            CommandKind::Collapsed(keys) => {
                self.collapsed = keys;
                self.collapsed_dirty = true;
                self.write_pending();
            }
            CommandKind::WindowPosition(record) => {
                self.position_revision = command.revision;
                match record {
                    Some(record) if self.position_protected => {
                        // 加载失败的原件在显式重置前保持原样，仅更新会话内位置。
                        self.window_position = Some(record);
                    }
                    Some(record) => {
                        self.window_position = Some(record);
                        self.position_dirty = true;
                        self.write_pending();
                    }
                    None => {
                        // 显式恢复默认解除保护并移除原件。
                        self.position_protected = false;
                        self.window_position = None;
                        self.position_dirty = true;
                        self.write_pending();
                    }
                }
            }
            CommandKind::Font(scale) => {
                self.font_pending = Some(scale);
                self.font_due = Some(Instant::now() + FONT_DEBOUNCE);
            }
            CommandKind::Size(width, height) => {
                self.size_pending = Some((width, height));
                self.size_due = Some(Instant::now() + SIZE_DEBOUNCE);
            }
            CommandKind::Flush { target, ack } => {
                self.fold_font();
                self.fold_size();
                self.write_pending();
                let _ = ack.try_send(self.finish(target));
            }
            CommandKind::Shutdown { target, ack } => {
                self.fold_font();
                self.fold_size();
                self.write_pending();
                let _ = ack.send(self.finish(target));
                return true;
            }
        }
        false
    }

    fn mark_settings_and_write(&mut self) {
        self.settings_dirty = true;
        self.write_pending();
    }

    fn fold_font(&mut self) {
        if let Some(scale) = self.font_pending.take() {
            self.model.font_scale = scale;
            self.settings_dirty = true;
        }
        self.font_due = None;
    }

    fn fold_size(&mut self) {
        if let Some((width, height)) = self.size_pending.take() {
            self.model.window_width = width;
            self.model.window_height = height;
            self.settings_dirty = true;
        }
        self.size_due = None;
    }

    /// 折入所有已到期的防抖值；返回是否发生了折入。
    fn fold_due(&mut self, now: Instant) -> bool {
        let mut folded = false;
        if self.font_due.is_some_and(|due| now >= due) {
            self.fold_font();
            folded = true;
        }
        if self.size_due.is_some_and(|due| now >= due) {
            self.fold_size();
            folded = true;
        }
        folded
    }

    fn next_timeout(&self) -> Option<Duration> {
        let next = [self.font_due, self.size_due].into_iter().flatten().min()?;
        Some(next.saturating_duration_since(Instant::now()))
    }

    /// 尝试写出所有脏数据；失败时保留脏标记并记录首个错误码。
    fn write_pending(&mut self) {
        if self.settings_dirty {
            let result = encode_settings(&self.model)
                .and_then(|bytes| write_atomic(&self.dir, SETTINGS_FILE, &bytes));
            match result {
                Ok(()) => self.settings_dirty = false,
                Err(code) => self.record_error(code),
            }
        }
        if self.collapsed_dirty {
            let result = encode_collapsed(&self.collapsed)
                .and_then(|bytes| write_atomic(&self.dir, UI_STATE_FILE, &bytes));
            match result {
                Ok(()) => self.collapsed_dirty = false,
                Err(code) => self.record_error(code),
            }
        }
        if self.position_dirty {
            let result = match &self.window_position {
                Some(record) => encode_window_position(record)
                    .and_then(|bytes| write_atomic(&self.dir, WINDOW_POSITION_FILE, &bytes)),
                None => remove_window_position(&self.dir),
            };
            match result {
                Ok(()) => self.position_dirty = false,
                Err(code) => self.record_error(code),
            }
        }
        if !self.settings_dirty && !self.collapsed_dirty && !self.position_dirty {
            self.saved_revision = self.revision;
        }
    }

    fn record_error(&mut self, code: String) {
        if self.error.is_none() {
            self.error = Some(code);
        }
    }

    /// 汇总 flush / shutdown 结果：优先回报保存错误，其次确认修订已落盘。
    fn finish(&mut self, target: u64) -> Result<(), String> {
        match self.error.take() {
            Some(code) => Err(code),
            None if self.saved_revision >= target => Ok(()),
            None => Err(ERR_INCONSISTENT_STATE.to_owned()),
        }
    }
}

fn validate_font(scale: f64) -> Result<(), String> {
    if !scale.is_finite() || scale < FONT_SCALE_MIN || scale > FONT_SCALE_MAX {
        return Err(ERR_INVALID_FONT.to_owned());
    }
    Ok(())
}

/// 尺寸必须为两个有效正数，或 (0, 0) 表示未自定义。
fn validate_size(width: f64, height: f64) -> Result<(), String> {
    if !width.is_finite() || !height.is_finite() {
        return Err(ERR_INVALID_SIZE.to_owned());
    }
    if (width == 0.0 && height == 0.0) || (width > 0.0 && height > 0.0) {
        Ok(())
    } else {
        Err(ERR_INVALID_SIZE.to_owned())
    }
}

fn validate_sort(mode: &str) -> Result<(), String> {
    if mode == "manual" || mode == "name" {
        Ok(())
    } else {
        Err(ERR_INVALID_SORT.to_owned())
    }
}

/// 严格校验已加载的设置值，与 apply 使用同一组范围约束。
fn validate_loaded(settings: &Settings) -> Result<(), String> {
    validate_font(settings.font_scale).map_err(|_| ERR_SETTINGS_INVALID.to_owned())?;
    validate_size(settings.window_width, settings.window_height)
        .map_err(|_| ERR_SETTINGS_INVALID.to_owned())?;
    validate_sort(&settings.sort_mode).map_err(|_| ERR_SETTINGS_INVALID.to_owned())?;
    Ok(())
}

/// 读取设置文件：缺失用默认值，权限等读取失败或 JSON/取值损坏均报错。
fn load_settings(dir: &Path) -> Result<Settings, String> {
    let bytes = match fs::read(dir.join(SETTINGS_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(_) => return Err(ERR_SETTINGS_READ.to_owned()),
    };
    let settings: Settings =
        serde_json::from_slice(&bytes).map_err(|_| ERR_SETTINGS_INVALID.to_owned())?;
    validate_loaded(&settings)?;
    Ok(settings)
}

/// 读取折叠键文件：缺失为空集合，损坏报错；合法键在内存中过滤、排序、去重、限数。
fn load_collapsed(dir: &Path) -> Result<(HashSet<String>, Vec<String>), String> {
    let bytes = match fs::read(dir.join(UI_STATE_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((HashSet::new(), Vec::new()))
        }
        Err(_) => return Err(ERR_UI_STATE_READ.to_owned()),
    };
    let raw: Vec<String> =
        serde_json::from_slice(&bytes).map_err(|_| ERR_UI_STATE_INVALID.to_owned())?;
    Ok(normalize_collapsed(raw))
}

/// 过滤空键、控制字符与超过 256 个字符的键，去重排序并截断到 4096 个。
fn normalize_collapsed<I>(keys: I) -> (HashSet<String>, Vec<String>)
where
    I: IntoIterator<Item = String>,
{
    let mut sorted: Vec<String> = keys
        .into_iter()
        .filter(|key| is_valid_collapsed_key(key))
        .collect();
    sorted.sort();
    sorted.dedup();
    sorted.truncate(MAX_COLLAPSED_KEYS);
    let set = sorted.iter().cloned().collect();
    (set, sorted)
}

fn is_valid_collapsed_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().count() <= MAX_COLLAPSED_KEY_CHARS
        && !key.chars().any(char::is_control)
}

/// 按核心 Settings 的 serde 编码序列化，保持现有 JSON 字段结构不变。
fn encode_settings(settings: &Settings) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(settings).map_err(|_| ERR_ENCODE_FAILED.to_owned())
}

/// 折叠键按排序后的字符串数组编码。
fn encode_collapsed(keys: &[String]) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(keys).map_err(|_| ERR_ENCODE_FAILED.to_owned())
}

/// 同目录临时文件独占创建、写入、sync_all，关闭后原子重命名覆盖目标。
/// 仅在真正保存时确保目录存在，open 阶段不创建目录。
fn write_atomic(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|_| ERR_CREATE_DIR_FAILED.to_owned())?;
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let target = dir.join(file_name);
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".keyden-{file_name}-{pid}-{seq}.tmp"));
        let file = match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(ERR_TEMP_CREATE_FAILED.to_owned()),
        };
        return write_and_publish(file, &temp, &target, bytes);
    }
    Err(ERR_TEMP_CREATE_FAILED.to_owned())
}

fn write_and_publish(
    mut file: File,
    temp: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<(), String> {
    if file.write_all(bytes).is_err() {
        drop(file);
        return Err(cleanup_temp(temp, ERR_WRITE_FAILED));
    }
    if file.sync_all().is_err() {
        drop(file);
        return Err(cleanup_temp(temp, ERR_SYNC_FAILED));
    }
    drop(file);
    if fs::rename(temp, target).is_err() {
        return Err(cleanup_temp(temp, ERR_RENAME_FAILED));
    }
    Ok(())
}

/// 仅回收本次创建的临时文件；NotFound 视为已清理，其余清理失败返回固定清理错误码。
fn cleanup_temp(temp: &Path, original: &str) -> String {
    match fs::remove_file(temp) {
        Ok(()) => original.to_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => original.to_owned(),
        Err(_) => ERR_TEMP_CLEANUP_FAILED.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 仅位于系统临时目录下的唯一测试目录；不做递归删除。
    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let random = RandomState::new().build_hasher().finish();
            let path = std::env::temp_dir().join(format!(
                "keyden-prefs-{tag}-{}-{nanos}-{sequence}-{random:x}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("创建合成测试目录失败");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("列测试目录失败")
            .map(|entry| {
                entry
                    .expect("读取目录项失败")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn read_disk_settings(dir: &Path) -> Settings {
        let bytes = fs::read(dir.join(SETTINGS_FILE)).expect("读取设置文件失败");
        serde_json::from_slice(&bytes).expect("解析设置文件失败")
    }

    fn read_disk_collapsed(dir: &Path) -> Vec<String> {
        let bytes = fs::read(dir.join(UI_STATE_FILE)).expect("读取折叠文件失败");
        serde_json::from_slice(&bytes).expect("解析折叠文件失败")
    }

    fn wait_until<F>(mut check: F, timeout: Duration) -> bool
    where
        F: FnMut() -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if check() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn expect_open_err(dir: &TestDir, expected: &str) {
        let code = match Preferences::open(dir.path().to_path_buf()) {
            Ok(_) => panic!("预期打开失败: {expected}"),
            Err(code) => code,
        };
        assert_eq!(code, expected);
        let path_text = dir.path().to_string_lossy().into_owned();
        assert!(!code.contains(&path_text), "错误不应包含路径");
    }

    #[test]
    fn open_missing_files_yields_defaults_without_writing() {
        let dir = TestDir::new("missing");
        let mut prefs =
            Preferences::open(dir.path().to_path_buf()).expect("打开缺失配置应使用默认值");
        let settings = prefs.settings();
        assert_eq!(settings.theme, ThemeMode::System);
        assert_eq!(settings.language, Language::System);
        assert_eq!(settings.hotkey_accel, "Ctrl+Shift+K");
        assert!(settings.hotkey_enabled);
        assert!(settings.auto_sync);
        assert_eq!(settings.proxy, "");
        assert_eq!(settings.font_scale, 1.0);
        assert_eq!(settings.sort_mode, "manual");
        assert_eq!(settings.window_width, 0.0);
        assert_eq!(settings.window_height, 0.0);
        assert!(prefs.collapsed().is_empty());
        assert!(entries(dir.path()).is_empty(), "首次打开不应创建文件");
        prefs.flush().expect("无待写任务时刷新应成功");
        assert!(entries(dir.path()).is_empty(), "刷新无脏数据不应写盘");
        prefs.shutdown().expect("退出失败");
        assert!(entries(dir.path()).is_empty(), "退出无脏数据不应写盘");
    }

    #[test]
    fn existing_files_load_without_rewrite() {
        let dir = TestDir::new("existing");
        let raw_settings = "{\n    \"sortMode\": \"name\",\n    \"windowHeight\": 700.0,\n    \"fontScale\": 1.15,\n    \"proxy\": \"http://127.0.0.1:8080\",\n    \"theme\": \"light\",\n    \"language\": \"zh-CN\",\n    \"hotkeyAccel\": \"Ctrl+Alt+K\",\n    \"hotkeyEnabled\": false,\n    \"autoSync\": false,\n    \"windowWidth\": 400.0\n}";
        let long_ok = "y".repeat(256);
        let long_bad = "x".repeat(257);
        let multi_ok = "测".repeat(256);
        let multi_bad = "测".repeat(257);
        let multi_100 = "测".repeat(100);
        let raw_keys: Vec<String> = vec![
            "zeta".to_owned(),
            "alpha".to_owned(),
            "alpha".to_owned(),
            String::new(),
            "\u{0007}bell".to_owned(),
            "line\nbreak".to_owned(),
            "tab\tkey".to_owned(),
            long_ok.clone(),
            long_bad.clone(),
            multi_ok.clone(),
            multi_bad.clone(),
            multi_100.clone(),
            "beta".to_owned(),
        ];
        let raw_ui = serde_json::to_vec(&raw_keys).expect("序列化折叠键夹具失败");
        fs::write(dir.join(SETTINGS_FILE), raw_settings.as_bytes()).expect("写入设置夹具失败");
        fs::write(dir.join(UI_STATE_FILE), &raw_ui).expect("写入折叠键夹具失败");

        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("严格加载已有配置失败");
        let settings = prefs.settings();
        assert_eq!(settings.theme, ThemeMode::Light);
        assert_eq!(settings.language, Language::ZhCn);
        assert_eq!(settings.hotkey_accel, "Ctrl+Alt+K");
        assert!(!settings.hotkey_enabled);
        assert!(!settings.auto_sync);
        assert_eq!(settings.proxy, "http://127.0.0.1:8080");
        assert_eq!(settings.font_scale, 1.15);
        assert_eq!(settings.sort_mode, "name");
        assert_eq!(settings.window_width, 400.0);
        assert_eq!(settings.window_height, 700.0);

        let mut expected = vec![
            "alpha".to_owned(),
            "beta".to_owned(),
            long_ok,
            multi_ok,
            multi_100,
            "zeta".to_owned(),
        ];
        expected.sort();
        let mut memory: Vec<String> = prefs.collapsed().iter().cloned().collect();
        memory.sort();
        assert_eq!(
            memory, expected,
            "加载时应过滤空、控制字符与超长键并去重排序"
        );
        assert!(!prefs.collapsed().contains(&long_bad));
        assert!(!prefs.collapsed().contains(&multi_bad));

        assert!(
            fs::read(dir.join(SETTINGS_FILE)).expect("读取设置失败") == raw_settings.as_bytes(),
            "打开后不应改写已有设置文件"
        );
        assert!(
            fs::read(dir.join(UI_STATE_FILE)).expect("读取折叠键失败") == raw_ui,
            "打开后不应改写已有折叠键文件"
        );
        prefs.flush().expect("无待写任务时刷新应成功");
        std::thread::sleep(Duration::from_millis(80));
        prefs.shutdown().expect("退出失败");
        assert!(
            fs::read(dir.join(SETTINGS_FILE)).expect("读取设置失败") == raw_settings.as_bytes(),
            "无编辑时设置文件字节应保持不变"
        );
        assert!(
            fs::read(dir.join(UI_STATE_FILE)).expect("读取折叠键失败") == raw_ui,
            "无编辑时折叠键文件字节应保持不变"
        );
        assert_eq!(
            entries(dir.path()),
            vec![SETTINGS_FILE.to_owned(), UI_STATE_FILE.to_owned()],
            "不应遗留临时文件或额外文件"
        );
    }

    #[test]
    fn immediate_edits_merge_fields_and_persist_core_encoding() {
        let dir = TestDir::new("immediate");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        prefs
            .apply(Edit::Theme(ThemeMode::Dark))
            .expect("应用主题失败");
        assert_eq!(prefs.settings().theme, ThemeMode::Dark);
        prefs
            .apply(Edit::Language(Language::ZhCn))
            .expect("应用语言失败");
        prefs
            .apply(Edit::Sort("name".to_owned()))
            .expect("应用排序失败");
        prefs
            .apply(Edit::Hotkey {
                enabled: false,
                accel: "Alt+Shift+K".to_owned(),
            })
            .expect("应用快捷键失败");
        prefs
            .apply(Edit::AutoSync(false))
            .expect("应用自动同步失败");
        prefs
            .apply(Edit::Proxy("http://127.0.0.1:7890".to_owned()))
            .expect("应用代理失败");

        let memory = prefs.settings();
        assert_eq!(memory.theme, ThemeMode::Dark);
        assert_eq!(memory.language, Language::ZhCn);
        assert_eq!(memory.sort_mode, "name");
        assert!(!memory.hotkey_enabled);
        assert_eq!(memory.hotkey_accel, "Alt+Shift+K");
        assert!(!memory.auto_sync);
        assert_eq!(memory.proxy, "http://127.0.0.1:7890");
        assert_eq!(memory.font_scale, 1.0);
        assert_eq!(memory.window_width, 0.0);
        assert_eq!(memory.window_height, 0.0);

        prefs.flush().expect("刷新失败");
        let disk = read_disk_settings(dir.path());
        assert_eq!(disk.theme, ThemeMode::Dark);
        assert_eq!(disk.language, Language::ZhCn);
        assert_eq!(disk.sort_mode, "name");
        assert!(!disk.hotkey_enabled);
        assert_eq!(disk.hotkey_accel, "Alt+Shift+K");
        assert!(!disk.auto_sync);
        assert_eq!(disk.proxy, "http://127.0.0.1:7890");
        assert_eq!(disk.font_scale, 1.0);
        assert_eq!(disk.window_width, 0.0);
        assert_eq!(disk.window_height, 0.0);

        let text = fs::read_to_string(dir.join(SETTINGS_FILE)).expect("读取设置文本失败");
        let expected = serde_json::to_string_pretty(prefs.settings()).expect("序列化设置失败");
        assert_eq!(text, expected, "写入编码应与核心 Settings 一致");
        assert_eq!(
            entries(dir.path()),
            vec![SETTINGS_FILE.to_owned()],
            "不应遗留临时文件"
        );
        prefs.shutdown().expect("退出失败");
    }

    #[test]
    fn font_debounce_accumulates_latest_value() {
        let dir = TestDir::new("font-debounce");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        prefs.apply(Edit::Font(1.15)).expect("应用字号失败");
        assert_eq!(prefs.settings().font_scale, 1.15, "内存应立即可见");
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !dir.join(SETTINGS_FILE).exists(),
            "200ms 防抖未到期不应写盘"
        );
        prefs.apply(Edit::Font(1.25)).expect("应用字号失败");
        let reset_at = Instant::now();
        std::thread::sleep(Duration::from_millis(90));
        assert!(
            !dir.join(SETTINGS_FILE).exists(),
            "新字号应重置 200ms 防抖窗口"
        );
        assert!(
            wait_until(|| dir.join(SETTINGS_FILE).exists(), Duration::from_secs(3)),
            "字号应在防抖后落盘"
        );
        assert!(
            reset_at.elapsed() >= Duration::from_millis(150),
            "落盘不应早于防抖窗口"
        );
        let disk = read_disk_settings(dir.path());
        assert_eq!(disk.font_scale, 1.25, "应只落盘该字段的最新值");
        assert_eq!(disk.theme, ThemeMode::System);
        assert_eq!(prefs.settings().font_scale, 1.25);
        prefs.shutdown().expect("退出失败");
    }

    #[test]
    fn size_debounce_merges_with_theme_and_hotkey() {
        let dir = TestDir::new("size-merge");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        prefs.apply(Edit::Size(360.0, 600.0)).expect("应用尺寸失败");
        prefs
            .apply(Edit::Theme(ThemeMode::Dark))
            .expect("应用主题失败");
        prefs
            .apply(Edit::Hotkey {
                enabled: false,
                accel: "Ctrl+Alt+J".to_owned(),
            })
            .expect("应用快捷键失败");
        prefs.apply(Edit::Size(420.0, 680.0)).expect("应用尺寸失败");
        let size_at = Instant::now();
        assert_eq!(prefs.settings().window_width, 420.0, "内存应立即可见");
        assert_eq!(prefs.settings().window_height, 680.0);

        let immediate_merged = wait_until(
            || match fs::read(dir.join(SETTINGS_FILE)) {
                Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                    Ok(disk) => {
                        disk.theme == ThemeMode::Dark
                            && !disk.hotkey_enabled
                            && disk.hotkey_accel == "Ctrl+Alt+J"
                            && disk.window_width == 0.0
                            && disk.window_height == 0.0
                    }
                    Err(_) => false,
                },
                Err(_) => false,
            },
            Duration::from_millis(400),
        );
        assert!(
            immediate_merged,
            "主题与快捷键应立即合并落盘，且不得夹带未到期的尺寸"
        );

        let final_written = wait_until(
            || match fs::read(dir.join(SETTINGS_FILE)) {
                Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                    Ok(disk) => {
                        disk.window_width == 420.0
                            && disk.window_height == 680.0
                            && disk.theme == ThemeMode::Dark
                            && !disk.hotkey_enabled
                            && disk.hotkey_accel == "Ctrl+Alt+J"
                            && disk.sort_mode == "manual"
                            && disk.font_scale == 1.0
                    }
                    Err(_) => false,
                },
                Err(_) => false,
            },
            Duration::from_secs(3),
        );
        assert!(final_written, "尺寸应在防抖窗口后与主题、快捷键合并落盘");
        assert!(
            size_at.elapsed() >= Duration::from_millis(480),
            "尺寸落盘不应早于 500ms 防抖窗口"
        );
        assert_eq!(
            entries(dir.path()),
            vec![SETTINGS_FILE.to_owned()],
            "不应遗留临时文件"
        );
        prefs.shutdown().expect("退出失败");
    }

    #[test]
    fn collapsed_keys_are_filtered_sorted_deduped_and_capped() {
        let dir = TestDir::new("collapsed");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        let long_ok = "y".repeat(256);
        let long_bad = "x".repeat(257);
        let multi_ok = "测".repeat(256);
        let multi_bad = "测".repeat(257);
        let multi_100 = "测".repeat(100);
        let mut keys: HashSet<String> = HashSet::new();
        for key in [
            "zeta",
            "alpha",
            "beta",
            "",
            "\u{0007}bell",
            "line\nbreak",
            "tab\tkey",
        ] {
            keys.insert(key.to_owned());
        }
        keys.insert(long_ok.clone());
        keys.insert(long_bad);
        keys.insert(multi_ok.clone());
        keys.insert(multi_bad);
        keys.insert(multi_100.clone());
        prefs.apply(Edit::Collapsed(keys)).expect("应用折叠键失败");
        let mut expected = vec![
            "alpha".to_owned(),
            "beta".to_owned(),
            long_ok,
            multi_ok,
            multi_100,
            "zeta".to_owned(),
        ];
        expected.sort();
        let mut memory: Vec<String> = prefs.collapsed().iter().cloned().collect();
        memory.sort();
        assert_eq!(memory, expected);
        prefs.flush().expect("刷新失败");
        assert_eq!(
            read_disk_collapsed(dir.path()),
            expected,
            "折叠键应去重排序并过滤非法键"
        );
        assert_eq!(
            entries(dir.path()),
            vec![UI_STATE_FILE.to_owned()],
            "折叠键只应写 ui-state.json"
        );
        prefs.shutdown().expect("退出失败");
        assert!(
            !dir.join(SETTINGS_FILE).exists(),
            "仅修改折叠键不应写 settings.json"
        );

        // 超过 4096 个有效键时保留排序后的前 4096 个。
        let dir = TestDir::new("collapsed-cap");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        let keys: HashSet<String> = (0..4100).map(|index| format!("k{index:05}")).collect();
        prefs
            .apply(Edit::Collapsed(keys))
            .expect("应用超量折叠键失败");
        assert_eq!(prefs.collapsed().len(), 4096);
        prefs.flush().expect("刷新失败");
        let disk = read_disk_collapsed(dir.path());
        assert_eq!(disk.len(), 4096);
        assert_eq!(disk.first().map(String::as_str), Some("k00000"));
        assert_eq!(disk.last().map(String::as_str), Some("k04095"));
        assert!(!prefs.collapsed().contains("k04096"));
        let mut sorted = disk.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, disk, "落盘折叠键应有序且无重复");
        prefs.shutdown().expect("退出失败");

        // 加载超过上限的已有折叠键：内存截断但不改写文件。
        let dir = TestDir::new("collapsed-load-cap");
        let raw_keys: Vec<String> = (0..5000)
            .rev()
            .map(|index| format!("k{index:05}"))
            .collect();
        let raw_bytes = serde_json::to_vec(&raw_keys).expect("序列化夹具失败");
        fs::write(dir.join(UI_STATE_FILE), &raw_bytes).expect("写入夹具失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        assert_eq!(prefs.collapsed().len(), 4096);
        assert!(prefs.collapsed().contains("k00000"));
        assert!(prefs.collapsed().contains("k04095"));
        assert!(!prefs.collapsed().contains("k04096"));
        prefs.flush().expect("无待写任务时刷新应成功");
        assert!(
            fs::read(dir.join(UI_STATE_FILE)).expect("读取失败") == raw_bytes,
            "首次打开不应改写已有 ui-state.json"
        );
        prefs.shutdown().expect("退出失败");
        assert!(fs::read(dir.join(UI_STATE_FILE)).expect("读取失败") == raw_bytes);
    }

    #[test]
    fn invalid_edits_are_rejected_without_side_effects() {
        let dir = TestDir::new("invalid-edits");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        for edit in [
            Edit::Font(0.8499),
            Edit::Font(1.3001),
            Edit::Font(f64::NAN),
            Edit::Font(f64::INFINITY),
            Edit::Font(f64::NEG_INFINITY),
        ] {
            assert_eq!(prefs.apply(edit), Err(ERR_INVALID_FONT.to_owned()));
        }
        assert_eq!(prefs.settings().font_scale, 1.0);
        for edit in [
            Edit::Size(0.0, 100.0),
            Edit::Size(100.0, 0.0),
            Edit::Size(-1.0, -2.0),
            Edit::Size(f64::NAN, 100.0),
            Edit::Size(100.0, f64::INFINITY),
            Edit::Size(0.0, -0.5),
        ] {
            assert_eq!(prefs.apply(edit), Err(ERR_INVALID_SIZE.to_owned()));
        }
        assert_eq!(prefs.settings().window_width, 0.0);
        assert_eq!(prefs.settings().window_height, 0.0);
        for edit in [
            Edit::Sort("bogus".to_owned()),
            Edit::Sort(String::new()),
            Edit::Sort("Name".to_owned()),
        ] {
            assert_eq!(prefs.apply(edit), Err(ERR_INVALID_SORT.to_owned()));
        }
        assert_eq!(prefs.settings().sort_mode, "manual");
        prefs.shutdown().expect("无有效编辑时退出应成功");
        assert!(entries(dir.path()).is_empty(), "被拒绝的编辑不应触发写盘");

        // 合法边界值应被接受。
        let dir = TestDir::new("boundaries");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        prefs.apply(Edit::Font(0.85)).expect("下边界字号应接受");
        assert_eq!(prefs.settings().font_scale, 0.85);
        prefs.apply(Edit::Font(1.30)).expect("上边界字号应接受");
        assert_eq!(prefs.settings().font_scale, 1.30);
        prefs.apply(Edit::Size(0.0, 0.0)).expect("零尺寸应接受");
        prefs.apply(Edit::Size(0.5, 0.5)).expect("正尺寸应接受");
        prefs
            .apply(Edit::Sort("manual".to_owned()))
            .expect("手动排序应接受");
        prefs
            .apply(Edit::Sort("name".to_owned()))
            .expect("名称排序应接受");
        prefs.flush().expect("刷新失败");
        let disk = read_disk_settings(dir.path());
        assert_eq!(disk.font_scale, 1.30);
        assert_eq!(disk.window_width, 0.5);
        assert_eq!(disk.window_height, 0.5);
        assert_eq!(disk.sort_mode, "name");
        prefs.shutdown().expect("退出失败");
    }

    #[test]
    fn partial_settings_fill_defaults_and_rewrite_full_schema() {
        let dir = TestDir::new("partial");
        let raw = b"{\"theme\":\"dark\"}";
        fs::write(dir.join(SETTINGS_FILE), raw).expect("写入夹具失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开部分设置失败");
        assert_eq!(prefs.settings().theme, ThemeMode::Dark);
        assert_eq!(prefs.settings().language, Language::System);
        assert_eq!(prefs.settings().font_scale, 1.0);
        assert_eq!(prefs.settings().hotkey_accel, "Ctrl+Shift+K");
        assert!(prefs.settings().auto_sync);
        prefs.flush().expect("无待写任务时刷新应成功");
        assert!(
            fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == raw,
            "无编辑时不应改写原文件"
        );

        prefs
            .apply(Edit::Language(Language::En))
            .expect("应用语言失败");
        prefs.flush().expect("刷新失败");
        let bytes = fs::read(dir.join(SETTINGS_FILE)).expect("读取失败");
        let disk: Settings = serde_json::from_slice(&bytes).expect("解析设置失败");
        assert_eq!(disk.theme, ThemeMode::Dark);
        assert_eq!(disk.language, Language::En);
        assert_eq!(disk.hotkey_accel, "Ctrl+Shift+K");
        assert_eq!(disk.font_scale, 1.0);
        assert_eq!(disk.sort_mode, "manual");
        assert_eq!(disk.window_width, 0.0);
        assert_eq!(disk.window_height, 0.0);
        assert!(disk.auto_sync);
        assert_eq!(disk.proxy, "");

        let text = String::from_utf8(bytes).expect("设置应为 UTF-8");
        let expected = serde_json::to_string_pretty(prefs.settings()).expect("序列化失败");
        assert_eq!(text, expected, "写入编码应与核心 Settings 一致");
        let value: serde_json::Value = serde_json::from_str(&text).expect("解析 JSON 失败");
        let object = value.as_object().expect("设置应为 JSON 对象");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "autoSync",
                "fontScale",
                "hotkeyAccel",
                "hotkeyEnabled",
                "language",
                "proxy",
                "sortMode",
                "theme",
                "windowHeight",
                "windowWidth",
            ],
            "不得增删 Settings 的 JSON 字段"
        );
        prefs.shutdown().expect("退出失败");
    }

    #[test]
    fn corrupt_or_unreadable_config_reports_error_without_overwrite() {
        let dir = TestDir::new("corrupt-json");
        let raw: &[u8] = b"{\"theme\":\"dark\",\"proxy\":\"sentinel-proxy-value\"";
        fs::write(dir.join(SETTINGS_FILE), raw).expect("写入夹具失败");
        expect_open_err(&dir, ERR_SETTINGS_INVALID);
        assert!(fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == raw);
        assert_eq!(
            entries(dir.path()),
            vec![SETTINGS_FILE.to_owned()],
            "损坏设置不应被覆盖或产生额外文件"
        );

        let invalid_settings: [(&str, &[u8]); 6] = [
            ("wrong-theme", b"{\"theme\":\"neon\"}"),
            ("font-high", b"{\"fontScale\":1.31}"),
            ("font-low", b"{\"fontScale\":0.84}"),
            (
                "size-partial",
                b"{\"windowWidth\":320.0,\"windowHeight\":0.0}",
            ),
            (
                "size-negative",
                b"{\"windowWidth\":-10.0,\"windowHeight\":200.0}",
            ),
            ("sort-invalid", b"{\"sortMode\":\"size\"}"),
        ];
        for (tag, raw) in invalid_settings {
            let dir = TestDir::new(tag);
            fs::write(dir.join(SETTINGS_FILE), raw).expect("写入夹具失败");
            expect_open_err(&dir, ERR_SETTINGS_INVALID);
            assert!(fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == raw);
            assert_eq!(entries(dir.path()), vec![SETTINGS_FILE.to_owned()]);
        }

        let invalid_ui: [(&str, &[u8]); 3] = [
            ("ui-object", b"{\"a\":true}"),
            ("ui-mixed", b"[\"ok\",7]"),
            ("ui-truncated", b"[\"ok\""),
        ];
        for (tag, raw) in invalid_ui {
            let dir = TestDir::new(tag);
            let settings_raw: &[u8] = b"{\"theme\":\"light\"}";
            fs::write(dir.join(SETTINGS_FILE), settings_raw).expect("写入设置夹具失败");
            fs::write(dir.join(UI_STATE_FILE), raw).expect("写入折叠键夹具失败");
            expect_open_err(&dir, ERR_UI_STATE_INVALID);
            assert!(fs::read(dir.join(UI_STATE_FILE)).expect("读取失败") == raw);
            assert!(
                fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == settings_raw,
                "折叠键损坏时不应改写设置文件"
            );
            assert_eq!(
                entries(dir.path()),
                vec![SETTINGS_FILE.to_owned(), UI_STATE_FILE.to_owned()]
            );
        }

        // 目录占位模拟读取阶段的权限/IO 错误。
        let dir = TestDir::new("settings-dir");
        fs::create_dir(dir.join(SETTINGS_FILE)).expect("创建占位目录失败");
        expect_open_err(&dir, ERR_SETTINGS_READ);
        assert!(dir.join(SETTINGS_FILE).is_dir(), "占位目录不应被替换");
        assert_eq!(entries(dir.path()), vec![SETTINGS_FILE.to_owned()]);

        let dir = TestDir::new("ui-dir");
        let settings_raw: &[u8] = b"{\"theme\":\"dark\"}";
        fs::write(dir.join(SETTINGS_FILE), settings_raw).expect("写入设置夹具失败");
        fs::create_dir(dir.join(UI_STATE_FILE)).expect("创建占位目录失败");
        expect_open_err(&dir, ERR_UI_STATE_READ);
        assert!(dir.join(UI_STATE_FILE).is_dir(), "占位目录不应被替换");
        assert!(fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == settings_raw);
    }

    #[test]
    fn write_failure_preserves_files_and_flush_reports_then_retries() {
        let dir = TestDir::new("write-failure");
        let original_settings =
            serde_json::to_vec_pretty(&Settings::default()).expect("序列化默认设置失败");
        fs::write(dir.join(SETTINGS_FILE), &original_settings).expect("写入初始设置失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");

        // 在 ui-state.json 位置放置目录，使重命名失败。
        fs::create_dir(dir.join(UI_STATE_FILE)).expect("创建占位目录失败");
        let keys: HashSet<String> = ["alpha".to_owned()].into_iter().collect();
        prefs.apply(Edit::Collapsed(keys)).expect("应用折叠键失败");
        assert_eq!(prefs.collapsed().len(), 1, "内存折叠键应立即可见");
        let error = prefs.flush().expect_err("重命名目标为目录时应报错");
        assert_eq!(error, ERR_RENAME_FAILED);
        let path_text = dir.path().to_string_lossy().into_owned();
        assert!(!error.contains(&path_text), "错误不应包含路径");
        assert!(dir.join(UI_STATE_FILE).is_dir(), "失败不应破坏原有目标");
        assert!(
            fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == original_settings,
            "失败不应破坏其他有效文件"
        );
        assert_eq!(
            entries(dir.path()),
            vec![SETTINGS_FILE.to_owned(), UI_STATE_FILE.to_owned()],
            "失败后不应遗留临时文件"
        );

        // 将占位目录改名保留证据后重试，脏数据补写落盘。
        let backup = dir.join("ui-state-blocker-backup");
        fs::rename(dir.join(UI_STATE_FILE), &backup).expect("改名保留占位目录证据失败");
        prefs.flush().expect("重试保存应成功");
        assert_eq!(read_disk_collapsed(dir.path()), vec!["alpha".to_owned()]);
        assert!(dir.join(UI_STATE_FILE).is_file(), "重试应生成普通文件");
        assert!(backup.is_dir(), "占位目录应改名保留证据");
        assert!(fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == original_settings);
        assert_eq!(
            entries(dir.path()),
            vec![
                SETTINGS_FILE.to_owned(),
                "ui-state-blocker-backup".to_owned(),
                UI_STATE_FILE.to_owned(),
            ],
            "重试后应保留备份目录且不遗留临时文件"
        );

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // 独占打开设置文件，使后台重命名覆盖失败而原文件保持不变。
            let guard = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(dir.join(SETTINGS_FILE))
                .expect("独占打开合成设置文件失败");
            prefs
                .apply(Edit::Theme(ThemeMode::Dark))
                .expect("应用主题失败");
            assert_eq!(prefs.settings().theme, ThemeMode::Dark);
            let error = prefs.flush().expect_err("目标被占用时写入应失败");
            assert_eq!(error, ERR_RENAME_FAILED);
            drop(guard);
            assert!(
                fs::read(dir.join(SETTINGS_FILE)).expect("读取失败") == original_settings,
                "重命名失败不应破坏原有有效设置文件"
            );
            assert_eq!(
                entries(dir.path()),
                vec![
                    SETTINGS_FILE.to_owned(),
                    "ui-state-blocker-backup".to_owned(),
                    UI_STATE_FILE.to_owned(),
                ],
                "失败后不应遗留临时文件"
            );

            // 解除占用后 flush 重试，内存最新值完整落盘。
            prefs.flush().expect("解除占用后重试应成功");
            let disk = read_disk_settings(dir.path());
            assert_eq!(disk.theme, ThemeMode::Dark);
            assert_eq!(disk.hotkey_accel, "Ctrl+Shift+K");
            assert!(disk.auto_sync);
            assert_eq!(read_disk_collapsed(dir.path()), vec!["alpha".to_owned()]);
            assert!(backup.is_dir(), "占位目录证据应保留");
            assert_eq!(
                entries(dir.path()),
                vec![
                    SETTINGS_FILE.to_owned(),
                    "ui-state-blocker-backup".to_owned(),
                    UI_STATE_FILE.to_owned(),
                ],
                "重试后不应遗留临时文件"
            );
            prefs.shutdown().expect("退出失败");
        }
    }

    #[test]
    fn shutdown_drains_debounced_values_and_reports_errors() {
        let dir = TestDir::new("shutdown");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        prefs.apply(Edit::Font(1.2)).expect("应用字号失败");
        prefs.apply(Edit::Size(350.0, 620.0)).expect("应用尺寸失败");
        assert!(!dir.join(SETTINGS_FILE).exists(), "防抖未到期不应写盘");
        prefs.shutdown().expect("退出应排空剩余防抖值");
        let disk = read_disk_settings(dir.path());
        assert_eq!(disk.font_scale, 1.2);
        assert_eq!(disk.window_width, 350.0);
        assert_eq!(disk.window_height, 620.0);
        assert_eq!(entries(dir.path()), vec![SETTINGS_FILE.to_owned()]);
        assert!(
            prefs.apply(Edit::Theme(ThemeMode::Dark)).is_err(),
            "退出后不再接受新编辑"
        );
        assert_eq!(prefs.settings().theme, ThemeMode::System);
        assert!(prefs.shutdown().is_ok(), "重复退出应幂等");
        assert!(prefs.flush().is_ok(), "退出后刷新无剩余任务");

        // 退出时排空写入失败应回报错误且不遗留临时文件。
        let dir = TestDir::new("shutdown-error");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        fs::create_dir(dir.join(SETTINGS_FILE)).expect("创建占位目录失败");
        prefs.apply(Edit::Font(1.2)).expect("应用字号失败");
        let error = prefs.shutdown().expect_err("退出排空写入失败应回报错误");
        assert_eq!(error, ERR_RENAME_FAILED);
        assert!(dir.join(SETTINGS_FILE).is_dir());
        assert_eq!(entries(dir.path()), vec![SETTINGS_FILE.to_owned()]);

        // Drop 兜底：未显式 shutdown 也应排空、join 并完成落盘。
        let dir = TestDir::new("drop");
        {
            let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
            prefs
                .apply(Edit::Theme(ThemeMode::Dark))
                .expect("应用主题失败");
            prefs.apply(Edit::Font(1.25)).expect("应用字号失败");
        }
        let disk = read_disk_settings(dir.path());
        assert_eq!(disk.theme, ThemeMode::Dark);
        assert_eq!(disk.font_scale, 1.25);
        assert_eq!(entries(dir.path()), vec![SETTINGS_FILE.to_owned()]);
    }

    #[test]
    fn missing_data_dir_is_read_only_until_save_then_created_and_read_back() {
        // 缺目录时只读打开使用默认值，不创建目录；首次保存才创建并读回。
        let root = TestDir::new("missing-dir");
        let data = root.join("data");
        let mut prefs = Preferences::open(data.clone()).expect("缺目录时应只读打开并使用默认值");
        assert_eq!(prefs.settings().theme, ThemeMode::System);
        assert_eq!(prefs.settings().font_scale, 1.0);
        assert!(prefs.collapsed().is_empty());
        assert!(!data.exists(), "open 不得创建缺失目录");
        assert!(
            entries(root.path()).is_empty(),
            "open 不应产生任何文件或目录"
        );
        prefs.flush().expect("无待写任务刷新应成功");
        assert!(!data.exists(), "无编辑刷新不得创建目录");

        prefs
            .apply(Edit::Theme(ThemeMode::Dark))
            .expect("应用主题失败");
        prefs.apply(Edit::Font(1.2)).expect("应用字号失败");
        let keys: HashSet<String> = ["alpha".to_owned()].into_iter().collect();
        prefs.apply(Edit::Collapsed(keys)).expect("应用折叠键失败");
        prefs.flush().expect("保存应创建目录并落盘");
        assert!(data.is_dir(), "首次保存应创建数据目录");
        let disk = read_disk_settings(&data);
        assert_eq!(disk.theme, ThemeMode::Dark);
        assert_eq!(disk.font_scale, 1.2);
        assert_eq!(read_disk_collapsed(&data), vec!["alpha".to_owned()]);
        assert_eq!(
            entries(&data),
            vec![SETTINGS_FILE.to_owned(), UI_STATE_FILE.to_owned()],
            "不应遗留临时文件"
        );
        prefs.shutdown().expect("退出失败");

        // 目录创建失败返回固定错误，不破坏占位文件；排除障碍后重试成功。
        let root = TestDir::new("dir-create-fail");
        let data = root.join("data");
        let mut prefs = Preferences::open(data.clone()).expect("缺目录时应只读打开并使用默认值");
        fs::write(&data, b"placeholder").expect("写入占位文件失败");
        prefs
            .apply(Edit::Theme(ThemeMode::Dark))
            .expect("应用主题失败");
        let error = prefs.flush().expect_err("数据目录位置被文件占用时应报错");
        assert_eq!(error, ERR_CREATE_DIR_FAILED);
        let path_text = data.to_string_lossy().into_owned();
        assert!(!error.contains(&path_text), "错误不应包含路径");
        assert!(data.is_file(), "占位文件不应被替换为目录");
        assert!(fs::read(&data).expect("读取占位文件失败") == b"placeholder".as_slice());
        assert_eq!(
            entries(root.path()),
            vec!["data".to_owned()],
            "失败不应遗留临时文件"
        );
        fs::remove_file(&data).expect("移除占位文件失败");
        prefs.flush().expect("排除障碍后重试应成功");
        assert!(data.is_dir(), "重试保存应创建数据目录");
        let disk = read_disk_settings(&data);
        assert_eq!(disk.theme, ThemeMode::Dark);
        assert_eq!(entries(&data), vec![SETTINGS_FILE.to_owned()]);
        prefs.shutdown().expect("退出失败");
    }

    fn read_disk_window_position(dir: &Path) -> WindowPositionRecord {
        let bytes = fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取位置文件失败");
        window_position::parse_window_position(&bytes).expect("解析位置文件失败")
    }

    fn sample_position(
        monitor: &str,
        x: f64,
        y: f64,
        dock: Option<DockEdge>,
    ) -> WindowPositionRecord {
        WindowPositionRecord::new(monitor, x, y, dock).expect("构造位置记录失败")
    }

    #[test]
    fn window_position_missing_defaults_without_blocking_or_writing() {
        let dir = TestDir::new("position-missing");
        let mut prefs =
            Preferences::open(dir.path().to_path_buf()).expect("缺失位置记录不应阻断打开");
        assert!(prefs.window_position().is_none());
        assert_eq!(prefs.window_position_error(), None);
        assert!(entries(dir.path()).is_empty(), "首次打开不应创建文件");
        prefs.flush().expect("无待写任务刷新应成功");
        prefs.shutdown().expect("退出失败");
        assert!(entries(dir.path()).is_empty(), "无位置修改不应写盘");
    }

    #[test]
    fn position_flush_does_not_wait_for_a_slow_writer() {
        let dir = TestDir::new("position-slow");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).unwrap();
        prefs.shutdown().unwrap();
        // 暂停消费来模拟忙碌写线程，验证拿到回执句柄无需等待写盘。
        let (sender, commands) = mpsc::sync_channel(1);
        prefs.sender = Some(sender);
        let waiting = prefs.request_flush().unwrap();
        prefs.sender = None;
        assert_eq!(waiting.try_recv(), Err(async_channel::TryRecvError::Empty));
        let CommandKind::Flush { ack, .. } = commands.try_recv().unwrap().kind else {
            panic!("expected a flush request");
        };
        ack.try_send(Ok(())).unwrap();
        assert_eq!(waiting.try_recv(), Ok(Ok(())));
    }

    #[test]
    fn position_feedback_is_nonblocking_and_survives_cancelled_listener() {
        let dir = TestDir::new("position-feedback");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).unwrap();
        let first = sample_position("first", 0.1, 0.2, None);
        let last = sample_position("last", 0.3, 0.4, Some(DockEdge::Top));
        prefs.apply_window_position(first).unwrap();
        drop(prefs.request_flush().unwrap());
        prefs.apply_window_position(last.clone()).unwrap();
        let ack = prefs.request_flush().unwrap();
        assert_eq!(ack.recv_blocking().unwrap(), Ok(()));
        assert_eq!(read_disk_window_position(dir.path()), last);
        prefs.reset_window_position().unwrap();
        assert_eq!(
            prefs.request_flush().unwrap().recv_blocking().unwrap(),
            Ok(())
        );
        assert!(!dir.join(WINDOW_POSITION_FILE).exists());
        prefs.shutdown().unwrap();
        assert_eq!(prefs.request_flush().unwrap_err(), ERR_CLOSED);
    }

    #[test]
    fn window_position_save_readback_isolated_from_settings_and_reset() {
        let dir = TestDir::new("position-roundtrip");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        let first = sample_position(r"\\.\DISPLAY2", 0.25, 0.75, Some(DockEdge::Left));
        prefs
            .apply_window_position(first.clone())
            .expect("保存位置失败");
        assert_eq!(prefs.window_position(), Some(&first));
        assert_eq!(prefs.window_position_error(), None);

        prefs
            .apply(Edit::Theme(ThemeMode::Dark))
            .expect("应用主题失败");
        prefs
            .apply(Edit::Collapsed(["alpha".to_owned()].into_iter().collect()))
            .expect("应用折叠键失败");
        prefs.flush().expect("刷新失败");

        // 文件只包含规定字段，不混入账户、图钉、查询或设置。
        let bytes = fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取位置文件失败");
        let value: serde_json::Value = serde_json::from_slice(&bytes).expect("解析 JSON 失败");
        let object = value.as_object().expect("位置文件应为对象");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, vec!["dock", "monitor", "version", "x", "y"]);
        assert_eq!(object.get("version").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(
            object.get("monitor").and_then(|v| v.as_str()),
            Some(r"\\.\DISPLAY2")
        );
        assert_eq!(object.get("x").and_then(|v| v.as_f64()), Some(0.25));
        assert_eq!(object.get("y").and_then(|v| v.as_f64()), Some(0.75));
        assert_eq!(object.get("dock").and_then(|v| v.as_str()), Some("left"));
        assert_eq!(read_disk_window_position(dir.path()), first);
        assert_eq!(read_disk_settings(dir.path()).theme, ThemeMode::Dark);
        assert_eq!(read_disk_collapsed(dir.path()), vec!["alpha".to_owned()]);
        assert_eq!(
            entries(dir.path()),
            vec![
                SETTINGS_FILE.to_owned(),
                UI_STATE_FILE.to_owned(),
                WINDOW_POSITION_FILE.to_owned(),
            ],
            "三个状态文件互相独立"
        );
        prefs.shutdown().expect("退出失败");

        // 重新打开读回自由位置（dock 为 null）且不改写文件。
        let free = sample_position(r"\\.\DISPLAY1", 0.5, 0.0, None);
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("重新打开失败");
        assert_eq!(prefs.window_position(), Some(&first));
        prefs
            .apply_window_position(free.clone())
            .expect("保存自由位置失败");
        prefs.flush().expect("刷新失败");
        let raw = fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取位置文件失败");
        let value: serde_json::Value = serde_json::from_slice(&raw).expect("解析 JSON 失败");
        assert_eq!(value.get("dock"), Some(&serde_json::Value::Null));
        let reopened = Preferences::open(dir.path().to_path_buf()).expect("再次打开失败");
        assert_eq!(reopened.window_position(), Some(&free));
        drop(reopened);

        // 恢复默认移除记录，其他状态文件不受影响。
        prefs.reset_window_position().expect("重置位置失败");
        assert!(prefs.window_position().is_none());
        prefs.flush().expect("刷新失败");
        assert!(
            !dir.join(WINDOW_POSITION_FILE).exists(),
            "重置应清除位置文件"
        );
        assert_eq!(read_disk_settings(dir.path()).theme, ThemeMode::Dark);
        assert_eq!(read_disk_collapsed(dir.path()), vec!["alpha".to_owned()]);
        // 重复重置幂等且不写盘。
        prefs.reset_window_position().expect("重复重置失败");
        prefs.flush().expect("刷新失败");
        prefs.shutdown().expect("退出失败");
        assert_eq!(
            entries(dir.path()),
            vec![SETTINGS_FILE.to_owned(), UI_STATE_FILE.to_owned()]
        );
        let reopened = Preferences::open(dir.path().to_path_buf()).expect("重置后打开失败");
        assert!(reopened.window_position().is_none());
        drop(reopened);
    }

    #[test]
    fn window_position_corrupt_or_unknown_version_is_non_fatal_and_recoverable() {
        let bad_cases: [(&str, &[u8], &str); 10] = [
            ("position-json", b"{\"version\":1,", ERR_POSITION_INVALID),
            ("position-empty", b"", ERR_POSITION_INVALID),
            ("position-array", b"[1,2,3]", ERR_POSITION_INVALID),
            (
                "position-version",
                b"{\"version\":2,\"monitor\":\"m\",\"x\":0.5,\"y\":0.5,\"dock\":null}",
                ERR_POSITION_VERSION,
            ),
            (
                "position-version-zero",
                b"{\"version\":0,\"monitor\":\"m\",\"x\":0.5,\"y\":0.5}",
                ERR_POSITION_VERSION,
            ),
            (
                "position-x-high",
                b"{\"version\":1,\"monitor\":\"m\",\"x\":1.1,\"y\":0.5}",
                ERR_POSITION_INVALID,
            ),
            (
                "position-y-low",
                b"{\"version\":1,\"monitor\":\"m\",\"x\":0.5,\"y\":-0.1}",
                ERR_POSITION_INVALID,
            ),
            (
                "position-monitor-empty",
                b"{\"version\":1,\"monitor\":\"\",\"x\":0.5,\"y\":0.5}",
                ERR_POSITION_INVALID,
            ),
            (
                "position-dock-bottom",
                b"{\"version\":1,\"monitor\":\"m\",\"x\":0.5,\"y\":0.5,\"dock\":\"bottom\"}",
                ERR_POSITION_INVALID,
            ),
            (
                "position-extra-field",
                b"{\"version\":1,\"monitor\":\"m\",\"x\":0.5,\"y\":0.5,\"pinned\":true}",
                ERR_POSITION_INVALID,
            ),
        ];
        for (tag, raw, expected) in bad_cases {
            let dir = TestDir::new(tag);
            fs::write(dir.join(WINDOW_POSITION_FILE), raw).expect("写入坏记录夹具失败");
            let mut prefs =
                Preferences::open(dir.path().to_path_buf()).expect("坏位置记录不得阻断主程序打开");
            assert!(prefs.window_position().is_none(), "{tag} 不应加载出记录");
            assert_eq!(prefs.window_position_error(), Some(expected), "{tag}");
            let path_text = dir.path().to_string_lossy().into_owned();
            assert!(!expected.contains(&path_text));

            // 加载失败后普通偏好保存、会话内拖动位置、flush 与 shutdown 均不得覆盖原件。
            prefs
                .apply(Edit::Theme(ThemeMode::Dark))
                .expect("应用主题失败");
            prefs
                .apply_window_position(sample_position("session", 0.4, 0.6, Some(DockEdge::Top)))
                .expect("加载失败仍应允许会话内位置更新");
            assert_eq!(
                prefs.window_position().map(|r| r.monitor.as_str()),
                Some("session")
            );
            assert_eq!(prefs.window_position_error(), Some(expected), "{tag}");
            assert!(prefs.window_position_protected(), "{tag}");
            prefs.flush().expect("受保护时刷新不应尝试覆盖原件");
            assert_eq!(prefs.window_position_error(), Some(expected));
            assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);
            prefs
                .apply_window_position(sample_position("exit", 0.1, 0.9, None))
                .expect("再次更新会话内位置失败");
            prefs.shutdown().expect("受保护退出不应写位置文件");
            assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);

            // 重新打开仍识别同一种损坏；显式恢复默认后才可清除原件并重新保存。
            let mut reopened = Preferences::open(dir.path().to_path_buf()).expect("重新打开失败");
            assert!(reopened.window_position().is_none());
            assert_eq!(reopened.window_position_error(), Some(expected));
            reopened.reset_window_position().expect("重置失败");
            assert_eq!(reopened.window_position_error(), None);
            assert!(!reopened.window_position_protected());
            reopened.flush().expect("重置刷新失败");
            assert!(!dir.join(WINDOW_POSITION_FILE).exists());
            let fresh = sample_position("fresh", 0.5, 0.25, Some(DockEdge::Right));
            reopened
                .apply_window_position(fresh.clone())
                .expect("显式重置后应允许保存");
            reopened.flush().expect("重置后保存刷新失败");
            assert_eq!(read_disk_window_position(dir.path()), fresh);
            reopened.shutdown().expect("退出失败");
        }

        // 读取失败（目录占位）同样不阻断且保留原对象。
        let dir = TestDir::new("position-read-error");
        fs::create_dir(dir.join(WINDOW_POSITION_FILE)).expect("创建占位目录失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("读取失败不应阻断打开");
        assert!(prefs.window_position().is_none());
        assert_eq!(prefs.window_position_error(), Some(ERR_POSITION_READ));
        prefs
            .apply_window_position(sample_position("m", 0.5, 0.5, None))
            .expect("读取失败时仍应接受会话内位置");
        assert_eq!(prefs.window_position_error(), Some(ERR_POSITION_READ));
        prefs.flush().expect("受保护刷新不应尝试写入");
        assert!(dir.join(WINDOW_POSITION_FILE).is_dir(), "原件应保持不变");
        assert_eq!(
            entries(dir.path()),
            vec![WINDOW_POSITION_FILE.to_owned()],
            "不应遗留临时文件"
        );
        // 显式重置尝试移除占位目录失败并保留证据；排除障碍后重试成功。
        prefs.reset_window_position().expect("重置入队失败");
        assert_eq!(prefs.window_position_error(), None);
        assert_eq!(
            prefs.flush().expect_err("目录目标移除应失败"),
            ERR_POSITION_REMOVE_FAILED
        );
        assert!(dir.join(WINDOW_POSITION_FILE).is_dir());
        let backup = dir.join("position-blocker-backup");
        fs::rename(dir.join(WINDOW_POSITION_FILE), &backup).expect("改名保留占位目录失败");
        prefs.flush().expect("排除障碍后重置重试应成功");
        assert!(!dir.join(WINDOW_POSITION_FILE).exists());
        let fresh = sample_position("fresh", 0.25, 0.75, None);
        prefs
            .apply_window_position(fresh.clone())
            .expect("重置后保存应接受");
        prefs.flush().expect("重置后保存应成功");
        assert_eq!(read_disk_window_position(dir.path()), fresh);
        assert!(backup.is_dir());
        prefs.shutdown().expect("退出失败");
    }

    #[test]
    fn window_position_oversized_file_is_rejected_without_overwrite() {
        let dir = TestDir::new("position-oversized");
        let mut raw = br#"{"version":1,"monitor":"m","x":0.5,"y":0.5,"dock":null}"#.to_vec();
        raw.resize(20 * 1024, b' ');
        fs::write(dir.join(WINDOW_POSITION_FILE), &raw).expect("写入超大夹具失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("超大文件不应阻断打开");
        assert!(prefs.window_position().is_none());
        assert_eq!(prefs.window_position_error(), Some(ERR_POSITION_INVALID));
        assert!(prefs.window_position_protected());
        prefs
            .apply_window_position(sample_position("session", 0.2, 0.8, Some(DockEdge::Left)))
            .expect("会话内位置应接受");
        prefs
            .apply(Edit::Theme(ThemeMode::Dark))
            .expect("普通设置修改应成功");
        prefs.flush().expect("受保护刷新应成功");
        assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);
        assert_eq!(prefs.window_position_error(), Some(ERR_POSITION_INVALID));
        prefs.shutdown().expect("受保护退出应成功");
        assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);

        let mut reopened = Preferences::open(dir.path().to_path_buf()).expect("重新打开失败");
        assert_eq!(reopened.window_position_error(), Some(ERR_POSITION_INVALID));
        reopened.reset_window_position().expect("重置失败");
        reopened.flush().expect("重置应移除超大原文件");
        assert!(!dir.join(WINDOW_POSITION_FILE).exists());
        let fresh = sample_position("fresh", 0.5, 0.5, None);
        reopened
            .apply_window_position(fresh.clone())
            .expect("显式重置后保存应接受");
        reopened.flush().expect("刷新失败");
        assert_eq!(read_disk_window_position(dir.path()), fresh);
        reopened.shutdown().expect("退出失败");
    }

    #[test]
    fn window_position_accepts_shuffled_valid_record_and_rejects_invalid_edits() {
        let dir = TestDir::new("position-shuffled");
        let raw =
            br#"{"dock":"top","y":0.25,"monitor":"\\\\?\\DISPLAY#ABC#1","version":1,"x":0.75}"#;
        fs::write(dir.join(WINDOW_POSITION_FILE), raw).expect("写入夹具失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        let loaded = prefs.window_position().expect("乱序字段应正常解析").clone();
        assert_eq!(loaded.monitor, r"\\?\DISPLAY#ABC#1");
        assert_eq!(loaded.x, 0.75);
        assert_eq!(loaded.y, 0.25);
        assert_eq!(loaded.dock, Some(DockEdge::Top));
        assert_eq!(prefs.window_position_error(), None);
        prefs.flush().expect("刷新失败");
        assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);

        // 非法记录在入队前被拒绝且无副作用。
        for bad in [
            WindowPositionRecord {
                monitor: String::new(),
                x: 0.5,
                y: 0.5,
                dock: None,
            },
            WindowPositionRecord {
                monitor: "m".to_owned(),
                x: 1.5,
                y: 0.5,
                dock: None,
            },
            WindowPositionRecord {
                monitor: "m".to_owned(),
                x: f64::NAN,
                y: 0.5,
                dock: None,
            },
            WindowPositionRecord {
                monitor: "bad\nmonitor".to_owned(),
                x: 0.5,
                y: 0.5,
                dock: None,
            },
        ] {
            assert_eq!(
                prefs.apply_window_position(bad),
                Err(ERR_POSITION_INVALID.to_owned())
            );
        }
        assert_eq!(prefs.window_position(), Some(&loaded));
        prefs.shutdown().expect("退出失败");
        assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);
    }

    #[test]
    fn window_position_out_of_order_updates_and_shutdown_overwrite_keep_latest() {
        let dir = TestDir::new("position-order");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        let a = sample_position("m1", 0.1, 0.1, None);
        let b = sample_position("m2", 0.2, 0.2, Some(DockEdge::Top));
        let c = sample_position("m3", 0.3, 0.3, Some(DockEdge::Right));
        let d = sample_position("m4", 0.9, 0.8, Some(DockEdge::Left));
        // 连续快速修改并夹入重置，最终只保留最后一次状态。
        prefs.apply_window_position(a).expect("保存 A 失败");
        prefs.apply_window_position(b).expect("保存 B 失败");
        prefs.reset_window_position().expect("重置失败");
        prefs.apply_window_position(c.clone()).expect("保存 C 失败");
        prefs.flush().expect("刷新失败");
        assert_eq!(read_disk_window_position(dir.path()), c);
        assert_eq!(prefs.window_position(), Some(&c));

        // 退出时排空并覆盖为最新位置。
        prefs.apply_window_position(d.clone()).expect("保存 D 失败");
        prefs.shutdown().expect("退出应排空位置写入");
        assert_eq!(read_disk_window_position(dir.path()), d);
        assert_eq!(entries(dir.path()), vec![WINDOW_POSITION_FILE.to_owned()]);
        let reopened = Preferences::open(dir.path().to_path_buf()).expect("重新打开失败");
        assert_eq!(reopened.window_position(), Some(&d));
        drop(reopened);
    }

    #[test]
    fn window_position_worker_ignores_stale_revision_writes() {
        let dir = TestDir::new("position-stale-worker");
        let newer = sample_position("newer", 0.6, 0.6, Some(DockEdge::Top));
        let stale = sample_position("stale", 0.1, 0.1, None);
        let mut writer = Writer::new(
            dir.path().to_path_buf(),
            Settings::default(),
            Vec::new(),
            None,
            false,
        );
        assert!(!writer.handle(Command {
            revision: 5,
            kind: CommandKind::WindowPosition(Some(newer.clone())),
        }));
        assert_eq!(read_disk_window_position(dir.path()), newer);
        // 低修订的保存与重置都必须被丢弃，不能覆盖较新位置。
        assert!(!writer.handle(Command {
            revision: 3,
            kind: CommandKind::WindowPosition(Some(stale)),
        }));
        assert_eq!(read_disk_window_position(dir.path()), newer);
        assert!(!writer.handle(Command {
            revision: 4,
            kind: CommandKind::WindowPosition(None),
        }));
        assert_eq!(read_disk_window_position(dir.path()), newer);
        // 修订号不回退，flush 目标仍可确认已落盘。
        let (ack_tx, ack_rx) = async_channel::bounded(1);
        assert!(!writer.handle(Command {
            revision: 5,
            kind: CommandKind::Flush {
                target: 5,
                ack: ack_tx,
            },
        }));
        assert_eq!(ack_rx.recv_blocking().expect("等待 flush 结果失败"), Ok(()));
    }

    #[test]
    fn window_position_write_failure_preserves_old_file_and_retries() {
        let dir = TestDir::new("position-write-failure");
        let original = sample_position("old", 0.2, 0.3, Some(DockEdge::Left));
        let raw = window_position::encode_window_position(&original).expect("编码夹具失败");
        fs::write(dir.join(WINDOW_POSITION_FILE), &raw).expect("写入初始位置失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        assert_eq!(prefs.window_position(), Some(&original));

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let guard = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(dir.join(WINDOW_POSITION_FILE))
                .expect("独占打开合成位置文件失败");
            let updated = sample_position("new", 0.7, 0.4, Some(DockEdge::Right));
            prefs.apply_window_position(updated).expect("应用位置失败");
            assert_eq!(
                prefs.window_position().map(|r| r.monitor.as_str()),
                Some("new")
            );
            let error = prefs
                .request_flush()
                .unwrap()
                .recv_blocking()
                .unwrap()
                .expect_err("文件被占用时写入应失败");
            assert_eq!(error, ERR_RENAME_FAILED);
            drop(guard);
            assert!(fs::read(dir.join(WINDOW_POSITION_FILE)).expect("读取失败") == raw);
            assert_eq!(
                entries(dir.path()),
                vec![WINDOW_POSITION_FILE.to_owned()],
                "失败后不应遗留临时文件"
            );
            prefs.flush().expect("解除占用后重试应成功");
            let disk = read_disk_window_position(dir.path());
            assert_eq!(disk.monitor, "new");
            assert_eq!(disk.dock, Some(DockEdge::Right));
            assert_eq!(
                entries(dir.path()),
                vec![WINDOW_POSITION_FILE.to_owned()],
                "重试后不应遗留临时文件"
            );
        }

        // 退出排空写入失败应回报错误且不遗留临时文件。
        fs::write(dir.join(WINDOW_POSITION_FILE), &raw).expect("重置夹具失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("重新打开失败");
        fs::remove_file(dir.join(WINDOW_POSITION_FILE)).expect("移除位置文件失败");
        fs::create_dir(dir.join(WINDOW_POSITION_FILE)).expect("创建占位目录失败");
        prefs
            .apply_window_position(sample_position("exit", 0.4, 0.4, None))
            .expect("应用位置失败");
        let error = prefs.shutdown().expect_err("退出写入目录目标应失败");
        assert_eq!(error, ERR_RENAME_FAILED);
        assert!(dir.join(WINDOW_POSITION_FILE).is_dir());
    }

    #[test]
    fn window_position_reset_failure_is_reported_and_keeps_file_for_retry() {
        let dir = TestDir::new("position-reset-failure");
        let record = sample_position("m", 0.5, 0.5, None);
        fs::write(
            dir.join(WINDOW_POSITION_FILE),
            window_position::encode_window_position(&record).unwrap(),
        )
        .expect("写入位置失败");
        let mut prefs = Preferences::open(dir.path().to_path_buf()).expect("打开失败");
        // 在目标位置放置目录，使移除失败并保留原对象。
        fs::remove_file(dir.join(WINDOW_POSITION_FILE)).expect("移除位置文件失败");
        fs::create_dir(dir.join(WINDOW_POSITION_FILE)).expect("创建占位目录失败");
        prefs.reset_window_position().expect("重置入队应成功");
        let error = prefs.flush().expect_err("目标为目录时移除应失败");
        assert_eq!(error, ERR_POSITION_REMOVE_FAILED);
        assert!(dir.join(WINDOW_POSITION_FILE).is_dir());
        assert_eq!(
            entries(dir.path()),
            vec![WINDOW_POSITION_FILE.to_owned()],
            "失败不应遗留临时文件"
        );
        // 排除障碍后重试移除成功。
        fs::remove_dir(dir.join(WINDOW_POSITION_FILE)).expect("移除占位目录失败");
        prefs.flush().expect("重试重置应成功");
        assert!(!dir.join(WINDOW_POSITION_FILE).exists());
        assert!(entries(dir.path()).is_empty());
        prefs.shutdown().expect("退出失败");
    }
}
