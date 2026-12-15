//! 主窗口位置、尺寸与最大化状态的持久化与多屏安全恢复（issue #909）。
//!
//! ── 设计要点 ────────────────────────────────────────────────────
//! 1. **首次启动保持默认体验**：未保存过窗口状态时，仍按默认尺寸
//!    （1060×800）居中并最大化打开，不破坏新用户首屏体验。
//! 2. **区分「正常态矩形」与「最大化状态」**：
//!    最大化状态下仅更新 `maximized = true`，不覆盖上次正常态的
//!    `(x, y, width, height)`；最小化或隐藏时直接忽略采样，避免
//!    Windows 最小化的 `-32000` 坐标或 `0×0` 尺寸污染记录。
//! 3. **延迟最大化避免隐藏窗提前弹出**：
//!    Windows 上对隐藏窗口直接调用 `window.maximize()` 会触发
//!    `ShowWindow(SW_MAXIMIZE)` 导致开机自启弹窗或首屏闪白。
//!    当需要同时保留自定义还原位置与最大化状态时，建窗后先设置
//!    正常位置与尺寸，标记 `pending_maximize`，待真正展示窗口时
//!    （此时已临时禁用 DWM 过渡动画）再执行最大化。
//! 4. **多显示器与越界保护**：
//!    恢复前校验目标矩形是否至少有足够可见区域落在当前任意可用
//!    显示器的工作区内，并保证尺寸不小于最小尺寸（820×600）；
//!    副屏断开导致完全越界时自动回退到主屏居中并保留合理尺寸。
//! 5. **防抖落盘 + 关键时机同步刷盘**：
//!    窗口拖动/缩放仅更新内存并通过 500ms 防抖异步落盘；在隐藏、
//!    关闭、销毁重建及应用退出前同步采样并刷盘，不丢状态也不高频写盘。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, Position, Size, WebviewWindow};

use crate::state::AppState;
use crate::{MAIN_WINDOW_LABEL, WIN_MIN_HEIGHT, WIN_MIN_WIDTH};

const STATE_FILENAME: &str = "main-window-state.json";
const DEBOUNCE_DELAY: Duration = Duration::from_millis(500);
const MIN_RECORDED_DIMENSION: u32 = 200;
const MINIMIZED_COORD_THRESHOLD: i32 = -30_000;

/// 最近一次正常（非最大化、非最小化）状态下的窗口物理坐标与尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// 持久化到磁盘的主窗口几何状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindowState {
    /// 最近一次正常态的位置与尺寸；若自首次启动以来始终最大化则为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<NormalBounds>,
    /// 退出或隐藏前是否处于最大化状态。
    pub maximized: bool,
}

/// 可用显示器的工作区信息（物理像素坐标系），用于越界校验与单测。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MonitorWorkArea {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

/// 创建主窗口时要执行的定位与尺寸方案。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum WindowPlacementPlan {
    /// 使用默认尺寸（1060×800）居中显示。
    DefaultCentered { maximized: bool },
    /// 恢复到校验后的精确物理坐标与尺寸。
    ExactPhysical {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        logical_width: f64,
        logical_height: f64,
        maximized: bool,
    },
    /// 上次位置已越界（如副屏断开），保留合理尺寸并回退到主屏居中。
    FallbackCentered {
        logical_width: f64,
        logical_height: f64,
        maximized: bool,
    },
}

#[derive(Default)]
struct TrackerInner {
    loaded: bool,
    state: Option<SavedWindowState>,
    dirty: bool,
    revision: u64,
}

/// 进程内主窗口几何状态追踪器，挂在 `AppState.window` 上。
#[derive(Default)]
pub struct WindowGeometryTracker {
    inner: Mutex<TrackerInner>,
}

