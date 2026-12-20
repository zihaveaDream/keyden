//! 窗口位置私有记录的数据结构与文件编解码；不依赖任何平台或窗口 API。
//!
//! 文件 `window-position.json` 仅保存版本、显示器设备标识、归一化横纵位置
//! 与停靠方向。记录缺失表示跟随托盘。未知字段、未知版本与越界数值均按损坏
//! 处理，由调用方保留原文件并通过恢复默认入口清除。

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Map, Value};

use super::{
    ERR_ENCODE_FAILED, ERR_POSITION_INVALID, ERR_POSITION_READ, ERR_POSITION_REMOVE_FAILED,
    ERR_POSITION_VERSION,
};

/// 私有窗口位置文件名，独立于 `settings.json` 与 `ui-state.json`。
pub const WINDOW_POSITION_FILE: &str = "window-position.json";
/// 当前支持的位置记录版本。
pub const WINDOW_POSITION_VERSION: u32 = 1;
/// 设备标识字符上限，避免异常文件放大内存。
const MAX_MONITOR_CHARS: usize = 256;
/// 位置文件大小上限，超出按损坏记录处理。
const MAX_POSITION_FILE_BYTES: usize = 16 * 1024;

/// 允许停靠的边；底边仅限制越界，不参与停靠。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockEdge {
    Top,
    Left,
    Right,
}

impl DockEdge {
    /// 写入 JSON 的固定小写名称。
    pub fn as_str(self) -> &'static str {
        match self {
            DockEdge::Top => "top",
            DockEdge::Left => "left",
            DockEdge::Right => "right",
        }
    }

    /// 仅接受 top、left、right；bottom 等其它值均视为无效。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "top" => Some(DockEdge::Top),
            "left" => Some(DockEdge::Left),
            "right" => Some(DockEdge::Right),
            _ => None,
        }
    }
}

/// 窗口位置私有记录：显示器设备标识、归一化横纵位置（0–1）与停靠方向。
///
/// `dock` 为 `None` 表示自由位置；跟随托盘由记录缺失表示。
#[derive(Clone, Debug, PartialEq)]
pub struct WindowPositionRecord {
    pub monitor: String,
    pub x: f64,
    pub y: f64,
    pub dock: Option<DockEdge>,
}

impl WindowPositionRecord {
    /// 构造并校验记录；失败返回固定错误码且不携带任何路径或内容。
    pub fn new(
        monitor: impl Into<String>,
        x: f64,
        y: f64,
        dock: Option<DockEdge>,
    ) -> Result<Self, String> {
        let record = Self {
            monitor: monitor.into(),
            x,
            y,
            dock,
        };
        record.validate()?;
        Ok(record)
    }

    /// 校验设备标识与归一化比例；与加载路径共用同一组约束。
    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_monitor(&self.monitor) {
            return Err(ERR_POSITION_INVALID.to_owned());
        }
        if !is_unit_ratio(self.x) || !is_unit_ratio(self.y) {
            return Err(ERR_POSITION_INVALID.to_owned());
        }
        Ok(())
    }
}

fn is_valid_monitor(monitor: &str) -> bool {
    !monitor.is_empty()
        && monitor.chars().count() <= MAX_MONITOR_CHARS
        && !monitor.chars().any(char::is_control)
}

fn is_unit_ratio(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

/// 将记录编码为固定字段的 JSON；不包含图钉、可见状态、查询或账户内容。
pub(super) fn encode_window_position(record: &WindowPositionRecord) -> Result<Vec<u8>, String> {
    record.validate()?;
    let mut object = Map::new();
    object.insert("version".to_owned(), Value::from(WINDOW_POSITION_VERSION));
    object.insert("monitor".to_owned(), Value::from(record.monitor.clone()));
    object.insert("x".to_owned(), Value::from(record.x));
    object.insert("y".to_owned(), Value::from(record.y));
    object.insert(
        "dock".to_owned(),
        match record.dock {
            Some(edge) => Value::from(edge.as_str()),
            None => Value::Null,
        },
    );
    serde_json::to_vec_pretty(&Value::Object(object)).map_err(|_| ERR_ENCODE_FAILED.to_owned())
}

/// 解析并严格校验记录；仅接受版本 1 与规定字段。
pub(super) fn parse_window_position(bytes: &[u8]) -> Result<WindowPositionRecord, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| ERR_POSITION_INVALID.to_owned())?;
    let object = value
        .as_object()
        .ok_or_else(|| ERR_POSITION_INVALID.to_owned())?;
    for key in object.keys() {
        if !matches!(key.as_str(), "version" | "monitor" | "x" | "y" | "dock") {
            return Err(ERR_POSITION_INVALID.to_owned());
        }
    }
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| ERR_POSITION_INVALID.to_owned())?;
    if version != u64::from(WINDOW_POSITION_VERSION) {
        return Err(ERR_POSITION_VERSION.to_owned());
    }
    let monitor = object
        .get("monitor")
        .and_then(Value::as_str)
        .ok_or_else(|| ERR_POSITION_INVALID.to_owned())?;
    let x = object
        .get("x")
        .and_then(Value::as_f64)
        .ok_or_else(|| ERR_POSITION_INVALID.to_owned())?;
    let y = object
        .get("y")
        .and_then(Value::as_f64)
        .ok_or_else(|| ERR_POSITION_INVALID.to_owned())?;
    let dock = match object.get("dock") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            Some(DockEdge::parse(text).ok_or_else(|| ERR_POSITION_INVALID.to_owned())?)
        }
        Some(_) => return Err(ERR_POSITION_INVALID.to_owned()),
    };
    let record = WindowPositionRecord {
        monitor: monitor.to_owned(),
        x,
        y,
        dock,
    };
    record.validate()?;
    Ok(record)
}

/// 只读加载私有位置文件；缺失为无记录，损坏或读取失败返回固定错误码。
/// 加载失败不阻断主程序，且绝不改写原有文件。
pub(super) fn load_window_position(dir: &Path) -> (Option<WindowPositionRecord>, Option<String>) {
    let path = dir.join(WINDOW_POSITION_FILE);
    let bytes = match read_bounded(&path, MAX_POSITION_FILE_BYTES + 1) {
        Ok(Some(bytes)) if bytes.len() > MAX_POSITION_FILE_BYTES => {
            return (None, Some(ERR_POSITION_INVALID.to_owned()))
        }
        Ok(Some(bytes)) => bytes,
        Ok(None) => return (None, None),
        Err(()) => return (None, Some(ERR_POSITION_READ.to_owned())),
    };
    match parse_window_position(&bytes) {
        Ok(record) => (Some(record), None),
        Err(code) => (None, Some(code)),
    }
}

/// 有界读取文件：最多读取 `limit` 字节后停止，避免异常大文件占用内存。
/// 文件缺失返回 `Ok(None)`；打开或读取失败返回 `Err(())`，由调用方映射固定错误码。
fn read_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, ()> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    while bytes.len() < limit {
        let remaining = limit - bytes.len();
        let want = remaining.min(chunk.len());
        let read = match file.read(&mut chunk[..want]) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(()),
        };
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(Some(bytes))
}

/// 恢复默认位置时移除私有记录文件；文件缺失视为已重置。
pub(super) fn remove_window_position(dir: &Path) -> Result<(), String> {
    match fs::remove_file(dir.join(WINDOW_POSITION_FILE)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERR_POSITION_REMOVE_FAILED.to_owned()),
    }
}
