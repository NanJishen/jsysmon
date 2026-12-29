use std::fs;
use std::path::PathBuf;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::w;

const RUN_KEY_PATH: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const AUTOSTART_VALUE_NAME: windows::core::PCWSTR = w!("JSysMon");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UiScale {
    Small,
    #[default]
    Medium,
    Large,
}

impl UiScale {
    pub const fn factor(self) -> f32 {
        match self {
            UiScale::Small => 0.85,
            UiScale::Medium => 1.0,
            UiScale::Large => 1.25,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            UiScale::Small => "small",
            UiScale::Medium => "medium",
            UiScale::Large => "large",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "small" | "s" => Some(UiScale::Small),
            "medium" | "m" | "normal" => Some(UiScale::Medium),
            "large" | "l" | "big" => Some(UiScale::Large),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub always_on_top: bool,
    pub click_through: bool,
    pub compact: bool,
    pub visible: bool,
    pub opacity: u8,
    pub interval_ms: u32,
    pub ui_scale: UiScale,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            always_on_top: true,
            click_through: false,
            compact: false,
            visible: true,
            opacity: 90,
            interval_ms: 1000,
            ui_scale: UiScale::Medium,
        }
    }
}

impl Config {
    fn path() -> Option<PathBuf> {
        let base = std::env::var_os("APPDATA")?;
        Some(PathBuf::from(base).join("jsysmon").join("config.ini"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        let Ok(content) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&content)
    }

    pub fn parse(content: &str) -> Self {
        let mut cfg = Self::default();
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            match k {
                "x" => cfg.x = v.parse::<i32>().ok(),
                "y" => cfg.y = v.parse::<i32>().ok(),
                "always_on_top" => {
                    if let Some(b) = parse_bool(v) {
                        cfg.always_on_top = b;
                    }
                }
                "click_through" => {
                    if let Some(b) = parse_bool(v) {
                        cfg.click_through = b;
                    }
                }
                "compact" => {
                    if let Some(b) = parse_bool(v) {
                        cfg.compact = b;
                    }
                }
                "visible" => {
                    if let Some(b) = parse_bool(v) {
                        cfg.visible = b;
                    }
                }
                "opacity" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.opacity = n.clamp(35, 100);
                    }
                }
                "interval_ms" => {
                    if let Ok(n) = v.parse::<u32>() {
                        cfg.interval_ms = match n {
                            500 | 1000 | 2000 => n,
                            _ => n.clamp(250, 10_000),
                        };
                    }
                }
                "size" => {
                    if let Some(s) = UiScale::parse(v) {
                        cfg.ui_scale = s;
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn serialize(&self) -> String {
        let mut out = String::with_capacity(160);
        if let Some(x) = self.x {
            out.push_str(&format!("x={x}\n"));
        }
        if let Some(y) = self.y {
            out.push_str(&format!("y={y}\n"));
        }
        out.push_str(&format!("always_on_top={}\n", self.always_on_top));
        out.push_str(&format!("click_through={}\n", self.click_through));
        out.push_str(&format!("compact={}\n", self.compact));
        out.push_str(&format!("visible={}\n", self.visible));
        out.push_str(&format!("opacity={}\n", self.opacity));
        out.push_str(&format!("interval_ms={}\n", self.interval_ms));
        out.push_str(&format!("size={}\n", self.ui_scale.as_str()));
        out
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, self.serialize());
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, Some(0), KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let mut size = 0u32;
        let exists = RegQueryValueExW(
            hkey,
            AUTOSTART_VALUE_NAME,
            None,
            None,
            None,
            Some(&mut size),
        )
        .is_ok()
            && size > 2;
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn set_autostart(enabled: bool) -> bool {
    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let mut wide: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().collect();
                wide.push(0);
                let bytes =
                    std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                RegSetValueExW(hkey, AUTOSTART_VALUE_NAME, Some(0), REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            RegDeleteValueW(hkey, AUTOSTART_VALUE_NAME).is_ok()
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_config() {
        let cfg = Config {
            x: Some(1200),
            y: Some(640),
            always_on_top: false,
            click_through: true,
            compact: true,
            visible: true,
            opacity: 75,
            interval_ms: 500,
            ui_scale: UiScale::Large,
        };
        let parsed = Config::parse(&cfg.serialize());
        assert_eq!(parsed.x, Some(1200));
        assert_eq!(parsed.y, Some(640));
        assert!(!parsed.always_on_top);
        assert!(parsed.click_through);
        assert!(parsed.compact);
        assert_eq!(parsed.opacity, 75);
        assert_eq!(parsed.interval_ms, 500);
        assert_eq!(parsed.ui_scale, UiScale::Large);
    }

    #[test]
    fn parses_ui_scale_variants() {
        assert_eq!(UiScale::parse("small"), Some(UiScale::Small));
        assert_eq!(UiScale::parse("MEDIUM"), Some(UiScale::Medium));
        assert_eq!(UiScale::parse("large"), Some(UiScale::Large));
        assert_eq!(UiScale::parse("unknown"), None);
    }

    #[test]
    fn clamps_invalid_values() {
        let parsed = Config::parse("opacity=10\ninterval_ms=50\nbadline\n");
        assert_eq!(parsed.opacity, 35);
        assert_eq!(parsed.interval_ms, 250);
    }
}