impl WindowGeometryTracker {
    fn ensure_loaded_state(&self) -> Option<SavedWindowState> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.loaded {
            guard.state = load_from_path(&state_file_path());
            guard.loaded = true;
        }
        guard.state.clone()
    }

    /// 用一次新的窗口采样更新内存状态；若发生变更则返回最新防抖代际号。
    fn update_sample(&self, sample: WindowSample) -> Option<u64> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.loaded {
            guard.state = load_from_path(&state_file_path());
            guard.loaded = true;
        }

        let next = match sample {
            WindowSample::Maximized => SavedWindowState {
                normal: guard.state.as_ref().and_then(|s| s.normal),
                maximized: true,
            },
            WindowSample::Normal(bounds) => SavedWindowState {
                normal: Some(bounds),
                maximized: false,
            },
        };

        if guard.state.as_ref() == Some(&next) {
            return None;
        }

        guard.state = Some(next);
        guard.dirty = true;
        guard.revision = guard.revision.wrapping_add(1);
        Some(guard.revision)
    }

    /// 若防抖代际号仍匹配且有未落盘数据，则取出快照准备落盘。
    fn take_if_revision(&self, expected_revision: u64) -> Option<(u64, SavedWindowState)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.dirty || guard.revision != expected_revision {
            return None;
        }
        guard.state.clone().map(|state| (guard.revision, state))
    }

    /// 取出当前未落盘的快照（供同步刷盘使用）。
    fn take_dirty_snapshot(&self) -> Option<(u64, SavedWindowState)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.dirty {
            return None;
        }
        guard.state.clone().map(|state| (guard.revision, state))
    }

    /// 落盘成功后清理脏标记（若写入期间没有新的变更）。
    fn mark_flushed(&self, flushed_revision: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.revision == flushed_revision {
            guard.dirty = false;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowSample {
    Maximized,
    Normal(NormalBounds),
}

fn state_file_path() -> PathBuf {
    crate::gateway::config_dir().join(STATE_FILENAME)
}

fn load_from_path(path: &Path) -> Option<SavedWindowState> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<SavedWindowState>(&text).ok()
}

fn write_to_path(path: &Path, state: &SavedWindowState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state)
        .map_err(|error| format!("序列化窗口状态失败: {error}"))?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp_path = path.with_extension("json.tmp");
    if std::fs::write(&tmp_path, text.as_bytes()).is_ok() {
        if std::fs::rename(&tmp_path, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp_path);
    }
    std::fs::write(path, text.as_bytes()).map_err(|error| format!("写入窗口状态失败: {error}"))
}

fn is_valid_normal_bounds(bounds: NormalBounds) -> bool {
    bounds.width >= MIN_RECORDED_DIMENSION
        && bounds.height >= MIN_RECORDED_DIMENSION
        && bounds.x > MINIMIZED_COORD_THRESHOLD
        && bounds.y > MINIMIZED_COORD_THRESHOLD
}

fn sample_window(window: &WebviewWindow) -> Option<WindowSample> {
    if !window.is_visible().unwrap_or(false) {
        return None;
    }
    if window.is_minimized().unwrap_or(false) {
        return None;
    }
    if window.is_maximized().unwrap_or(false) {
        return Some(WindowSample::Maximized);
    }

    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    let bounds = NormalBounds {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
    };
    is_valid_normal_bounds(bounds).then_some(WindowSample::Normal(bounds))
}

fn collect_monitors(app: &AppHandle) -> Vec<MonitorWorkArea> {
    let primary = app.primary_monitor().ok().flatten();
    let Ok(monitors) = app.available_monitors() else {
        return Vec::new();
    };
    monitors
        .into_iter()
        .map(|monitor| {
            let work_area = monitor.work_area();
            let is_primary = primary.as_ref().is_some_and(|p| {
                p.position() == monitor.position() && p.size() == monitor.size()
            });
            MonitorWorkArea {
                x: work_area.position.x,
                y: work_area.position.y,
                width: work_area.size.width,
                height: work_area.size.height,
                scale_factor: monitor.scale_factor(),
                is_primary,
            }
        })
        .collect()
}

