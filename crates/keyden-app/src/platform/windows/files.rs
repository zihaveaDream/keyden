//! Windows 原生文件选择对话框。
//!
//! 使用 `IFileOpenDialog` / `IFileSaveDialog` 实现带格式过滤的单选本地文件对话框。
//! 每次调用在独立 STA 线程运行，主窗口句柄仅借用并校验，不负责创建或销毁窗口。

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::{HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
    FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

/// 固定英文错误码：owner 为空或不是有效窗口。
const ERR_INVALID_OWNER: &str = "file_dialog_invalid_owner";

/// 从当前 GPUI 窗口取对话框所属 HWND，调用方保持宿主窗口存活。
pub fn owner(window: &impl HasWindowHandle) -> Result<isize, String> {
    let handle = window
        .window_handle()
        .map_err(|_| ERR_INVALID_OWNER.to_owned())?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get()),
        _ => Err(ERR_INVALID_OWNER.into()),
    }
}
/// 固定英文错误码：后台线程创建失败。
const ERR_THREAD_SPAWN: &str = "file_dialog_thread_spawn_failed";
/// 固定英文错误码：后台线程异常退出。
const ERR_THREAD_JOIN: &str = "file_dialog_thread_failed";
/// 固定英文错误码：COM 初始化失败。
const ERR_COM_INIT: &str = "file_dialog_com_init_failed";
/// 固定英文错误码：创建对话框对象失败。
const ERR_DIALOG_CREATE: &str = "file_dialog_create_failed";
/// 固定英文错误码：设置标题、过滤器或默认文件名失败。
const ERR_DIALOG_SETUP: &str = "file_dialog_setup_failed";
/// 固定英文错误码：读写对话框选项失败。
const ERR_DIALOG_OPTIONS: &str = "file_dialog_options_failed";
/// 固定英文错误码：显示对话框失败。
const ERR_DIALOG_SHOW: &str = "file_dialog_show_failed";
/// 固定英文错误码：读取选择结果失败。
const ERR_DIALOG_RESULT: &str = "file_dialog_result_failed";
/// 固定英文错误码：解析结果路径失败。
const ERR_DIALOG_PATH: &str = "file_dialog_path_failed";

/// 文件对话框用途。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DialogKind {
    /// 选择要识别的图片文件。
    Image,
    /// 选择要导入的备份文件。
    Import,
    /// 导出 Vault JSON。
    ExportJson,
    /// 导出 TXT 备份。
    ExportTxt,
}

/// 在独立 STA 线程中弹出文件对话框。
///
/// `owner` 为 GPUI 主窗口的非零 HWND 数值，仅作为模态父窗口借用并校验有效性，
/// 不会销毁窗口。取消返回 `Ok(None)`，其他失败返回固定英文错误码。
pub fn choose(owner: isize, kind: DialogKind, zh: bool) -> Result<Option<PathBuf>, String> {
    if owner == 0 {
        return Err(ERR_INVALID_OWNER.to_string());
    }
    let owner_hwnd = HWND(owner as *mut c_void);
    // SAFETY: owner 是调用方提供的非零 HWND，仅查询其是否仍有效，不接管所有权、
    // 不修改窗口状态，也不会在此处销毁窗口；校验后只把数值传入后台线程。
    if !unsafe { IsWindow(Some(owner_hwnd)) }.as_bool() {
        return Err(ERR_INVALID_OWNER.to_string());
    }

    let join = std::thread::Builder::new()
        .name("keyden-file-dialog".to_string())
        .spawn(move || run_dialog(owner, kind, zh))
        .map_err(|_| ERR_THREAD_SPAWN.to_string())?
        .join();

    match join {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(code)) => Err(code.to_string()),
        Err(_) => Err(ERR_THREAD_JOIN.to_string()),
    }
}

