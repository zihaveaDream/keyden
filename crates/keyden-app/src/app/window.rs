//! 应用层窗口协调适配：集中处理显示器、两套停靠边与显隐同步决策。
//!
//! 本模块只做纯几何、映射与状态判定，不调用任何 Win32 API；实际窗口操作
//! 始终经 `platform::windows::panel::PanelWindow` 与位置算法完成。

use crate::platform::windows::panel::{
    DockEdge as NativeDockEdge, DockTarget, MonitorInfo, ShowActivation, Visibility,
};
use crate::platform::windows::placement::{
    self, monitor_at_point, place_default, restore_position, MonitorWorkArea, Point, Rect,
};
use crate::services::preferences::{DockEdge as PreferenceDockEdge, WindowPositionRecord};

/// 原生显示器信息转换为位置算法的显示器工作区输入。
pub(crate) fn monitor_to_work_area(monitor: &MonitorInfo) -> MonitorWorkArea {
    MonitorWorkArea {
        device_id: monitor.id.as_str().to_owned(),
        work: monitor.work,
        dpi: monitor.dpi,
        primary: monitor.primary,
    }
}

/// 批量转换显示器列表，保持枚举顺序与索引对应。
pub(crate) fn monitors_to_work_areas(monitors: &[MonitorInfo]) -> Vec<MonitorWorkArea> {
    monitors.iter().map(monitor_to_work_area).collect()
}

/// 原生停靠边转换为私有位置记录的停靠边。
pub(crate) fn dock_edge_to_preferences(edge: NativeDockEdge) -> PreferenceDockEdge {
    edge.into()
}

/// 私有位置记录的停靠边转换为原生停靠边。
pub(crate) fn dock_edge_to_native(edge: PreferenceDockEdge) -> NativeDockEdge {
    edge.into()
}

/// 用集中映射得到平台停靠目标，避免调用方各自转换设备标识与停靠边。
pub(crate) fn dock_target(
    edge: PreferenceDockEdge,
    outer: Rect,
    monitor: &MonitorInfo,
) -> DockTarget {
    DockTarget {
        edge: dock_edge_to_native(edge),
        outer,
        monitor: monitor.clone(),
    }
}

/// 默认定位结果：选中的显示器索引、显示器信息与算法给出的客户区期望外框。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DefaultTarget {
    pub monitor_index: usize,
    pub monitor: MonitorInfo,
    pub rect: Rect,
}

/// 默认定位：按托盘图标、触发点、主屏优先级选择显示器，并保持既有定位算法。
pub(crate) fn default_target(
    monitors: &[MonitorInfo],
    icon: Option<Rect>,
    trigger: Option<Point>,
    logical: (u32, u32),
) -> Option<DefaultTarget> {
    let works = monitors_to_work_areas(monitors);
    let placement = place_default(&works, icon, trigger, logical)?;
    let monitor = monitors.get(placement.monitor_index)?.clone();
    Some(DefaultTarget {
        monitor_index: placement.monitor_index,
        monitor,
        rect: placement.rect,
    })
}

/// 先只判定私有记录应恢复到哪块显示器，不依赖外框像素尺寸。
///
/// 返回显示器索引与是否因原屏断开而临时回退；用于在目标屏 DPI 下测量
/// 真实外框尺寸后再进行最终恢复。
pub(crate) fn saved_monitor_index(
    monitors: &[MonitorInfo],
    record: &WindowPositionRecord,
    icon: Option<Rect>,
    trigger: Option<Point>,
) -> Option<(usize, bool)> {
    let works = monitors_to_work_areas(monitors);
    let restored = restore_position(&works, record, icon, trigger, (1, 1))?;
    Some((restored.monitor_index, restored.used_fallback))
}

/// 按目标显示器 DPI 与真实外框尺寸恢复私有位置记录。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SavedTarget {
    pub monitor_index: usize,
    pub monitor: MonitorInfo,
    pub outer: Rect,
    pub used_fallback: bool,
    pub dock: Option<PreferenceDockEdge>,
}

