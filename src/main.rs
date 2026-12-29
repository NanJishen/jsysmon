#![windows_subsystem = "windows"]

mod config;
mod metrics;
mod renderer;
mod sensors;
mod tray;

use config::{Config, UiScale, is_autostart_enabled, set_autostart};
use metrics::{MetricsCollector, format_speed, format_temp};
use renderer::{Renderer, physical_window_size};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use tray::{
    IDM_EXIT, IDM_INTERVAL_500, IDM_INTERVAL_1000, IDM_INTERVAL_2000, IDM_OPACITY_60,
    IDM_OPACITY_75, IDM_OPACITY_90, IDM_OPACITY_100, IDM_RESET_POS, IDM_SIZE_LARGE,
    IDM_SIZE_MEDIUM, IDM_SIZE_SMALL, IDM_TOGGLE_AUTOSTART, IDM_TOGGLE_CLICK_THROUGH,
    IDM_TOGGLE_COMPACT, IDM_TOGGLE_TOPMOST, IDM_TOGGLE_VISIBLE, TrayIcon, WM_TRAY_ICON,
    show_context_menu,
};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW,
    KillTimer, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WM_CAPTURECHANGED, WM_COMMAND, WM_DESTROY,
    WM_DPICHANGED, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

const TIMER_SAMPLE: usize = 1;
const SNAP_DISTANCE: i32 = 12;

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

