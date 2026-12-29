use crate::config::UiScale;
use crate::metrics::{
    HISTORY_LEN, MetricsCollector, RingBuffer, format_gb_pair, format_speed, format_speed_short,
    format_temp, format_temp_short,
};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_OPTIONS,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{Result, w};
use windows_numerics::Vector2 as D2D_POINT_2F;

const SHADOW_PAD: f32 = 6.0;
const CARD_W: f32 = 264.0;
const CARD_H: f32 = 186.0;
const COMPACT_W: f32 = 394.0;
const COMPACT_H: f32 = 32.0;

pub fn logical_window_size(compact: bool) -> (f32, f32) {
    if compact {
        (COMPACT_W + SHADOW_PAD * 2.0, COMPACT_H + SHADOW_PAD * 2.0)
    } else {
        (CARD_W + SHADOW_PAD * 2.0, CARD_H + SHADOW_PAD * 2.0)
    }
}

pub fn physical_window_size(compact: bool, dpi: u32, ui_scale: UiScale) -> (i32, i32) {
    let scale = (dpi as f32 / 96.0) * ui_scale.factor();
    let (lw, lh) = logical_window_size(compact);
    ((lw * scale).ceil() as i32, (lh * scale).ceil() as i32)
}

#[inline]
const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

const COL_CPU: D2D1_COLOR_F = rgba(0x38, 0xBD, 0xF8, 1.0);
const COL_GPU: D2D1_COLOR_F = rgba(0xF4, 0x72, 0xB6, 1.0);
const COL_MEM: D2D1_COLOR_F = rgba(0xA7, 0x8B, 0xFA, 1.0);
const COL_UP: D2D1_COLOR_F = rgba(0xFB, 0x92, 0x3C, 1.0);
const COL_DOWN: D2D1_COLOR_F = rgba(0x34, 0xD3, 0x99, 1.0);
const COL_READ: D2D1_COLOR_F = rgba(0x60, 0xA5, 0xFA, 1.0);
const COL_WRITE: D2D1_COLOR_F = rgba(0xFB, 0xBF, 0x24, 1.0);
const COL_WARM: D2D1_COLOR_F = rgba(0xFB, 0xBF, 0x24, 1.0);
const COL_ALERT: D2D1_COLOR_F = rgba(0xF8, 0x71, 0x71, 1.0);
const COL_TEXT_PRIMARY: D2D1_COLOR_F = rgba(0xF1, 0xF5, 0xF9, 1.0);
const COL_TEXT_MUTED: D2D1_COLOR_F = rgba(0x94, 0xA3, 0xB8, 1.0);
const COL_TEXT_DIM: D2D1_COLOR_F = rgba(0x64, 0x74, 0x8B, 1.0);

fn temp_color(temp_c: Option<f32>) -> D2D1_COLOR_F {
    match temp_c {
        Some(t) if t >= 85.0 => COL_ALERT,
        Some(t) if t >= 70.0 => COL_WARM,
        Some(_) => COL_TEXT_MUTED,
        None => COL_TEXT_DIM,
    }
}