/// 后台 STA 线程入口：初始化 COM、创建并运行对话框。
fn run_dialog(owner: isize, kind: DialogKind, zh: bool) -> Result<Option<PathBuf>, &'static str> {
    // COM 守卫先声明，确保对话框等 COM 对象先释放、CoUninitialize 最后执行。
    let _com = ComGuard::init()?;

    if is_save(kind) {
        // SAFETY: 当前线程已成功 CoInitializeEx 进入 STA；FileSaveDialog 是系统组件，
        // 不聚合外部未知对象（None）；返回的引用计数接口由局部变量持有并在函数内释放。
        let dialog: IFileSaveDialog =
            unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) }
                .map_err(|_| ERR_DIALOG_CREATE)?;
        configure_dialog(&dialog, kind, zh)?;
        show_dialog(&dialog, owner)
    } else {
        // SAFETY: 当前线程已成功 CoInitializeEx 进入 STA；FileOpenDialog 是系统组件，
        // 不聚合外部未知对象（None）；返回的引用计数接口由局部变量持有并在函数内释放。
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }
                .map_err(|_| ERR_DIALOG_CREATE)?;
        configure_dialog(&dialog, kind, zh)?;
        show_dialog(&dialog, owner)
    }
}

/// COM 初始化守卫：仅在初始化成功后构造，Drop 时严格配对一次 `CoUninitialize`。
struct ComGuard;

impl ComGuard {
    /// 在当前线程初始化 STA。
    fn init() -> Result<Self, &'static str> {
        // SAFETY: 在当前独立后台线程调用，保留参数为空；S_OK 与 S_FALSE 都表示
        // 本线程已成功初始化并需要配对 CoUninitialize，故构造守卫在 Drop 中释放；
        // 其他失败结果（如 RPC_E_CHANGED_MODE）不构造守卫，也就不会调用反初始化。
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self)
        } else {
            Err(ERR_COM_INIT)
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: 守卫只会在同线程 CoInitializeEx 成功后存在，且 Drop 仅执行一次，
        // 此时函数内的对话框等 COM 接口已按逆序释放，配对调用 CoUninitialize。
        unsafe { CoUninitialize() };
    }
}

/// 创建对话框后的配置：过滤器、标题、默认文件名/扩展名与选项。
fn configure_dialog(dialog: &IFileDialog, kind: DialogKind, zh: bool) -> Result<(), &'static str> {
    let filter_name = wide_null(filter_name(kind, zh));
    let filter_pattern = wide_null(&filter_pattern(kind));
    let title = wide_null(dialog_title(kind, zh));
    let default_name = default_file_name(kind).map(wide_null);
    let default_extension = default_extension(kind).map(wide_null);
    let specs = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(filter_name.as_ptr()),
        pszSpec: PCWSTR(filter_pattern.as_ptr()),
    }];

    // SAFETY: dialog 是本线程持有的有效 COM 接口；所有 PCWSTR 均指向本函数栈上仍存活的
    // NUL 结尾宽字符串，SetFileTypes 只借用 spec 并复制其内容，调用返回后不保留指针。
    // 选项读写只作用于当前对话框，不涉及外部句柄或内存释放。
    unsafe {
        dialog.SetFileTypes(&specs).map_err(|_| ERR_DIALOG_SETUP)?;
        dialog.SetFileTypeIndex(1).map_err(|_| ERR_DIALOG_SETUP)?;
        dialog
            .SetTitle(PCWSTR(title.as_ptr()))
            .map_err(|_| ERR_DIALOG_SETUP)?;
        if let Some(name) = &default_name {
            dialog
                .SetFileName(PCWSTR(name.as_ptr()))
                .map_err(|_| ERR_DIALOG_SETUP)?;
        }
        if let Some(extension) = &default_extension {
            dialog
                .SetDefaultExtension(PCWSTR(extension.as_ptr()))
                .map_err(|_| ERR_DIALOG_SETUP)?;
        }

        let current = dialog.GetOptions().map_err(|_| ERR_DIALOG_OPTIONS)?;
        dialog
            .SetOptions(dialog_options(kind, current))
            .map_err(|_| ERR_DIALOG_OPTIONS)?;
    }
    Ok(())
}