fn safe_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// 根据已保存状态与当前显示器工作区计算安全的窗口定位方案。
pub(crate) fn plan_placement(
    saved: Option<&SavedWindowState>,
    monitors: &[MonitorWorkArea],
) -> WindowPlacementPlan {
    let Some(saved) = saved else {
        // 首次启动：保持默认 1060×800 居中且最大化
        return WindowPlacementPlan::DefaultCentered { maximized: true };
    };

    let Some(bounds) = saved.normal else {
        return WindowPlacementPlan::DefaultCentered {
            maximized: saved.maximized,
        };
    };

    if !is_valid_normal_bounds(bounds) {
        return WindowPlacementPlan::DefaultCentered {
            maximized: saved.maximized,
        };
    }

    if monitors.is_empty() {
        return WindowPlacementPlan::FallbackCentered {
            logical_width: (bounds.width as f64).max(WIN_MIN_WIDTH),
            logical_height: (bounds.height as f64).max(WIN_MIN_HEIGHT),
            maximized: saved.maximized,
        };
    }

    let win_left = bounds.x as i64;
    let win_top = bounds.y as i64;
    let win_right = win_left + bounds.width as i64;
    let win_bottom = win_top + bounds.height as i64;

    let mut best_match: Option<(i64, MonitorWorkArea)> = None;
    for &mon in monitors {
        let scale = safe_scale(mon.scale_factor);
        let mon_left = mon.x as i64;
        let mon_top = mon.y as i64;
        let mon_right = mon_left + mon.width as i64;
        let mon_bottom = mon_top + mon.height as i64;

        let inter_w = (win_right.min(mon_right) - win_left.max(mon_left)).max(0);
        let inter_h = (win_bottom.min(mon_bottom) - win_top.max(mon_top)).max(0);
        let min_visible_w = ((120.0 * scale).round() as i64).min(bounds.width as i64);
        let min_visible_h = ((60.0 * scale).round() as i64).min(bounds.height as i64);

        // 要求窗口在当前显示器工作区内至少有足够可见面积，且标题栏未掉到屏幕底部之外
        let top_below_bottom_limit = mon_bottom - (40.0 * scale).round() as i64;
        if inter_w >= min_visible_w && inter_h >= min_visible_h && win_top < top_below_bottom_limit {
            let area = inter_w.saturating_mul(inter_h);
            if best_match.is_none_or(|(best_area, _)| area > best_area) {
                best_match = Some((area, mon));
            }
        }
    }

    if let Some((_, mon)) = best_match {
        let scale = safe_scale(mon.scale_factor);
        let min_w = (WIN_MIN_WIDTH * scale).round() as u32;
        let min_h = (WIN_MIN_HEIGHT * scale).round() as u32;

        let mut width = bounds.width.max(min_w);
        if mon.width >= min_w {
            width = width.min(mon.width);
        }
        let mut height = bounds.height.max(min_h);
        if mon.height >= min_h {
            height = height.min(mon.height);
        }

        // 避免标题栏被顶出显示器工作区上沿导致无法拖动
        let x = bounds.x;
        let y = bounds.y.max(mon.y);

        return WindowPlacementPlan::ExactPhysical {
            x,
            y,
            width,
            height,
            logical_width: (width as f64 / scale).max(WIN_MIN_WIDTH),
            logical_height: (height as f64 / scale).max(WIN_MIN_HEIGHT),
            maximized: saved.maximized,
        };
    }

    // 副屏断开或坐标越界：保留合理宽高并回退到主屏居中
    let primary = monitors
        .iter()
        .copied()
        .find(|m| m.is_primary)
        .unwrap_or(monitors[0]);
    let scale = safe_scale(primary.scale_factor);
    let max_logical_w = (primary.width as f64 / scale).max(WIN_MIN_WIDTH);
    let max_logical_h = (primary.height as f64 / scale).max(WIN_MIN_HEIGHT);

    WindowPlacementPlan::FallbackCentered {
        logical_width: (bounds.width as f64 / scale).clamp(WIN_MIN_WIDTH, max_logical_w),
        logical_height: (bounds.height as f64 / scale).clamp(WIN_MIN_HEIGHT, max_logical_h),
        maximized: saved.maximized,
    }
}

/// 为即将创建的主窗口计算定位方案。
pub(crate) fn plan_for_app(app: &AppHandle) -> WindowPlacementPlan {
    let saved = app.state::<AppState>().window.geometry.ensure_loaded_state();
    let monitors = collect_monitors(app);
    plan_placement(saved.as_ref(), &monitors)
}