struct Surface {
    hdc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self> {
        unsafe {
            let hdc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old_obj = SelectObject(hdc, bitmap.into());
            Ok(Self {
                hdc,
                bitmap,
                old_obj,
                width,
                height,
            })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_obj);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

pub struct Renderer {
    d2d_factory: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    spark_stroke: ID2D1StrokeStyle,
    fmt_label: IDWriteTextFormat,
    fmt_value_right: IDWriteTextFormat,
    fmt_sub: IDWriteTextFormat,
    fmt_io_tag: IDWriteTextFormat,
    fmt_net: IDWriteTextFormat,
    fmt_net_right: IDWriteTextFormat,
    fmt_compact_label: IDWriteTextFormat,
    fmt_compact_val: IDWriteTextFormat,
    fmt_compact_val_right: IDWriteTextFormat,
    surface: Option<Surface>,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory = D2D1CreateFactory(
                D2D1_FACTORY_TYPE_SINGLE_THREADED,
                Some(&D2D1_FACTORY_OPTIONS::default()),
            )?;

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: Default::default(),
            };
            let rt = d2d_factory.CreateDCRenderTarget(&rt_props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let brush = rt.CreateSolidColorBrush(&COL_TEXT_PRIMARY, None)?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let spark_stroke = d2d_factory.CreateStrokeStyle(&stroke_props, None)?;

            let dw_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let make_fmt = |size: f32, weight, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
                let fmt = dw_factory.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                fmt.SetTextAlignment(align)?;
                fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(fmt)
            };

            let fmt_label =
                make_fmt(10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_value_right =
                make_fmt(15.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            let fmt_sub =
                make_fmt(9.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_io_tag =
                make_fmt(10.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_net =
                make_fmt(11.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_net_right =
                make_fmt(11.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            let fmt_compact_label =
                make_fmt(9.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_compact_val =
                make_fmt(10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_compact_val_right =
                make_fmt(10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING)?;

            Ok(Self {
                d2d_factory,
                rt,
                brush,
                spark_stroke,
                fmt_label,
                fmt_value_right,
                fmt_sub,
                fmt_io_tag,
                fmt_net,
                fmt_net_right,
                fmt_compact_label,
                fmt_compact_val,
                fmt_compact_val_right,
                surface: None,
            })
        }
    }

    pub fn render_to_window(
        &mut self,
        hwnd: HWND,
        metrics: &MetricsCollector,
        compact: bool,
        opacity: u8,
        dpi: u32,
        ui_scale: UiScale,
        pos: (i32, i32),
    ) -> Result<()> {
        let (pw, ph) = physical_window_size(compact, dpi, ui_scale);
        let need_new = self
            .surface
            .as_ref()
            .is_none_or(|s| s.width != pw || s.height != ph);
        if need_new {
            self.surface = Some(Surface::new(pw, ph)?);
        }
        let surface = self.surface.as_ref().unwrap();
        let rect = RECT {
            left: 0,
            top: 0,
            right: pw,
            bottom: ph,
        };
        let bg_alpha = (opacity.clamp(35, 100) as f32 / 100.0) * 0.94;
        let dpi_f = dpi as f32 * ui_scale.factor();

        unsafe {
            self.rt.BindDC(surface.hdc, &rect)?;
            self.rt.SetDpi(dpi_f, dpi_f);
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            if compact {
                self.draw_compact(metrics, bg_alpha);
            } else {
                self.draw_card(metrics, bg_alpha);
            }

            let _ = self.rt.EndDraw(None, None);

            let dst_pt = POINT { x: pos.0, y: pos.1 };
            let size = SIZE { cx: pw, cy: ph };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst_pt),
                Some(&size),
                Some(surface.hdc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
        }
        Ok(())
    }

    unsafe fn draw_card_frame(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, bg_alpha: f32) {
        unsafe {
            for (expand, oy, alpha) in [(4.0, 1.8, 0.06), (2.5, 1.2, 0.09), (1.2, 0.6, 0.12)] {
                self.brush.SetColor(&rgba(0x00, 0x00, 0x00, alpha * bg_alpha));
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x - expand,
                        top: y - expand + oy,
                        right: x + w + expand,
                        bottom: y + h + expand + oy,
                    },
                    radiusX: radius + expand * 0.8,
                    radiusY: radius + expand * 0.8,
                };
                self.rt.FillRoundedRectangle(&rr, &self.brush);
            }

            let body = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            self.brush.SetColor(&rgba(0x13, 0x17, 0x22, bg_alpha));
            self.rt.FillRoundedRectangle(&body, &self.brush);

            self.brush
                .SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.13 * (0.4 + 0.6 * bg_alpha)));
            self.rt.DrawRoundedRectangle(&body, &self.brush, 1.0, None);
        }
    }

    unsafe fn draw_card(&self, metrics: &MetricsCollector, bg_alpha: f32) {
        let snap = &metrics.current;
        let x0 = SHADOW_PAD;
        let y0 = SHADOW_PAD;

        unsafe {
            self.draw_card_frame(x0, y0, CARD_W, CARD_H, 12.0, bg_alpha);

            let pad_x = 14.0;
            let left = x0 + pad_x;
            let right = x0 + CARD_W - pad_x;
            let spark_w = 78.0;
            let spark_x = right - spark_w;
            let left_col_w = spark_x - left - 12.0;

            // --- CPU Row (with temperature) ---
            let cpu_col = if snap.cpu_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_CPU
            };
            let temp_str = format_temp(snap.cpu_temp_c);
            self.draw_metric_row(
                left,
                y0 + 12.0,
                left_col_w,
                spark_x,
                spark_w,
                "CPU",
                Some((&temp_str, temp_color(snap.cpu_temp_c))),
                snap.cpu_pct,
                Some(snap.cpu_pct),
                cpu_col,
                &metrics.cpu_hist,
            );

            // --- GPU Row ---
            let gpu_col = if snap.gpu_available && snap.gpu_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_GPU
            };
            self.draw_metric_row(
                left,
                y0 + 51.0,
                left_col_w,
                spark_x,
                spark_w,
                "GPU",
                None,
                if snap.gpu_available {
                    snap.gpu_pct
                } else {
                    0.0
                },
                if snap.gpu_available {
                    Some(snap.gpu_pct)
                } else {
                    None
                },
                gpu_col,
                &metrics.gpu_hist,
            );

            // --- MEM Row ---
            let mem_col = if snap.mem_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_MEM
            };
            let mem_sub = format_gb_pair(snap.mem_used_bytes, snap.mem_total_bytes);
            self.draw_metric_row(
                left,
                y0 + 90.0,
                left_col_w,
                spark_x,
                spark_w,
                "MEM",
                Some((&mem_sub, COL_TEXT_DIM)),
                snap.mem_pct,
                Some(snap.mem_pct),
                mem_col,
                &metrics.mem_hist,
            );

            // --- Hairline Divider ---
            let div_y = y0 + 130.0;
            self.brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.08));
            self.rt.DrawLine(
                D2D_POINT_2F { x: left, y: div_y },
                D2D_POINT_2F { x: right, y: div_y },
                &self.brush,
                1.0,
                None,
            );