/// 显示模态对话框并读取单选文件路径。
fn show_dialog(dialog: &IFileDialog, owner: isize) -> Result<Option<PathBuf>, &'static str> {
    // SAFETY: dialog 是本线程持有的有效 COM 接口；owner 在进入后台线程前已用 IsWindow
    // 校验且只作为父窗口借用，本函数不接管、不释放也不销毁该 HWND；Show 在 STA 线程内
    // 阻塞运行模态消息循环，返回后接口仍由 dialog 局部变量持有。
    let show_result = unsafe { dialog.Show(Some(HWND(owner as *mut c_void))) };
    match classify_show_result(show_result) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(code) => return Err(code),
    }

    // SAFETY: Show 已成功，dialog 仍有效；GetResult 返回由 COM 引用计数的 IShellItem，
    // 其生命周期由局部变量 item 管理，离开作用域时自动 Release。
    let item: IShellItem = unsafe { dialog.GetResult() }.map_err(|_| ERR_DIALOG_RESULT)?;

    // SAFETY: item 在作用域内有效；GetDisplayName 按 COM 约定返回由任务分配器分配的
    // NUL 结尾 UTF-16 缓冲区，成功时立即交由 CoTaskString 守卫持有并在 Drop 时释放。
    let raw: PWSTR =
        unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.map_err(|_| ERR_DIALOG_PATH)?;
    let owned = CoTaskString(raw);
    owned.to_path_buf().map(Some)
}

/// `GetDisplayName` 返回的 PWSTR 守卫，确保通过 `CoTaskMemFree` 恰好释放一次。
struct CoTaskString(PWSTR);

impl CoTaskString {
    /// 将 NUL 结尾的宽字符路径复制为 `PathBuf`，不做 UTF-8 有损转换。
    fn to_path_buf(&self) -> Result<PathBuf, &'static str> {
        if self.0.is_null() {
            return Err(ERR_DIALOG_PATH);
        }
        // SAFETY: 指针来自成功的 GetDisplayName，在守卫释放前保持有效且以 NUL 结尾；
        // as_wide 只读该缓冲区，随后立即复制到 OsString，不保留借用，Drop 时才释放内存。
        let wide = unsafe { self.0.as_wide() };
        if wide.is_empty() {
            return Err(ERR_DIALOG_PATH);
        }
        Ok(PathBuf::from(OsString::from_wide(wide)))
    }
}

impl Drop for CoTaskString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 仅释放 GetDisplayName 通过 CoTaskMemAlloc 分配的指针，守卫只 Drop
            // 一次且释放后不再访问该内存。
            unsafe { CoTaskMemFree(Some(self.0.as_ptr() as *const c_void)) };
        }
    }
}

/// 是否为保存对话框。
fn is_save(kind: DialogKind) -> bool {
    matches!(kind, DialogKind::ExportJson | DialogKind::ExportTxt)
}

/// 取消结果判断：`HRESULT_FROM_WIN32(ERROR_CANCELLED)` 映射为取消。
fn is_cancelled(hr: HRESULT) -> bool {
    hr == HRESULT::from_win32(ERROR_CANCELLED.0)
}

/// 将 Show 结果归类：`Ok(true)` 为已确认，`Ok(false)` 为取消，`Err` 为固定错误码。
fn classify_show_result(result: windows::core::Result<()>) -> Result<bool, &'static str> {
    match result {
        Ok(()) => Ok(true),
        Err(error) if is_cancelled(error.code()) => Ok(false),
        Err(_) => Err(ERR_DIALOG_SHOW),
    }
}

/// 对话框过滤器的扩展名列表（不含前导点）。
fn filter_extensions(kind: DialogKind) -> &'static [&'static str] {
    match kind {
        DialogKind::Image => &["png", "jpg", "jpeg", "bmp", "webp", "gif"],
        DialogKind::Import => &["json", "txt"],
        DialogKind::ExportJson => &["json"],
        DialogKind::ExportTxt => &["txt"],
    }
}

/// 由扩展名列表生成 Win32 过滤器模式（如 `*.png;*.jpg`）。
fn filter_pattern(kind: DialogKind) -> String {
    let mut pattern = String::new();
    for (index, extension) in filter_extensions(kind).iter().enumerate() {
        if index > 0 {
            pattern.push(';');
        }
        pattern.push_str("*.");
        pattern.push_str(extension);
    }
    pattern
}