/// 建窗完成后（仍处于隐藏态）应用精确物理坐标与尺寸，并记录延迟最大化标记。
pub(crate) fn apply_after_build(
    app: &AppHandle,
    window: &WebviewWindow,
    plan: WindowPlacementPlan,
) {
    match plan {
        WindowPlacementPlan::ExactPhysical {
            x,
            y,
            width,
            height,
            maximized,
            ..
        } => {
            let _ = window.set_position(Position::Physical(PhysicalPosition::new(x, y)));
            let _ = window.set_size(Size::Physical(PhysicalSize::new(width, height)));
            app.state::<AppState>().window.set_pending_maximize(maximized);
        }
        WindowPlacementPlan::DefaultCentered { .. }
        | WindowPlacementPlan::FallbackCentered { .. } => {
            app.state::<AppState>().window.set_pending_maximize(false);
        }
    }
}

/// 在主窗口收到 `Moved` / `Resized` 事件时记录最新状态，并防抖异步落盘。
pub(crate) fn record_from_window(app: &AppHandle, window: &WebviewWindow) {
    let app_state = app.state::<AppState>();
    if app_state.window.is_pending_maximize() {
        return;
    }
    let Some(sample) = sample_window(window) else {
        return;
    };
    let Some(revision) = app_state.window.geometry.update_sample(sample) else {
        return;
    };

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(DEBOUNCE_DELAY).await;
        let snapshot = app_handle
            .state::<AppState>()
            .window
            .geometry
            .take_if_revision(revision);
        if let Some((rev, saved)) = snapshot {
            if write_to_path(&state_file_path(), &saved).is_ok() {
                app_handle
                    .state::<AppState>()
                    .window
                    .geometry
                    .mark_flushed(rev);
            }
        }
    });
}

/// 隐藏、关闭、重建或退出前：立即采样当前主窗口（若仍存活）并同步落盘。
pub(crate) fn capture_and_flush(app: &AppHandle) {
    let app_state = app.state::<AppState>();
    if !app_state.window.is_pending_maximize() {
        if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            if let Some(sample) = sample_window(&window) {
                let _ = app_state.window.geometry.update_sample(sample);
            }
        }
    }
    flush_only(app);
}