            let mid_x = x0 + CARD_W * 0.5;
            // --- Network Row ---
            self.draw_io_row(
                left,
                right,
                mid_x,
                y0 + 136.0,
                "↑",
                COL_UP,
                &format_speed(snap.net_up_bps),
                "↓",
                COL_DOWN,
                &format_speed(snap.net_down_bps),
                &self.fmt_net,
            );

            // --- Disk Row ---
            self.draw_io_row(
                left,
                right,
                mid_x,
                y0 + 158.0,
                "R",
                COL_READ,
                &format_speed(snap.disk_read_bps),
                "W",
                COL_WRITE,
                &format_speed(snap.disk_write_bps),
                &self.fmt_io_tag,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_io_row(
        &self,
        left: f32,
        right: f32,
        mid_x: f32,
        y: f32,
        left_tag: &str,
        left_col: D2D1_COLOR_F,
        left_val: &str,
        right_tag: &str,
        right_col: D2D1_COLOR_F,
        right_val: &str,
        tag_fmt: &IDWriteTextFormat,
    ) {
        let h = 18.0;
        unsafe {
            self.brush.SetColor(&left_col);
            self.draw_text(left_tag, tag_fmt, left, y, 13.0, h);
            self.brush.SetColor(&COL_TEXT_PRIMARY);
            self.draw_text(
                left_val,
                &self.fmt_net_right,
                left + 13.0,
                y,
                mid_x - left - 21.0,
                h,
            );

            self.brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.10));
            self.rt.DrawLine(
                D2D_POINT_2F { x: mid_x, y: y + 3.0 },
                D2D_POINT_2F {
                    x: mid_x,
                    y: y + h - 3.0,
                },
                &self.brush,
                1.0,
                None,
            );

            let rx = mid_x + 9.0;
            self.brush.SetColor(&right_col);
            self.draw_text(right_tag, tag_fmt, rx, y, 14.0, h);
            self.brush.SetColor(&COL_TEXT_PRIMARY);
            self.draw_text(
                right_val,
                &self.fmt_net_right,
                rx + 14.0,
                y,
                right - rx - 14.0,
                h,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_metric_row(
        &self,
        x: f32,
        y: f32,
        col_w: f32,
        spark_x: f32,
        spark_w: f32,
        label: &str,
        sub: Option<(&str, D2D1_COLOR_F)>,
        bar_pct: f32,
        display_pct: Option<f32>,
        accent: D2D1_COLOR_F,
        hist: &RingBuffer,
    ) {
        unsafe {
            self.draw_dot(x + 3.0, y + 10.5, 3.0, accent);

            self.brush.SetColor(&COL_TEXT_MUTED);
            self.draw_text(label, &self.fmt_label, x + 10.0, y, 32.0, 21.0);

            if let Some((sub_text, sub_col)) = sub {
                self.brush.SetColor(&sub_col);
                self.draw_text(sub_text, &self.fmt_sub, x + 42.0, y + 0.5, 58.0, 20.0);
            }

            let pct_text = match display_pct {
                Some(p) => format!("{:.0}%", p.round().clamp(0.0, 100.0)),
                None => "--%".to_string(),
            };
            self.brush.SetColor(&match display_pct {
                Some(p) if p >= 85.0 => COL_ALERT,
                Some(_) => COL_TEXT_PRIMARY,
                None => COL_TEXT_DIM,
            });
            self.draw_text(
                &pct_text,
                &self.fmt_value_right,
                x + col_w - 42.0,
                y - 1.5,
                42.0,
                22.0,
            );

            // Progress bar track
            let bar_y = y + 25.0;
            let bar_h = 4.0;
            let track = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: bar_y,
                    right: x + col_w,
                    bottom: bar_y + bar_h,
                },
                radiusX: 2.0,
                radiusY: 2.0,
            };
            self.brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.09));
            self.rt.FillRoundedRectangle(&track, &self.brush);

