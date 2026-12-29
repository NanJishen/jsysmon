use crate::config::{Config, UiScale, is_autostart_enabled};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, GetSystemMetrics,
    HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::{PCWSTR, w};

pub const WM_TRAY_ICON: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;

pub const IDM_TOGGLE_VISIBLE: usize = 1001;
pub const IDM_TOGGLE_TOPMOST: usize = 1002;
pub const IDM_TOGGLE_CLICK_THROUGH: usize = 1003;
pub const IDM_TOGGLE_COMPACT: usize = 1004;
pub const IDM_OPACITY_100: usize = 1010;
pub const IDM_OPACITY_90: usize = 1011;
pub const IDM_OPACITY_75: usize = 1012;
pub const IDM_OPACITY_60: usize = 1013;
pub const IDM_INTERVAL_500: usize = 1020;
pub const IDM_INTERVAL_1000: usize = 1021;
pub const IDM_INTERVAL_2000: usize = 1022;
pub const IDM_SIZE_SMALL: usize = 1025;
pub const IDM_SIZE_MEDIUM: usize = 1026;
pub const IDM_SIZE_LARGE: usize = 1027;
pub const IDM_TOGGLE_AUTOSTART: usize = 1030;
pub const IDM_RESET_POS: usize = 1031;
pub const IDM_EXIT: usize = 1099;

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    added: bool,
    last_tip: String,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let hicon = load_app_icon();
        let mut tray = Self {
            hwnd,
            hicon,
            added: false,
            last_tip: String::new(),
        };
        tray.add();
        tray
    }

    pub fn add(&mut self) {
        let mut nid = self.base_nid();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = self.hicon;
        write_tip(&mut nid.szTip, "极限系统监控 (JSysMon)");
        unsafe {
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn update_tooltip(&mut self, tip: &str) {
        if self.last_tip == tip {
            return;
        }
        self.last_tip.clear();
        self.last_tip.push_str(tip);
        if !self.added {
            return;
        }
        let mut nid = self.base_nid();
        nid.uFlags = NIF_TIP;
        write_tip(&mut nid.szTip, tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&mut self) {
        if self.added {
            let nid = self.base_nid();
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }

    fn base_nid(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        if !self.hicon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

fn write_tip(dst: &mut [u16; 128], text: &str) {
    dst.fill(0);
    let mut i = 0;
    for ch in text.encode_utf16() {
        if i + 1 >= dst.len() {
            break;
        }
        dst[i] = ch;
        i += 1;
    }
}

fn check_flag(checked: bool) -> windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS {
    if checked {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING | MF_UNCHECKED
    }
}

pub fn show_context_menu(hwnd: HWND, cfg: &Config) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let vis_label = if cfg.visible {
            w!("隐藏悬浮窗")
        } else {
            w!("显示悬浮窗")
        };
        let _ = AppendMenuW(menu, MF_STRING, IDM_TOGGLE_VISIBLE, vis_label);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let _ = AppendMenuW(
            menu,
            check_flag(cfg.always_on_top),
            IDM_TOGGLE_TOPMOST,
            w!("置顶显示"),
        );
        let _ = AppendMenuW(
            menu,
            check_flag(cfg.click_through),
            IDM_TOGGLE_CLICK_THROUGH,
            w!("鼠标穿透"),
        );
        let _ = AppendMenuW(
            menu,
            check_flag(cfg.compact),
            IDM_TOGGLE_COMPACT,
            w!("紧凑模式"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        if let Ok(size_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                size_menu,
                check_flag(cfg.ui_scale == UiScale::Small),
                IDM_SIZE_SMALL,
                w!("小"),
            );
            let _ = AppendMenuW(
                size_menu,
                check_flag(cfg.ui_scale == UiScale::Medium),
                IDM_SIZE_MEDIUM,
                w!("中"),
            );
            let _ = AppendMenuW(
                size_menu,
                check_flag(cfg.ui_scale == UiScale::Large),
                IDM_SIZE_LARGE,
                w!("大"),
            );
            let _ = AppendMenuW(menu, MF_POPUP, size_menu.0 as usize, w!("界面大小"));
        }

        if let Ok(opacity_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                opacity_menu,
                check_flag(cfg.opacity == 100),
                IDM_OPACITY_100,
                w!("100%"),
            );
            let _ = AppendMenuW(
                opacity_menu,
                check_flag(cfg.opacity == 90),
                IDM_OPACITY_90,
                w!("90%"),
            );
            let _ = AppendMenuW(
                opacity_menu,
                check_flag(cfg.opacity == 75),
                IDM_OPACITY_75,
                w!("75%"),
            );
            let _ = AppendMenuW(
                opacity_menu,
                check_flag(cfg.opacity == 60),
                IDM_OPACITY_60,
                w!("60%"),
            );
            let _ = AppendMenuW(menu, MF_POPUP, opacity_menu.0 as usize, w!("透明度"));
        }

        if let Ok(interval_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                interval_menu,
                check_flag(cfg.interval_ms == 500),
                IDM_INTERVAL_500,
                w!("0.5 秒"),
            );
            let _ = AppendMenuW(
                interval_menu,
                check_flag(cfg.interval_ms == 1000),
                IDM_INTERVAL_1000,
                w!("1 秒"),
            );
            let _ = AppendMenuW(
                interval_menu,
                check_flag(cfg.interval_ms == 2000),
                IDM_INTERVAL_2000,
                w!("2 秒"),
            );
            let _ = AppendMenuW(menu, MF_POPUP, interval_menu.0 as usize, w!("刷新间隔"));
        }

        let _ = AppendMenuW(
            menu,
            check_flag(is_autostart_enabled()),
            IDM_TOGGLE_AUTOSTART,
            w!("开机自启动"),
        );
        let _ = AppendMenuW(menu, MF_STRING, IDM_RESET_POS, w!("重置位置"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, w!("退出"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}

/// Loads the embedded executable icon (resource ID 1) sized for the system tray.
pub fn load_app_icon() -> HICON {
    unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return HICON::default();
        };
        let cx = GetSystemMetrics(SM_CXSMICON).max(16);
        let cy = GetSystemMetrics(SM_CYSMICON).max(16);
        // Resource ID 1 is the primary icon embedded by winresource in build.rs.
        let res = LoadImageW(
            Some(hinstance.into()),
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR,
        );
        match res {
            Ok(handle) => HICON(handle.0),
            Err(_) => HICON::default(),
        }
    }
}