/// 仅同步刷盘已有的内存脏数据（用于主窗口已销毁后的退出兜底）。
pub(crate) fn flush_only(app: &AppHandle) {
    let tracker = &app.state::<AppState>().window.geometry;
    let Some((rev, saved)) = tracker.take_dirty_snapshot() else {
        return;
    };
    if write_to_path(&state_file_path(), &saved).is_ok() {
        tracker.mark_flushed(rev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary_1080p() -> MonitorWorkArea {
        MonitorWorkArea {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.0,
            is_primary: true,
        }
    }

    fn secondary_right_150() -> MonitorWorkArea {
        MonitorWorkArea {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1400,
            scale_factor: 1.5,
            is_primary: false,
        }
    }

    #[test]
    fn first_launch_uses_default_maximized() {
        let plan = plan_placement(None, &[primary_1080p()]);
        assert_eq!(plan, WindowPlacementPlan::DefaultCentered { maximized: true });
    }

    #[test]
    fn normal_state_restores_exact_physical_bounds() {
        let saved = SavedWindowState {
            normal: Some(NormalBounds {
                x: 200,
                y: 120,
                width: 1180,
                height: 760,
            }),
            maximized: false,
        };
        let plan = plan_placement(Some(&saved), &[primary_1080p()]);
        assert_eq!(
            plan,
            WindowPlacementPlan::ExactPhysical {
                x: 200,
                y: 120,
                width: 1180,
                height: 760,
                logical_width: 1180.0,
                logical_height: 760.0,
                maximized: false,
            }
        );
    }

    #[test]
    fn maximized_with_normal_bounds_preserves_restore_rect() {
        let saved = SavedWindowState {
            normal: Some(NormalBounds {
                x: 2100,
                y: 100,
                width: 1500,
                height: 1050,
            }),
            maximized: true,
        };
        let plan = plan_placement(Some(&saved), &[primary_1080p(), secondary_right_150()]);
        assert_eq!(
            plan,
            WindowPlacementPlan::ExactPhysical {
                x: 2100,
                y: 100,
                width: 1500,
                height: 1050,
                logical_width: 1000.0,
                logical_height: 700.0,
                maximized: true,
            }
        );
    }

    #[test]
    fn maximized_without_normal_bounds_uses_default_centered() {
        let saved = SavedWindowState {
            normal: None,
            maximized: true,
        };
        let plan = plan_placement(Some(&saved), &[primary_1080p()]);
        assert_eq!(plan, WindowPlacementPlan::DefaultCentered { maximized: true });
    }

    #[test]
    fn disconnected_secondary_monitor_falls_back_to_primary_centered() {
        let saved = SavedWindowState {
            normal: Some(NormalBounds {
                x: 2200,
                y: 120,
                width: 1200,
                height: 800,
            }),
            maximized: false,
        };
        // 副屏已断开，只剩主屏
        let plan = plan_placement(Some(&saved), &[primary_1080p()]);
        assert_eq!(
            plan,
            WindowPlacementPlan::FallbackCentered {
                logical_width: 1200.0,
                logical_height: 800.0,
                maximized: false,
            }
        );
    }

    #[test]
    fn too_small_saved_size_is_clamped_to_min_size() {
        let saved = SavedWindowState {
            normal: Some(NormalBounds {
                x: 100,
                y: 80,
                width: 500,
                height: 400,
            }),
            maximized: false,
        };
        let plan = plan_placement(Some(&saved), &[primary_1080p()]);
        assert_eq!(
            plan,
            WindowPlacementPlan::ExactPhysical {
                x: 100,
                y: 80,
                width: 820,
                height: 600,
                logical_width: 820.0,
                logical_height: 600.0,
                maximized: false,
            }
        );
    }

    #[test]
    fn titlebar_above_top_edge_is_clamped_into_work_area() {
        let saved = SavedWindowState {
            normal: Some(NormalBounds {
                x: 100,
                y: -40,
                width: 1060,
                height: 800,
            }),
            maximized: false,
        };
        let plan = plan_placement(Some(&saved), &[primary_1080p()]);
        assert_eq!(
            plan,
            WindowPlacementPlan::ExactPhysical {
                x: 100,
                y: 0,
                width: 1060,
                height: 800,
                logical_width: 1060.0,
                logical_height: 800.0,
                maximized: false,
            }
        );
    }

    #[test]
    fn minimized_or_invalid_bounds_are_rejected() {
        assert!(!is_valid_normal_bounds(NormalBounds {
            x: -32000,
            y: -32000,
            width: 1060,
            height: 800,
        }));
        assert!(!is_valid_normal_bounds(NormalBounds {
            x: 100,
            y: 100,
            width: 0,
            height: 0,
        }));
    }

    #[test]
    fn tracker_preserves_normal_bounds_when_maximized() {
        let tracker = WindowGeometryTracker::default();
        {
            let mut guard = tracker.inner.lock().unwrap();
            guard.loaded = true;
        }
        let normal = NormalBounds {
            x: 150,
            y: 90,
            width: 1200,
            height: 820,
        };
        assert!(tracker.update_sample(WindowSample::Normal(normal)).is_some());
        assert!(tracker.update_sample(WindowSample::Maximized).is_some());

        let (_, snapshot) = tracker.take_dirty_snapshot().expect("should be dirty");
        assert_eq!(
            snapshot,
            SavedWindowState {
                normal: Some(normal),
                maximized: true,
            }
        );
    }

    #[test]
    fn roundtrip_json_persistence() {
        let dir = std::env::temp_dir().join(format!(
            "agent2api-window-state-test-{}",
            std::process::id()
        ));
        let path = dir.join(STATE_FILENAME);
        let saved = SavedWindowState {
            normal: Some(NormalBounds {
                x: 320,
                y: 140,
                width: 1120,
                height: 780,
            }),
            maximized: true,
        };
        write_to_path(&path, &saved).expect("write should succeed");
        let loaded = load_from_path(&path).expect("load should succeed");
        assert_eq!(loaded, saved);
        let _ = std::fs::remove_dir_all(&dir);
    }
}