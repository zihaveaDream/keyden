//! 面板固定消息。账户标题和服务商原文不经过翻译表。
use super::*;

/// 将面板固定消息映射为中文或英文；未知条目保持原文。
pub(super) fn localize_text(text: &'static str, zh: bool) -> &'static str {
    if zh {
        return text;
    }
    match text {
        MSG_COPIED => "Copied",
        MSG_COPY_FAILED => "Copy failed. Retry.",
        MSG_ACCOUNT_CHANGED => "Account changed. Select again.",
        "已保存，清除搜索后查看" => "Saved. Clear search to view.",
        "已添加，清除搜索后查看" => "Added. Clear search to view.",
        "已复制，即将刷新" => "Copied. Refreshing soon.",
        "验证码已刷新，请重新复制" => "Code refreshed. Copy again.",
        "新码已就绪，确认复制" => "New code. Copy now",
        "↑↓ 选择　Enter 复制" => "↑↓ Select   Enter Copy",
        MSG_DUPLICATE => "Duplicate secret",
        MSG_STALE => "Vault changed. Try again.",
        MSG_SAVE_FAILED => "Could not save. Try again.",
        MSG_SAVED => "Saved",
        MSG_UPDATED => "Updated",
        CONFIRM_DELETE_TITLE => "Delete account",
        CONFIRM_DELETE_OK => "Delete",
        CONFIRM_DELETE_CANCEL => "Cancel",
        MSG_QR_SAVED => "QR code saved",
        MSG_QR_FAILED => "Could not save QR code",
        MSG_QR_REVEAL_FAILED => "QR saved. Could not reveal file.",
        MSG_POSITION_LOAD_FAILED => {
            "Saved window position is unavailable. Using the default position; the original file was kept."
        }
        MSG_POSITION_SAVE_FAILED => {
            "Could not save the window position. You can still move the window for this session."
        }
        MSG_POSITION_RESET_FAILED => "Could not reset the window position. Try again.",
        MSG_POSITION_RESET_DONE => "Default window position restored.",
        MSG_WINDOW_OPERATION_FAILED => "Window operation failed; recovered state was kept.",
        MSG_PIN_FAILED => "Could not change keep-on-top state.",
        MSG_EVENT_OVERFLOW => "Too many window events; some were coalesced.",
        MSG_EVENT_CHANNEL_CLOSED => "Window events stopped; tray controls remain available.",
        "未新增账户" => "No new accounts",
        "还没有账户" => "No accounts yet",
        "添加账户后将显示在这里" => "Add an account to see it here.",
        "添加账户" => "Add account",
        "没有匹配的账户" => "No matching accounts",
        "请尝试其他关键词" => "Try another search.",
        "清除搜索" => "Clear search",
        "窗口置顶" => "Keep window on top",
        "取消窗口置顶" => "Stop keeping window on top",
        "分组管理" => "Group options",
        "设置" => "Settings",
        _ => text,
    }
}

impl Panel {
    pub(super) fn localize(&self, text: &'static str) -> &'static str {
        localize_text(text, self.zh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_messages_are_localized_in_both_languages() {
        for zh_text in [
            MSG_COPIED,
            MSG_COPY_FAILED,
            MSG_ACCOUNT_CHANGED,
            "已保存，清除搜索后查看",
            "已添加，清除搜索后查看",
            "已复制，即将刷新",
            "验证码已刷新，请重新复制",
            "新码已就绪，确认复制",
            "↑↓ 选择　Enter 复制",
            MSG_DUPLICATE,
            MSG_STALE,
            MSG_SAVE_FAILED,
            MSG_SAVED,
            MSG_UPDATED,
            CONFIRM_DELETE_TITLE,
            CONFIRM_DELETE_OK,
            CONFIRM_DELETE_CANCEL,
            MSG_QR_SAVED,
            MSG_QR_FAILED,
            MSG_QR_REVEAL_FAILED,
            MSG_POSITION_LOAD_FAILED,
            MSG_POSITION_SAVE_FAILED,
            MSG_POSITION_RESET_FAILED,
            MSG_POSITION_RESET_DONE,
            MSG_WINDOW_OPERATION_FAILED,
            MSG_PIN_FAILED,
            MSG_EVENT_OVERFLOW,
            MSG_EVENT_CHANNEL_CLOSED,
            "还没有账户",
            "添加账户后将显示在这里",
            "添加账户",
            "没有匹配的账户",
            "请尝试其他关键词",
            "清除搜索",
            "窗口置顶",
            "取消窗口置顶",
            "分组管理",
            "设置",
        ] {
            assert_eq!(localize_text(zh_text, true), zh_text);
            let en = localize_text(zh_text, false);
            assert_ne!(en, zh_text, "missing English text for {zh_text}");
            assert!(!en.is_empty());
        }
        assert_eq!(localize_text("账户原文", false), "账户原文");
        assert_eq!(localize_text("账户原文", true), "账户原文");
    }
}