pub(crate) fn saved_target(
    monitors: &[MonitorInfo],
    record: &WindowPositionRecord,
    icon: Option<Rect>,
    trigger: Option<Point>,
    outer_size: (u32, u32),
) -> Option<SavedTarget> {
    let works = monitors_to_work_areas(monitors);
    let restored = restore_position(&works, record, icon, trigger, outer_size)?;
    let monitor = monitors.get(restored.monitor_index)?.clone();
    Some(SavedTarget {
        monitor_index: restored.monitor_index,
        monitor,
        outer: restored.rect,
        used_fallback: restored.used_fallback,
        dock: record.dock,
    })
}

/// 用户拖动落点结果：按指针所在目标屏执行停靠判定与位置记录捕获。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReleaseTarget {
    pub monitor_index: usize,
    pub monitor: MonitorInfo,
    pub work_area: MonitorWorkArea,
    pub dock: Option<PreferenceDockEdge>,
    pub outer: Rect,
    pub record: Option<WindowPositionRecord>,
}

/// 以指针目标屏为准解析拖动松手结果。
///
/// 指针查询失败时才回退到事件显示器或主屏；松手前不限制窗口跨屏穿越。
pub(crate) fn resolve_release(
    monitors: &[MonitorInfo],
    pointer: Option<(i32, i32)>,
    outer: Rect,
    current_dock: Option<PreferenceDockEdge>,
    fallback_monitor: Option<&str>,
) -> Option<ReleaseTarget> {
    if monitors.is_empty() {
        return None;
    }
    let works = monitors_to_work_areas(monitors);
    let pointer_index = pointer.and_then(|(x, y)| monitor_at_point(&works, Point { x, y }));
    let fallback_index = fallback_monitor.and_then(|id| {
        monitors
            .iter()
            .position(|monitor| monitor.id.as_str().eq_ignore_ascii_case(id))
    });
    let primary_index = monitors.iter().position(|monitor| monitor.primary);
    let monitor_index = pointer_index
        .or(fallback_index)
        .or(primary_index)
        .unwrap_or(0);
    let monitor = monitors.get(monitor_index)?.clone();
    let work_area = works.get(monitor_index)?.clone();
    let outcome = placement::resolve_drag(monitor.work, outer, current_dock, monitor.dpi)?;
    let record = placement::capture_position(&work_area, outcome.rect, outcome.dock);
    Some(ReleaseTarget {
        monitor_index,
        monitor,
        work_area,
        dock: outcome.dock,
        outer: outcome.rect,
        record,
    })
}

/// 按指定显示器的工作区捕获私有位置记录，统一显示器到工作区的映射。
pub(crate) fn capture_record(
    monitor: &MonitorInfo,
    outer: Rect,
    dock: Option<PreferenceDockEdge>,
) -> Option<WindowPositionRecord> {
    let work_area = monitor_to_work_area(monitor);
    placement::capture_position(&work_area, outer, dock)
}

/// 将程序调整后的外框限制在目标显示器可用工作区内。
pub(crate) fn clamp_for_monitor(monitor: &MonitorInfo, outer: Rect) -> Option<Rect> {
    placement::clamp_to_work(monitor.work, outer)
}

/// 将手动缩放后的真实客户区物理尺寸按目标显示器 DPI 换算为整数逻辑尺寸。
///
/// 结果四舍五入到最近逻辑像素并校验不低于当前字号最小尺寸；DPI 或尺寸非法、
/// 低于最小限制时返回 `None`，避免把程序漂移或非法缩放写成用户尺寸。
pub(crate) fn manual_logical_size(
    client_physical: (u32, u32),
    dpi: u32,
    minimum_logical: (u32, u32),
) -> Option<(u32, u32)> {
    if client_physical.0 == 0 || client_physical.1 == 0 || dpi == 0 {
        return None;
    }
    let to_logical = |pixels: u32| -> Option<u32> {
        let scaled = (u128::from(pixels) * 96 + u128::from(dpi) / 2) / u128::from(dpi);
        u32::try_from(scaled).ok()
    };
    let width = to_logical(client_physical.0)?;
    let height = to_logical(client_physical.1)?;
    if width < minimum_logical.0 || height < minimum_logical.1 {
        return None;
    }
    Some((width, height))
}