            let frac = (bar_pct / 100.0).clamp(0.0, 1.0);
            if frac > 0.005 {
                let fill_w = (col_w * frac).max(bar_h);
                let fill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: bar_y,
                        right: (x + fill_w).min(x + col_w),
                        bottom: bar_y + bar_h,
                    },
                    radiusX: 2.0,
                    radiusY: 2.0,
                };
                self.brush.SetColor(&accent);
                self.rt.FillRoundedRectangle(&fill, &self.brush);
            }

            // Sparkline frame
            let spark_y = y + 2.0;
            let spark_h = 27.0;
            let spark_bg = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: spark_x,
                    top: spark_y,
                    right: spark_x + spark_w,
                    bottom: spark_y + spark_h,
                },
                radiusX: 5.0,
                radiusY: 5.0,
            };
            self.brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.035));
            self.rt.FillRoundedRectangle(&spark_bg, &self.brush);
            self.brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.06));
            self.rt.DrawRoundedRectangle(&spark_bg, &self.brush, 0.8, None);

            self.draw_sparkline(
                spark_x + 4.0,
                spark_y + 4.0,
                spark_w - 8.0,
                spark_h - 7.0,
                hist,
                100.0,
                accent,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sparkline(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        hist: &RingBuffer,
        max_scale: f32,
        color: D2D1_COLOR_F,
    ) {
        let mut buf = [0.0f32; HISTORY_LEN];
        let count = hist.ordered(&mut buf);
        if count < 2 {
            return;
        }
        let max_v = if max_scale > 0.0 {
            max_scale
        } else {
            hist.max_value().max(1.0)
        };
        let step_x = w / (HISTORY_LEN - 1) as f32;
        let offset_idx = HISTORY_LEN - count;

        unsafe {
            let Ok(fill_geo) = self.d2d_factory.CreatePathGeometry() else {
                return;
            };
            let Ok(fill_sink) = fill_geo.Open() else {
                return;
            };
            let Ok(line_geo) = self.d2d_factory.CreatePathGeometry() else {
                let _ = fill_sink.Close();
                return;
            };
            let Ok(line_sink) = line_geo.Open() else {
                let _ = fill_sink.Close();
                return;
            };

            let pt_for = |i: usize, val: f32| -> D2D_POINT_2F {
                let px = x + (offset_idx + i) as f32 * step_x;
                let norm = (val / max_v).clamp(0.0, 1.0);
                let py = y + h - norm * h;
                D2D_POINT_2F { x: px, y: py }
            };

            let first = pt_for(0, buf[0]);
            let base_y = y + h;

            fill_sink.BeginFigure(
                D2D_POINT_2F {
                    x: first.x,
                    y: base_y,
                },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            fill_sink.AddLine(first);
            line_sink.BeginFigure(first, D2D1_FIGURE_BEGIN_HOLLOW);

            for (i, &v) in buf[1..count].iter().enumerate() {
                let p = pt_for(i + 1, v);
                fill_sink.AddLine(p);
                line_sink.AddLine(p);
            }

            let last_x = x + (HISTORY_LEN - 1) as f32 * step_x;
            fill_sink.AddLine(D2D_POINT_2F {
                x: last_x,
                y: base_y,
            });
            fill_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            line_sink.EndFigure(D2D1_FIGURE_END_OPEN);

            let _ = fill_sink.Close();
            let _ = line_sink.Close();

            self.brush.SetColor(&D2D1_COLOR_F {
                r: color.r,
                g: color.g,
                b: color.b,
                a: 0.18,
            });
            self.rt.FillGeometry(&fill_geo, &self.brush, None);

            self.brush.SetColor(&color);
            self.rt
                .DrawGeometry(&line_geo, &self.brush, 1.4, Some(&self.spark_stroke));
        }
    }

    unsafe fn draw_compact(&self, metrics: &MetricsCollector, bg_alpha: f32) {
        let snap = &metrics.current;
        let x0 = SHADOW_PAD;
        let y0 = SHADOW_PAD;

        unsafe {
            self.draw_card_frame(x0, y0, COMPACT_W, COMPACT_H, 10.0, bg_alpha);

            let cy = y0;
            let ch = COMPACT_H;
            let mut cx = x0 + 10.0;

            let cpu_col = if snap.cpu_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_CPU
            };
            let gpu_col = if snap.gpu_available && snap.gpu_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_GPU
            };
            let mem_col = if snap.mem_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_MEM
            };

            // CPU + temp
            self.draw_dot(cx + 2.5, cy + ch * 0.5, 2.5, cpu_col);
            self.brush.SetColor(&COL_TEXT_MUTED);
            self.draw_text("C", &self.fmt_compact_label, cx + 8.0, cy, 10.0, ch);
            self.brush.SetColor(&if snap.cpu_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_TEXT_PRIMARY
            });
            self.draw_text(
                &format!("{:.0}%", snap.cpu_pct.round()),
                &self.fmt_compact_val_right,
                cx + 16.0,
                cy,
                28.0,
                ch,
            );
            self.brush.SetColor(&temp_color(snap.cpu_temp_c));
            self.draw_text(
                &format_temp_short(snap.cpu_temp_c),
                &self.fmt_compact_val_right,
                cx + 46.0,
                cy,
                24.0,
                ch,
            );
            cx += 76.0;
            self.draw_vsep(cx, cy + 8.0, cy + ch - 8.0);
            cx += 7.0;

            // GPU
            self.draw_dot(cx + 2.5, cy + ch * 0.5, 2.5, gpu_col);
            self.brush.SetColor(&COL_TEXT_MUTED);
            self.draw_text("G", &self.fmt_compact_label, cx + 8.0, cy, 10.0, ch);
            self.brush.SetColor(&if !snap.gpu_available {
                COL_TEXT_DIM
            } else if snap.gpu_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_TEXT_PRIMARY
            });
            let gpu_str = if snap.gpu_available {
                format!("{:.0}%", snap.gpu_pct.round())
            } else {
                "--%".to_string()
            };
            self.draw_text(&gpu_str, &self.fmt_compact_val_right, cx + 16.0, cy, 28.0, ch);
            cx += 50.0;
            self.draw_vsep(cx, cy + 8.0, cy + ch - 8.0);
            cx += 7.0;

            // MEM
            self.draw_dot(cx + 2.5, cy + ch * 0.5, 2.5, mem_col);
            self.brush.SetColor(&COL_TEXT_MUTED);
            self.draw_text("M", &self.fmt_compact_label, cx + 8.0, cy, 12.0, ch);
            self.brush.SetColor(&if snap.mem_pct >= 85.0 {
                COL_ALERT
            } else {
                COL_TEXT_PRIMARY
            });
            self.draw_text(
                &format!("{:.0}%", snap.mem_pct.round()),
                &self.fmt_compact_val_right,
                cx + 18.0,
                cy,
                28.0,
                ch,
            );
            cx += 52.0;
            self.draw_vsep(cx, cy + 8.0, cy + ch - 8.0);
            cx += 7.0;

            // NET ↑ / ↓
            self.brush.SetColor(&COL_UP);
            self.draw_text("↑", &self.fmt_compact_val, cx, cy, 9.0, ch);
            self.brush.SetColor(&COL_TEXT_PRIMARY);
            self.draw_text(
                &format_speed_short(snap.net_up_bps),
                &self.fmt_compact_val_right,
                cx + 9.0,
                cy,
                28.0,
                ch,
            );
            cx += 42.0;
            self.draw_text("↓", &self.fmt_compact_val, cx, cy, 9.0, ch);
            self.brush.SetColor(&COL_TEXT_PRIMARY);
            self.draw_text(
                &format_speed_short(snap.net_down_bps),
                &self.fmt_compact_val_right,
                cx + 9.0,
                cy,
                28.0,
                ch,
            );
            cx += 44.0;
            self.draw_vsep(cx, cy + 8.0, cy + ch - 8.0);
            cx += 7.0;

            // DISK R / W
            self.brush.SetColor(&COL_READ);
            self.draw_text("R", &self.fmt_compact_label, cx, cy, 9.0, ch);
            self.brush.SetColor(&COL_TEXT_PRIMARY);
            self.draw_text(
                &format_speed_short(snap.disk_read_bps),
                &self.fmt_compact_val_right,
                cx + 9.0,
                cy,
                28.0,
                ch,
            );
            cx += 42.0;
            self.brush.SetColor(&COL_WRITE);
            self.draw_text("W", &self.fmt_compact_label, cx, cy, 11.0, ch);
            self.brush.SetColor(&COL_TEXT_PRIMARY);
            self.draw_text(
                &format_speed_short(snap.disk_write_bps),
                &self.fmt_compact_val_right,
                cx + 11.0,
                cy,
                28.0,
                ch,
            );
        }
    }

    unsafe fn draw_dot(&self, cx: f32, cy: f32, r: f32, col: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&col);
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                &self.brush,
            );
        }
    }

    unsafe fn draw_vsep(&self, x: f32, y1: f32, y2: f32) {
        unsafe {
            self.brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.11));
            self.rt.DrawLine(
                D2D_POINT_2F { x, y: y1 },
                D2D_POINT_2F { x, y: y2 },
                &self.brush,
                1.0,
                None,
            );
        }
    }

    unsafe fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        let mut wide: [u16; 64] = [0; 64];
        let mut len = 0usize;
        for ch in text.encode_utf16() {
            if len >= wide.len() {
                break;
            }
            wide[len] = ch;
            len += 1;
        }
        let rect = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        unsafe {
            self.rt.DrawText(
                &wide[..len],
                fmt,
                &rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}