/// 过滤器显示名称，按 `zh` 选择中文或英文。
fn filter_name(kind: DialogKind, zh: bool) -> &'static str {
    match (kind, zh) {
        (DialogKind::Image, true) => "图片",
        (DialogKind::Image, false) => "Images",
        (DialogKind::Import, true) => "备份文件",
        (DialogKind::Import, false) => "Backup",
        (DialogKind::ExportJson, _) => "JSON",
        (DialogKind::ExportTxt, _) => "TXT",
    }
}

/// 对话框标题，按 `zh` 选择中文或英文。
fn dialog_title(kind: DialogKind, zh: bool) -> &'static str {
    match (kind, zh) {
        (DialogKind::Image, true) => "选择图片",
        (DialogKind::Image, false) => "Select Image",
        (DialogKind::Import, true) => "导入文件",
        (DialogKind::Import, false) => "Import File",
        (DialogKind::ExportJson, true) => "导出 JSON",
        (DialogKind::ExportJson, false) => "Export JSON",
        (DialogKind::ExportTxt, true) => "导出 TXT",
        (DialogKind::ExportTxt, false) => "Export TXT",
    }
}

/// 保存对话框的默认文件名；打开对话框无默认文件名。
fn default_file_name(kind: DialogKind) -> Option<&'static str> {
    match kind {
        DialogKind::ExportJson => Some("keyden_vault.json"),
        DialogKind::ExportTxt => Some("keyden_backup.txt"),
        DialogKind::Image | DialogKind::Import => None,
    }
}

/// 保存对话框的默认扩展名（不含前导点）。
fn default_extension(kind: DialogKind) -> Option<&'static str> {
    match kind {
        DialogKind::ExportJson => Some("json"),
        DialogKind::ExportTxt => Some("txt"),
        DialogKind::Image | DialogKind::Import => None,
    }
}

/// 在保留对话框默认选项的基础上补充单选、本地与存在/覆盖约束。
fn dialog_options(kind: DialogKind, current: FILEOPENDIALOGOPTIONS) -> FILEOPENDIALOGOPTIONS {
    let single = current & !FOS_ALLOWMULTISELECT;
    let base = single | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
    if is_save(kind) {
        base | FOS_OVERWRITEPROMPT
    } else {
        base | FOS_FILEMUSTEXIST
    }
}