struct AppState {
    hwnd: HWND,
    cfg: Config,
    metrics: MetricsCollector,
    renderer: Renderer,
    tray: TrayIcon,
    dpi: u32,
    pos: (i32, i32),
    dragging: bool,
    drag_offset: (i32, i32),
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

/// Executes `f` against `AppState` without ever panicking on Win32 re-entrancy.
fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

fn main() {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\JSysMonSingleInstanceMutex"));
        if mutex.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let class_name = w!("JSysMonFloatingPanelClass");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hIcon: tray::load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let cfg = Config::load();
        let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if cfg.always_on_top {
            ex_style |= WS_EX_TOPMOST;
        }
        if cfg.click_through {
            ex_style |= WS_EX_TRANSPARENT;
        }

        let Ok(hwnd) = CreateWindowExW(
            ex_style,
            class_name,
            w!("极限系统监控"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) else {
            return;
        };

        let dpi = GetDpiForWindow(hwnd).max(96);
        let (pw, ph) = physical_window_size(cfg.compact, dpi, cfg.ui_scale);
        let pos = initial_position(&cfg, pw, ph, dpi);

        let Ok(renderer) = Renderer::new() else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let metrics = MetricsCollector::new();
        let tray = TrayIcon::new(hwnd);
        TASKBAR_CREATED_MSG.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            Ordering::Relaxed,
        );

        let mut state = AppState {
            hwnd,
            cfg,
            metrics,
            renderer,
            tray,
            dpi,
            pos,
            dragging: false,
            drag_offset: (0, 0),
        };

        state.render();
        state.update_tooltip();
        let visible = state.cfg.visible;
        let interval_ms = state.cfg.interval_ms;

        APP.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        if visible {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        SetTimer(Some(hwnd), TIMER_SAMPLE, interval_ms, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        APP.with(|cell| {
            if let Some(mut s) = cell.borrow_mut().take() {
                s.cfg.x = Some(s.pos.0);
                s.cfg.y = Some(s.pos.1);
                s.cfg.save();
                s.tray.remove();
            }
        });

        CoUninitialize();
    }
}

impl AppState {
    fn render(&mut self) {
        if !self.cfg.visible {
            return;
        }
        let _ = self.renderer.render_to_window(
            self.hwnd,
            &self.metrics,
            self.cfg.compact,
            self.cfg.opacity,
            self.dpi,
            self.cfg.ui_scale,
            self.pos,
        );
    }

    fn update_tooltip(&mut self) {
        let s = &self.metrics.current;
        let gpu_part = if s.gpu_available {
            format!("{:.0}%", s.gpu_pct.round())
        } else {
            "--%".to_string()
        };
        let tip = format!(
            "极限系统监控\nCPU {:.0}% {} | GPU {} | 内存 {:.0}%\n↑ {} | ↓ {}\nR {} | W {}",
            s.cpu_pct.round(),
            format_temp(s.cpu_temp_c),
            gpu_part,
            s.mem_pct.round(),
            format_speed(s.net_up_bps),
            format_speed(s.net_down_bps),
            format_speed(s.disk_read_bps),
            format_speed(s.disk_write_bps),
        );
        self.tray.update_tooltip(&tip);
    }

    fn prepare_compact(&mut self, compact: bool) -> bool {
        if self.cfg.compact == compact {
            return false;
        }
        let (old_w, old_h) = physical_window_size(self.cfg.compact, self.dpi, self.cfg.ui_scale);
        let (new_w, new_h) = physical_window_size(compact, self.dpi, self.cfg.ui_scale);
        self.pos.0 += old_w - new_w;
        self.pos.1 += old_h - new_h;
        self.pos = clamp_to_work_area(self.pos, new_w, new_h);
        self.cfg.compact = compact;
        self.cfg.x = Some(self.pos.0);
        self.cfg.y = Some(self.pos.1);
        self.cfg.save();
        self.render();
        true
    }

    fn apply_ui_scale(&mut self, scale: UiScale) {
        if self.cfg.ui_scale == scale {
            return;
        }
        let (old_w, old_h) = physical_window_size(self.cfg.compact, self.dpi, self.cfg.ui_scale);
        let (new_w, new_h) = physical_window_size(self.cfg.compact, self.dpi, scale);
        self.pos.0 += old_w - new_w;
        self.pos.1 += old_h - new_h;
        self.pos = clamp_to_work_area(self.pos, new_w, new_h);
        self.cfg.ui_scale = scale;
        self.cfg.x = Some(self.pos.0);
        self.cfg.y = Some(self.pos.1);
        self.cfg.save();
        self.render();
    }
}

enum MenuAction {
    None,
    ApplyStyles {
        always_on_top: bool,
        click_through: bool,
    },
    SetVisible {
        visible: bool,
        always_on_top: bool,
    },
    SetInterval(u32),
    Exit,
}

fn handle_command(id: usize) -> MenuAction {
    match id {
        IDM_TOGGLE_VISIBLE => with_app(|s| {
            s.cfg.visible = !s.cfg.visible;
            s.cfg.save();
            if s.cfg.visible {
                s.render();
            }
            MenuAction::SetVisible {
                visible: s.cfg.visible,
                always_on_top: s.cfg.always_on_top,
            }
        })
        .unwrap_or(MenuAction::None),
        IDM_TOGGLE_TOPMOST => with_app(|s| {
            s.cfg.always_on_top = !s.cfg.always_on_top;
            s.cfg.save();
            MenuAction::ApplyStyles {
                always_on_top: s.cfg.always_on_top,
                click_through: s.cfg.click_through,
            }
        })
        .unwrap_or(MenuAction::None),
        IDM_TOGGLE_CLICK_THROUGH => with_app(|s| {
            s.cfg.click_through = !s.cfg.click_through;
            s.cfg.save();
            MenuAction::ApplyStyles {
                always_on_top: s.cfg.always_on_top,
                click_through: s.cfg.click_through,
            }
        })
        .unwrap_or(MenuAction::None),
        IDM_TOGGLE_COMPACT => {
            with_app(|s| {
                s.prepare_compact(!s.cfg.compact);
            });
            MenuAction::None
        }
        IDM_SIZE_SMALL => set_ui_scale(UiScale::Small),
        IDM_SIZE_MEDIUM => set_ui_scale(UiScale::Medium),
        IDM_SIZE_LARGE => set_ui_scale(UiScale::Large),
        IDM_OPACITY_100 => set_opacity(100),
        IDM_OPACITY_90 => set_opacity(90),
        IDM_OPACITY_75 => set_opacity(75),
        IDM_OPACITY_60 => set_opacity(60),
        IDM_INTERVAL_500 => set_interval(500),
        IDM_INTERVAL_1000 => set_interval(1000),
        IDM_INTERVAL_2000 => set_interval(2000),
        IDM_TOGGLE_AUTOSTART => {
            let next = !is_autostart_enabled();
            set_autostart(next);
            MenuAction::None
        }
        IDM_RESET_POS => with_app(|s| {
            let (pw, ph) = physical_window_size(s.cfg.compact, s.dpi, s.cfg.ui_scale);
            s.pos = default_position(pw, ph, s.dpi);
            s.cfg.x = Some(s.pos.0);
            s.cfg.y = Some(s.pos.1);
            let need_show = !s.cfg.visible;
            s.cfg.visible = true;
            s.cfg.save();
            s.render();
            if need_show {
                MenuAction::SetVisible {
                    visible: true,
                    always_on_top: s.cfg.always_on_top,
                }
            } else {
                MenuAction::None
            }
        })
        .unwrap_or(MenuAction::None),
        IDM_EXIT => MenuAction::Exit,
        _ => MenuAction::None,
    }
}

fn set_ui_scale(scale: UiScale) -> MenuAction {
    with_app(|s| {
        s.apply_ui_scale(scale);
    });
    MenuAction::None
}

fn set_opacity(opacity: u8) -> MenuAction {
    with_app(|s| {
        s.cfg.opacity = opacity;
        s.cfg.save();
        s.render();
    });
    MenuAction::None
}

fn set_interval(ms: u32) -> MenuAction {
    with_app(|s| {
        s.cfg.interval_ms = ms;
        s.cfg.save();
    });
    MenuAction::SetInterval(ms)
}

fn execute_menu_action(hwnd: HWND, action: MenuAction) {
    unsafe {
        match action {
            MenuAction::None => {}
            MenuAction::ApplyStyles {
                always_on_top,
                click_through,
            } => {
                let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if click_through {
                    ex |= WS_EX_TRANSPARENT.0;
                } else {
                    ex &= !WS_EX_TRANSPARENT.0;
                }
                if always_on_top {
                    ex |= WS_EX_TOPMOST.0;
                } else {
                    ex &= !WS_EX_TOPMOST.0;
                }
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);

                let insert_after = if always_on_top {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                let _ = SetWindowPos(
                    hwnd,
                    Some(insert_after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            MenuAction::SetVisible {
                visible,
                always_on_top,
            } => {
                if visible {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    if always_on_top {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                } else {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            MenuAction::SetInterval(ms) => {
                SetTimer(Some(hwnd), TIMER_SAMPLE, ms, None);
            }
            MenuAction::Exit => {
                let _ = KillTimer(Some(hwnd), TIMER_SAMPLE);
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

fn default_position(pw: i32, ph: i32, dpi: u32) -> (i32, i32) {
    let mut work = RECT::default();
    let monitor;
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            work = info.rcWork;
            monitor = info.rcMonitor;
        } else {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            );
            monitor = work;
        }
    }
    let margin = (14.0 * dpi as f32 / 96.0).round() as i32;
    let extra_bottom = if work.bottom == monitor.bottom {
        (52.0 * dpi as f32 / 96.0).round() as i32
    } else {
        0
    };
    let x = (work.right - pw - margin).max(work.left);
    let y = (work.bottom - ph - margin - extra_bottom).max(work.top);
    (x, y)
}

fn initial_position(cfg: &Config, pw: i32, ph: i32, dpi: u32) -> (i32, i32) {
    if let (Some(x), Some(y)) = (cfg.x, cfg.y) {
        clamp_to_work_area((x, y), pw, ph)
    } else {
        default_position(pw, ph, dpi)
    }
}

fn work_area_for_point(pt: POINT) -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            return info.rcWork;
        }
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            Default::default(),
        );
        work
    }
}

fn clamp_to_work_area(pos: (i32, i32), pw: i32, ph: i32) -> (i32, i32) {
    let center = POINT {
        x: pos.0 + pw / 2,
        y: pos.1 + ph / 2,
    };
    let work = work_area_for_point(center);
    let x = pos.0.clamp(work.left, (work.right - pw).max(work.left));
    let y = pos.1.clamp(work.top, (work.bottom - ph).max(work.top));
    (x, y)
}

fn snap_to_work_area(pos: (i32, i32), pw: i32, ph: i32) -> (i32, i32) {
    let center = POINT {
        x: pos.0 + pw / 2,
        y: pos.1 + ph / 2,
    };
    let work = work_area_for_point(center);
    let mut x = pos.0;
    let mut y = pos.1;
    let pad = 6;
    if (x - (work.left + pad)).abs() <= SNAP_DISTANCE {
        x = work.left + pad;
    } else if (x + pw - (work.right - pad)).abs() <= SNAP_DISTANCE {
        x = work.right - pad - pw;
    }
    if (y - (work.top + pad)).abs() <= SNAP_DISTANCE {
        y = work.top + pad;
    } else if (y + ph - (work.bottom - pad)).abs() <= SNAP_DISTANCE {
        y = work.bottom - pad - ph;
    }
    (x, y)
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Atomic check: never borrow APP on every incoming message.
    let taskbar_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if taskbar_msg != 0 && msg == taskbar_msg {
        with_app(|s| s.tray.add());
        return LRESULT(0);
    }

    match msg {
        WM_TIMER => {
            if wparam.0 == TIMER_SAMPLE {
                with_app(|s| {
                    s.metrics.sample();
                    s.update_tooltip();
                    s.render();
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let should_capture = with_app(|s| {
                if s.cfg.click_through {
                    return false;
                }
                s.dragging = true;
                s.drag_offset = (pt.x - s.pos.0, pt.y - s.pos.1);
                true
            })
            .unwrap_or(false);
            // Call SetCapture OUTSIDE APP borrow to prevent re-entrancy panic.
            if should_capture {
                unsafe {
                    SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let move_to = with_app(|s| {
                if !s.dragging {
                    return None;
                }
                let raw = (pt.x - s.drag_offset.0, pt.y - s.drag_offset.1);
                let (pw, ph) = physical_window_size(s.cfg.compact, s.dpi, s.cfg.ui_scale);
                let snapped = snap_to_work_area(raw, pw, ph);
                if snapped != s.pos {
                    s.pos = snapped;
                    Some(snapped)
                } else {
                    None
                }
            })
            .flatten();
            // Call SetWindowPos OUTSIDE APP borrow to prevent re-entrancy panic.
            if let Some((x, y)) = move_to {
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_dragging = with_app(|s| {
                if !s.dragging {
                    return false;
                }
                s.dragging = false;
                s.cfg.x = Some(s.pos.0);
                s.cfg.y = Some(s.pos.1);
                s.cfg.save();
                true
            })
            .unwrap_or(false);
            if was_dragging {
                unsafe {
                    let _ = ReleaseCapture();
                    let new_dpi = GetDpiForWindow(hwnd).max(96);
                    with_app(|s| {
                        if new_dpi != s.dpi {
                            s.dpi = new_dpi;
                            s.render();
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_app(|s| {
                if s.dragging {
                    s.dragging = false;
                    s.cfg.x = Some(s.pos.0);
                    s.cfg.y = Some(s.pos.1);
                    s.cfg.save();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            with_app(|s| {
                if !s.cfg.click_through {
                    s.prepare_compact(!s.cfg.compact);
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let snapshot_cfg = with_app(|s| s.cfg.clone());
            if let Some(cfg) = snapshot_cfg {
                show_context_menu(hwnd, &cfg);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            if new_dpi >= 72 {
                with_app(|s| {
                    s.dpi = new_dpi;
                    s.render();
                });
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_RBUTTONUP {
                let snapshot_cfg = with_app(|s| s.cfg.clone());
                if let Some(cfg) = snapshot_cfg {
                    show_context_menu(hwnd, &cfg);
                }
            } else if event == WM_LBUTTONUP {
                let action = handle_command(IDM_TOGGLE_VISIBLE);
                execute_menu_action(hwnd, action);
            } else if event == WM_LBUTTONDBLCLK {
                let action = with_app(|s| {
                    if !s.cfg.visible {
                        s.cfg.visible = true;
                        s.cfg.save();
                        s.render();
                        MenuAction::SetVisible {
                            visible: true,
                            always_on_top: s.cfg.always_on_top,
                        }
                    } else {
                        MenuAction::None
                    }
                })
                .unwrap_or(MenuAction::None);
                execute_menu_action(hwnd, action);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let action = handle_command(id);
            execute_menu_action(hwnd, action);
            LRESULT(0)
        }
        WM_DESTROY => unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_SAMPLE);
            PostQuitMessage(0);
            LRESULT(0)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