/// 点击或指针命中判定：右、下边界开区间，支持负坐标。
pub(crate) fn rect_contains(rect: Rect, point: Point) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

/// 面板内容显隐同步步骤：仅由实际原生显隐真相决定，不重复执行平台已完成的显隐。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentationStep {
    Show,
    Hide,
    Keep,
}

/// 计算面板内容是否需要随原生窗口状态同步。
///
/// 收起/展开动画进行期间窗口仍可见时保持内容绘制；只有原生窗口确实隐藏后
/// 才同步隐藏内容，避免动画中过早清空界面。事件乱序时以当前快照为准。
pub(crate) fn presentation_step(
    presented: bool,
    settled: Visibility,
    content_visible: bool,
) -> PresentationStep {
    if !presented {
        return if content_visible {
            PresentationStep::Hide
        } else {
            PresentationStep::Keep
        };
    }
    if settled == Visibility::Expanded {
        return if content_visible {
            PresentationStep::Keep
        } else {
            PresentationStep::Show
        };
    }
    // 收起动画尚未完成时原生窗口仍可见，保留当前内容绘制。
    PresentationStep::Keep
}

/// 显示事件是否应请求键盘焦点：只有显式激活展开才聚焦，边缘悬停不抢焦点。
pub(crate) fn show_requests_focus(activation: ShowActivation) -> bool {
    activation == ShowActivation::Activate
}