/// 将字符串编码为 NUL 结尾的 UTF-16 缓冲区。
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_patterns_match_expected_extensions() {
        assert_eq!(
            filter_pattern(DialogKind::Image),
            "*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif"
        );
        assert_eq!(filter_pattern(DialogKind::Import), "*.json;*.txt");
        assert_eq!(filter_pattern(DialogKind::ExportJson), "*.json");
        assert_eq!(filter_pattern(DialogKind::ExportTxt), "*.txt");
    }

    #[test]
    fn filter_names_and_titles_switch_between_zh_and_en() {
        assert_eq!(filter_name(DialogKind::Image, true), "图片");
        assert_eq!(filter_name(DialogKind::Image, false), "Images");
        assert_eq!(filter_name(DialogKind::Import, true), "备份文件");
        assert_eq!(filter_name(DialogKind::Import, false), "Backup");
        assert_eq!(filter_name(DialogKind::ExportJson, true), "JSON");
        assert_eq!(filter_name(DialogKind::ExportJson, false), "JSON");
        assert_eq!(filter_name(DialogKind::ExportTxt, true), "TXT");
        assert_eq!(filter_name(DialogKind::ExportTxt, false), "TXT");

        assert_eq!(dialog_title(DialogKind::Image, true), "选择图片");
        assert_eq!(dialog_title(DialogKind::Image, false), "Select Image");
        assert_eq!(dialog_title(DialogKind::Import, true), "导入文件");
        assert_eq!(dialog_title(DialogKind::Import, false), "Import File");
        assert_eq!(dialog_title(DialogKind::ExportJson, true), "导出 JSON");
        assert_eq!(dialog_title(DialogKind::ExportJson, false), "Export JSON");
        assert_eq!(dialog_title(DialogKind::ExportTxt, true), "导出 TXT");
        assert_eq!(dialog_title(DialogKind::ExportTxt, false), "Export TXT");
    }

    #[test]
    fn save_kinds_use_expected_default_names_and_extensions() {
        assert_eq!(
            default_file_name(DialogKind::ExportJson),
            Some("keyden_vault.json")
        );
        assert_eq!(
            default_file_name(DialogKind::ExportTxt),
            Some("keyden_backup.txt")
        );
        assert_eq!(default_file_name(DialogKind::Image), None);
        assert_eq!(default_file_name(DialogKind::Import), None);

        assert_eq!(default_extension(DialogKind::ExportJson), Some("json"));
        assert_eq!(default_extension(DialogKind::ExportTxt), Some("txt"));
        assert_eq!(default_extension(DialogKind::Image), None);
        assert_eq!(default_extension(DialogKind::Import), None);

        assert!(is_save(DialogKind::ExportJson));
        assert!(is_save(DialogKind::ExportTxt));
        assert!(!is_save(DialogKind::Image));
        assert!(!is_save(DialogKind::Import));
    }

    #[test]
    fn dialog_options_enforce_single_local_and_existence_or_overwrite() {
        let current = FOS_ALLOWMULTISELECT | FILEOPENDIALOGOPTIONS(0x40_0000);

        for kind in [DialogKind::Image, DialogKind::Import] {
            let options = dialog_options(kind, current);
            assert!(!options.contains(FOS_ALLOWMULTISELECT));
            assert!(options.contains(FOS_FORCEFILESYSTEM));
            assert!(options.contains(FOS_PATHMUSTEXIST));
            assert!(options.contains(FOS_FILEMUSTEXIST));
            assert!(!options.contains(FOS_OVERWRITEPROMPT));
            // 保留与约束无关的既有选项
            assert!(options.contains(FILEOPENDIALOGOPTIONS(0x40_0000)));
        }

        for kind in [DialogKind::ExportJson, DialogKind::ExportTxt] {
            let options = dialog_options(kind, current);
            assert!(!options.contains(FOS_ALLOWMULTISELECT));
            assert!(options.contains(FOS_FORCEFILESYSTEM));
            assert!(options.contains(FOS_PATHMUSTEXIST));
            assert!(options.contains(FOS_OVERWRITEPROMPT));
            assert!(!options.contains(FOS_FILEMUSTEXIST));
            // 保留与约束无关的既有选项
            assert!(options.contains(FILEOPENDIALOGOPTIONS(0x40_0000)));
        }
    }

    #[test]
    fn cancel_hresult_is_recognized_and_other_errors_are_not() {
        let cancelled = HRESULT::from_win32(ERROR_CANCELLED.0);
        assert!(is_cancelled(cancelled));
        assert!(!is_cancelled(S_OK));
        assert!(!is_cancelled(HRESULT::from_win32(5)));
        assert!(!is_cancelled(HRESULT(0x8000_4005u32 as i32)));

        assert_eq!(classify_show_result(Ok(())), Ok(true));
        assert_eq!(
            classify_show_result(Err(windows::core::Error::from_hresult(cancelled))),
            Ok(false)
        );
        assert_eq!(
            classify_show_result(Err(windows::core::Error::from_hresult(
                HRESULT::from_win32(5)
            ))),
            Err(ERR_DIALOG_SHOW)
        );
    }

    #[test]
    fn error_codes_are_fixed_ascii_without_paths() {
        for code in [
            ERR_INVALID_OWNER,
            ERR_THREAD_SPAWN,
            ERR_THREAD_JOIN,
            ERR_COM_INIT,
            ERR_DIALOG_CREATE,
            ERR_DIALOG_SETUP,
            ERR_DIALOG_OPTIONS,
            ERR_DIALOG_SHOW,
            ERR_DIALOG_RESULT,
            ERR_DIALOG_PATH,
        ] {
            assert!(!code.is_empty());
            assert!(code
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_'));
        }
    }
}