/// 新到的显示事件世代是否不旧于当前记录。
pub(crate) fn accept_show_generation(current: Option<u64>, incoming: u64) -> bool {
    current.is_none_or(|generation| incoming >= generation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::panel::MonitorId;

    fn monitor(id: &str, left: i32, dpi: u32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId(id.to_owned()),
            bounds: Rect {
                left,
                top: 0,
                right: left + 1920,
                bottom: 1080,
            },
            work: Rect {
                left,
                top: 0,
                right: left + 1920,
                bottom: 1040,
            },
            dpi,
            primary,
        }
    }

    fn monitors() -> Vec<MonitorInfo> {
        vec![
            monitor(r"\\.\DISPLAY1", 0, 96, true),
            monitor(r"\\.\DISPLAY2", -1920, 144, false),
        ]
    }

    fn rect(left: i32, top: i32, width: i32, height: i32) -> Rect {
        Rect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    #[test]
    fn 显示器与两种停靠边集中映射保持一致() {
        let list = monitors();
        let works = monitors_to_work_areas(&list);
        assert_eq!(works.len(), 2);
        assert_eq!(works[0].device_id, r"\\.\DISPLAY1");
        assert_eq!(works[1].work, list[1].work);
        assert_eq!(works[1].dpi, 144);
        assert!(works[0].primary);

        for (native, prefs) in [
            (NativeDockEdge::Top, PreferenceDockEdge::Top),
            (NativeDockEdge::Left, PreferenceDockEdge::Left),
            (NativeDockEdge::Right, PreferenceDockEdge::Right),
        ] {
            assert_eq!(dock_edge_to_preferences(native), prefs);
            assert_eq!(dock_edge_to_native(prefs), native);
        }
        let target = dock_target(
            PreferenceDockEdge::Left,
            rect(-1920, 100, 340, 560),
            &list[1],
        );
        assert_eq!(target.edge, NativeDockEdge::Left);
        assert_eq!(target.monitor.id, list[1].id);
        assert_eq!(target.outer, rect(-1920, 100, 340, 560));
    }

    #[test]
    fn 默认定位遵循托盘触发点与主屏优先次序() {
        let list = monitors();
        let icon_b = rect(-500, 980, 40, 40);
        let trigger_b = Point { x: -100, y: 500 };

        // 图标优先决定显示器。
        let target = default_target(&list, Some(icon_b), Some(trigger_b), (340, 560)).unwrap();
        assert_eq!(target.monitor_index, 1);
        assert_eq!(target.monitor.id, list[1].id);

        // 图标不可用时优先触发点所在显示器。
        let target = default_target(&list, None, Some(trigger_b), (340, 560)).unwrap();
        assert_eq!(target.monitor_index, 1);
        assert_eq!(
            target.rect,
            placement::place(list[1].work, None, (340, 560), 144).unwrap()
        );

        // 两者都缺失时回退主屏。
        let target = default_target(&list, None, None, (340, 560)).unwrap();
        assert_eq!(target.monitor_index, 0);
        assert!(default_target(&[], None, None, (340, 560)).is_none());
    }

    #[test]
    fn 无位置记录时默认目标随当前托盘图标重新选择() {
        let list = monitors();
        let icon_a = rect(900, 980, 40, 40);
        let icon_b = rect(-500, 980, 40, 40);
        let first = default_target(&list, Some(icon_a), None, (340, 560)).unwrap();
        assert_eq!(first.monitor_index, 0);
        let next = default_target(&list, Some(icon_b), None, (340, 560)).unwrap();
        assert_eq!(next.monitor_index, 1);
        assert_ne!(first.rect, next.rect);
    }

    #[test]
    fn 私有位置按设备与停靠边恢复且断屏回退不改写记录() {
        let list = monitors();
        let record = WindowPositionRecord {
            monitor: r"\\.\DISPLAY2".to_owned(),
            x: 0.25,
            y: 0.5,
            dock: Some(PreferenceDockEdge::Left),
        };
        let (index, fallback) = saved_monitor_index(&list, &record, None, None).unwrap();
        assert_eq!(index, 1);
        assert!(!fallback);
        let target = saved_target(&list, &record, None, None, (340, 560)).unwrap();
        assert_eq!(target.monitor_index, 1);
        assert_eq!(target.outer.left, list[1].work.left);
        assert_eq!(target.dock, Some(PreferenceDockEdge::Left));

        // 原屏断开：回退到托盘所在副屏，但保留原记录里的设备与停靠边。
        let gone = WindowPositionRecord {
            monitor: r"\\.\DISPLAY-GONE".to_owned(),
            ..record.clone()
        };
        let icon_b = rect(-400, 200, 40, 40);
        let target = saved_target(&list, &gone, Some(icon_b), None, (340, 560)).unwrap();
        assert_eq!(target.monitor_index, 1);
        assert!(target.used_fallback);
        assert_eq!(target.dock, Some(PreferenceDockEdge::Left));
        assert_eq!(gone.monitor, r"\\.\DISPLAY-GONE");
    }

    #[test]
    fn 拖动松手按指针目标屏吸附并捕获位置记录() {
        let list = monitors();
        // 指针在负坐标副屏，窗口贴近副屏左边缘 -> 吸附左边并按副屏捕获。
        let pointer_b = Some((-1900, 500));
        let outer = rect(-1920 + 8, 300, 340, 560);
        let release = resolve_release(&list, pointer_b, outer, None, None).unwrap();
        assert_eq!(release.monitor_index, 1);
        assert_eq!(release.dock, Some(PreferenceDockEdge::Left));
        assert_eq!(release.outer.left, list[1].work.left);
        let record = release.record.unwrap();
        assert_eq!(record.monitor, r"\\.\DISPLAY2");
        assert_eq!(record.dock, Some(PreferenceDockEdge::Left));

        // 已停靠左边拖离超过 16 逻辑像素（144 DPI 下 24px）解除吸附。
        let outer = rect(list[1].work.left + 30, 300, 340, 560);
        let release = resolve_release(
            &list,
            Some((-1000, 500)),
            outer,
            Some(PreferenceDockEdge::Left),
            None,
        )
        .unwrap();
        assert_eq!(release.dock, None);
        assert_eq!(release.outer, outer);

        // 底边只限位，不产生停靠边；捕获自由位置记录。
        let outer = rect(-1000, list[1].work.bottom - 100, 340, 560);
        let release = resolve_release(&list, Some((-1000, 1000)), outer, None, None).unwrap();
        assert_eq!(release.dock, None);
        assert_eq!(release.outer.bottom, list[1].work.bottom);
        assert_eq!(release.record.unwrap().dock, None);

        // 指针查询失败时回退事件显示器。
        let release = resolve_release(
            &list,
            None,
            rect(0 + 5, 300, 340, 560),
            None,
            Some(r"\\.\DISPLAY2"),
        )
        .unwrap();
        assert_eq!(release.monitor_index, 1);
        assert!(resolve_release(&[], Some((0, 0)), outer, None, None).is_none());
    }

    #[test]
    fn 程序调整外框限制在可用工作区() {
        let list = monitors();
        let clamped = clamp_for_monitor(&list[1], rect(-2200, -80, 340, 560)).unwrap();
        assert!(clamped.left >= list[1].work.left && clamped.top >= list[1].work.top);
        assert!(clamped.right <= list[1].work.right && clamped.bottom <= list[1].work.bottom);
        // 超过工作区尺寸时收缩到工作区。
        let huge = clamp_for_monitor(&list[0], rect(10, 10, 4000, 3000)).unwrap();
        assert_eq!(huge, list[0].work);
        // 越界右下仍保持窗口可操作。
        let clamped = clamp_for_monitor(&list[0], rect(1800, 900, 340, 560)).unwrap();
        assert_eq!(clamped.right, list[0].work.right);
        assert_eq!(clamped.bottom, list[0].work.bottom);
    }

    #[test]
    fn 显隐同步以实际窗口真相为准且不重复执行平台动作() {
        use PresentationStep::*;
        // 原生已隐藏：内容可见才同步隐藏；已隐藏则保持。
        assert_eq!(presentation_step(false, Visibility::Hidden, true), Hide);
        assert_eq!(presentation_step(false, Visibility::Hidden, false), Keep);
        assert_eq!(presentation_step(false, Visibility::Indicator, true), Hide);
        // 原生可见且目标展开：内容未显示才显示，已显示不重复重置缓存与焦点。
        assert_eq!(presentation_step(true, Visibility::Expanded, false), Show);
        assert_eq!(presentation_step(true, Visibility::Expanded, true), Keep);
        // 收起动画期间目标已是 Indicator，但窗口仍可见：保留内容绘制。
        assert_eq!(presentation_step(true, Visibility::Indicator, true), Keep);
        assert_eq!(presentation_step(true, Visibility::Indicator, false), Keep);
        // 乱序迟到事件不能改变当前真相：窗口隐藏时旧 Expansion 不会触发显示。
        assert_eq!(presentation_step(false, Visibility::Expanded, false), Keep);
        // 边缘悬停非激活展开不抢焦点，显式唤出与托盘展开聚焦。
        assert!(show_requests_focus(ShowActivation::Activate));
        assert!(!show_requests_focus(ShowActivation::NoActivate));
        // 迟到的旧世代显示事件不再接受。
        assert!(accept_show_generation(None, 1));
        assert!(accept_show_generation(Some(3), 3));
        assert!(accept_show_generation(Some(3), 4));
        assert!(!accept_show_generation(Some(4), 3));
    }

    #[test]
    fn 手动缩放按真实客户区与目标dpi换算整数逻辑尺寸() {
        assert_eq!(
            manual_logical_size((510, 840), 144, (340, 400)),
            Some((340, 560))
        );
        assert_eq!(
            manual_logical_size((512, 842), 144, (340, 400)),
            Some((341, 561))
        );
        // 150% DPI 下 841 物理像素仍按最近逻辑像素量化，重启后保持稳定整数记录。
        assert_eq!(
            manual_logical_size((512, 841), 144, (340, 400)),
            Some((341, 561))
        );
        assert_eq!(
            manual_logical_size((340, 560), 96, (340, 400)),
            Some((340, 560))
        );
        assert_eq!(
            manual_logical_size((510, 600), 144, (340, 400)),
            Some((340, 400))
        );
        // 低于最小尺寸、零尺寸或零 DPI 均视为非法手动缩放，不写入设置。
        assert_eq!(manual_logical_size((500, 800), 144, (340, 400)), None);
        assert_eq!(manual_logical_size((0, 840), 144, (340, 400)), None);
        assert_eq!(manual_logical_size((510, 840), 0, (340, 400)), None);
        assert_eq!(manual_logical_size((510, 598), 144, (340, 400)), None);
    }

    #[test]
    fn 重置后回到托盘默认定位且不保留停靠记忆() {
        let list = monitors();
        let icon_b = rect(-500, 980, 40, 40);
        let target = default_target(&list, Some(icon_b), None, (340, 560)).unwrap();
        assert_eq!(target.monitor_index, 1);
        assert_eq!(target.monitor.id, list[1].id);
        let record = capture_record(&target.monitor, target.rect, None).unwrap();
        assert_eq!(record.dock, None);
        assert_eq!(record.monitor, r"\\.\DISPLAY2");
        assert!(record.validate().is_ok());
    }

    #[test]
    fn 快速重开与迟到事件以当前快照为准() {
        use crate::platform::windows::panel::{PanelInput, PanelOutput, PanelStateMachine};

        let mut state = PanelStateMachine::new();
        let outer = rect(100, 100, 340, 560);
        state.input(0, PanelInput::SetTargetOuter { outer });
        let first = state.input(0, PanelInput::ExplicitShow { activated: true });
        assert!(first.iter().any(|output| matches!(
            output,
            PanelOutput::RequestShow {
                already_visible: false,
                activation: ShowActivation::Activate,
                ..
            }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        assert!(show_requests_focus(ShowActivation::Activate));

        // 重开已展开面板仍走激活语义，但内容层不重复执行显示重置。
        let again = state.input(20, PanelInput::ExplicitShow { activated: false });
        assert!(again.iter().any(|output| matches!(
            output,
            PanelOutput::RequestShow {
                already_visible: true,
                activation: ShowActivation::NoActivate,
                ..
            }
        )));
        assert!(!show_requests_focus(ShowActivation::NoActivate));
        assert_eq!(
            presentation_step(true, Visibility::Expanded, true),
            PresentationStep::Keep
        );

        // 快速收起后到达的旧显示事件不能重新显示主体；迟到隐藏也不清空已展开内容。
        let _ = state.input(
            30,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        assert_eq!(state.settled_visibility(), Visibility::Hidden);
        assert_eq!(
            presentation_step(false, Visibility::Hidden, false),
            PresentationStep::Keep
        );
        assert_eq!(
            presentation_step(true, Visibility::Expanded, true),
            PresentationStep::Keep
        );
        assert!(!accept_show_generation(Some(8), 7));
    }

    #[test]
    fn 负坐标命中判定使用半开区间() {
        let outer = rect(-1920, -1080, 340, 560);
        assert!(rect_contains(outer, Point { x: -1920, y: -1080 }));
        assert!(rect_contains(
            outer,
            Point {
                x: outer.right - 1,
                y: outer.bottom - 1
            }
        ));
        assert!(!rect_contains(
            outer,
            Point {
                x: outer.right,
                y: outer.top
            }
        ));
        assert!(!rect_contains(
            outer,
            Point {
                x: outer.left,
                y: outer.bottom
            }
        ));
    }
}
