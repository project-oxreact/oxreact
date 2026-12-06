// SPDX-License-Identifier: MIT
//! Native startup error dialog for unrecoverable graphics failures.

use std::fmt::Write as _;

use squark_gpu::GraphicsError;

/// Outcome of presenting a startup error dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogAction {
    /// The user dismissed the dialog.
    Close,
    /// The user copied the diagnostic report to the clipboard.
    CopyDetails,
    /// No dialog was shown (automated run, no display server, or GUI backend unavailable).
    Skipped,
}

/// Structured, human-readable content for the graphics startup error dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorDialogContent {
    pub app_name: String,
    pub title: String,
    pub headline: String,
    pub advice: String,
    pub attempts: Vec<String>,
    pub details: String,
}

impl ErrorDialogContent {
    pub fn from_graphics_error(app_name: &str, error: &GraphicsError) -> Self {
        let app_name = if app_name.trim().is_empty() {
            "Strange Quark".to_owned()
        } else {
            app_name.to_owned()
        };
        let title = format!("{app_name} — Graphics Error");
        let headline = format!("{app_name} could not initialize graphics rendering.");
        let advice = error.actionable_advice().to_owned();
        let attempts = if error.attempts.is_empty() {
            vec!["No graphics backends were available.".to_owned()]
        } else {
            error
                .attempts
                .iter()
                .map(|attempt| {
                    let mut line = String::new();
                    match (attempt.backend, attempt.tier) {
                        (Some(backend), Some(tier)) => {
                            let _ = write!(line, "{backend} ({})", tier.name());
                        }
                        (Some(backend), None) => {
                            let _ = write!(line, "{backend}");
                        }
                        (None, _) => {
                            line.push_str("Configuration");
                        }
                    }
                    if let Some(name) = &attempt.adapter_name {
                        let _ = write!(line, " — {name}");
                    }
                    let _ = write!(line, ": {} ({})", attempt.reason, attempt.stage);
                    line
                })
                .collect()
        };
        let details = error.diagnostic_report(&app_name);
        Self {
            app_name,
            title,
            headline,
            advice,
            attempts,
            details,
        }
    }

    /// Plain-text body combining headline, actionable advice, and backend attempts.
    pub fn plain_body(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}\n", self.headline);
        let _ = writeln!(out, "{}\n", self.advice);
        let _ = writeln!(out, "Attempted graphics backends:");
        for line in &self.attempts {
            let _ = writeln!(out, "  • {line}");
        }
        out.trim_end().to_owned()
    }
}

/// Abstraction over platform dialog presentation so tests can observe dialog
/// invocations without opening an OS window.
pub trait DialogPresenter {
    fn show(&self, content: &ErrorDialogContent) -> DialogAction;
}

/// Present a graphics startup error dialog when running interactively.
pub fn present_graphics_error(
    app_name: &str,
    error: &GraphicsError,
    automated: bool,
) -> DialogAction {
    present_graphics_error_with(app_name, error, automated, &SystemDialogPresenter)
}

/// Present a graphics startup error dialog using `presenter`, skipping when
/// `automated` is true so headless/CI runs never hang on a modal dialog.
pub fn present_graphics_error_with(
    app_name: &str,
    error: &GraphicsError,
    automated: bool,
    presenter: &dyn DialogPresenter,
) -> DialogAction {
    if automated {
        return DialogAction::Skipped;
    }
    let content = ErrorDialogContent::from_graphics_error(app_name, error);
    presenter.show(&content)
}

#[derive(Debug, Default)]
struct SystemDialogPresenter;

impl DialogPresenter for SystemDialogPresenter {
    fn show(&self, content: &ErrorDialogContent) -> DialogAction {
        show_platform_dialog(content)
    }
}

fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "linux")]
    if copy_linux_clipboard_tool(text) {
        return true;
    }
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.to_owned()))
        .is_ok()
}

#[cfg(any(target_os = "macos", windows, test))]
fn rfd_dialog_requests_copy(result: &rfd::MessageDialogResult, copy_label: &str) -> bool {
    match result {
        rfd::MessageDialogResult::Ok | rfd::MessageDialogResult::Yes => true,
        rfd::MessageDialogResult::Custom(label) => label == copy_label,
        rfd::MessageDialogResult::No | rfd::MessageDialogResult::Cancel => false,
    }
}

#[cfg(target_os = "macos")]
fn show_platform_dialog(content: &ErrorDialogContent) -> DialogAction {
    const COPY_LABEL: &str = "Copy details";
    let body = content.plain_body();
    let result = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(&content.title)
        .set_description(&body)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            COPY_LABEL.to_owned(),
            "Close".to_owned(),
        ))
        .show();
    if rfd_dialog_requests_copy(&result, COPY_LABEL) {
        let _ = copy_to_clipboard(&content.details);
        DialogAction::CopyDetails
    } else {
        DialogAction::Close
    }
}

#[cfg(windows)]
fn show_platform_dialog(content: &ErrorDialogContent) -> DialogAction {
    let body = format!(
        "{}\n\nCopy the full diagnostic report to the clipboard?",
        content.plain_body()
    );
    let result = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(&content.title)
        .set_description(&body)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    if rfd_dialog_requests_copy(&result, "Copy details") {
        let _ = copy_to_clipboard(&content.details);
        DialogAction::CopyDetails
    } else {
        DialogAction::Close
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux_cpu_dialog::LinuxCpuDialog;

#[cfg(target_os = "linux")]
pub(crate) fn try_external_linux_dialog(content: &ErrorDialogContent) -> Option<DialogAction> {
    if !has_linux_display() {
        return Some(DialogAction::Skipped);
    }
    if let Some(action) = try_zenity(content) {
        return Some(action);
    }
    if let Some(action) = try_kdialog(content) {
        return Some(action);
    }
    None
}

#[cfg(target_os = "linux")]
fn show_platform_dialog(content: &ErrorDialogContent) -> DialogAction {
    if let Some(action) = try_external_linux_dialog(content) {
        return action;
    }
    linux_cpu_dialog::show(content)
}

#[cfg(target_os = "linux")]
pub(crate) fn has_linux_display() -> bool {
    let non_empty = |key: &str| std::env::var_os(key).is_some_and(|value| !value.is_empty());
    non_empty("WAYLAND_DISPLAY") || non_empty("DISPLAY")
}

#[cfg(target_os = "linux")]
fn copy_linux_clipboard_tool(text: &str) -> bool {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let candidates: &[(&str, &[&str])] =
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
            &[
                ("wl-copy", &[]),
                ("xclip", &["-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
            ]
        } else {
            &[
                ("xclip", &["-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
                ("wl-copy", &[]),
            ]
        };

    for (program, args) in candidates {
        let Ok(mut child) = Command::new(program)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if child.wait().is_ok_and(|status| status.success()) {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn escape_pango_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn try_zenity(content: &ErrorDialogContent) -> Option<DialogAction> {
    use std::process::Command;

    const COPY_LABEL: &str = "Copy details";
    let body = escape_pango_markup(&content.plain_body());
    let output = Command::new("zenity")
        .args([
            "--error",
            "--no-wrap",
            "--width=560",
            "--ok-label=Close",
            "--extra-button",
            COPY_LABEL,
            "--title",
            &content.title,
            "--text",
            &body,
        ])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim() == COPY_LABEL {
        let _ = copy_to_clipboard(&content.details);
        Some(DialogAction::CopyDetails)
    } else {
        Some(DialogAction::Close)
    }
}

#[cfg(target_os = "linux")]
fn try_kdialog(content: &ErrorDialogContent) -> Option<DialogAction> {
    use std::process::Command;

    let body = format!(
        "{}\n\nCopy full diagnostic details to the clipboard?",
        content.plain_body()
    );
    let status = Command::new("kdialog")
        .args([
            "--title",
            &content.title,
            "--yes-label",
            "Copy details",
            "--no-label",
            "Close",
            "--warningyesno",
            &body,
        ])
        .status()
        .ok()?;
    if status.success() {
        let _ = copy_to_clipboard(&content.details);
        Some(DialogAction::CopyDetails)
    } else {
        Some(DialogAction::Close)
    }
}

#[cfg(target_os = "linux")]
mod linux_cpu_dialog {
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use parley::{FontContext, GenericFamily, Layout, LayoutContext, PositionedLayoutItem};
    use swash::scale::{Render, ScaleContext, Source, StrikeWith, image::Content};
    use swash::zeno::Format;
    use winit::{
        application::ApplicationHandler,
        dpi::{LogicalSize, PhysicalPosition},
        event::{ElementState, KeyEvent, MouseButton, WindowEvent},
        event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
        keyboard::{Key, ModifiersState, NamedKey},
        window::{Window, WindowId},
    };

    use super::{DialogAction, ErrorDialogContent, copy_linux_clipboard_tool};

    const LOGICAL_WIDTH: u32 = 620;
    const LOGICAL_HEIGHT: u32 = 430;

    // 0x00RRGGBB colors for softbuffer's pixel format.
    const BG_COLOR: u32 = 0xF8_FA_FC;
    const ACCENT_RED: u32 = 0xDC_26_26;
    const TEXT_PRIMARY: u32 = 0x0F_17_2A;
    const TEXT_SECONDARY: u32 = 0x33_41_55;
    const PANEL_BG: u32 = 0xF1_F5_F9;
    const PANEL_BORDER: u32 = 0xCB_D5_E1;
    const BTN_CLOSE_BG: u32 = 0x0F_17_2A;
    const BTN_CLOSE_HOVER: u32 = 0x1E_29_3B;
    const BTN_CLOSE_TEXT: u32 = 0xFF_FF_FF;
    const BTN_COPY_BG: u32 = 0xFF_FF_FF;
    const BTN_COPY_HOVER: u32 = 0xE2_E8_F0;
    const BTN_COPY_BORDER: u32 = 0x94_A3_B8;
    const COPIED_GREEN: u32 = 0x15_80_3D;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) struct Rect {
        pub x: i32,
        pub y: i32,
        pub width: i32,
        pub height: i32,
    }

    impl Rect {
        fn contains(self, px: f64, py: f64) -> bool {
            let x = px as i32;
            let y = py as i32;
            x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub(super) struct Buttons {
        pub copy: Rect,
        pub close: Rect,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Hovered {
        None,
        Copy,
        Close,
    }

    struct TextSpec {
        font_size: f32,
        scale: f32,
        max_width: f32,
        bold: bool,
        monospace: bool,
        color: u32,
    }

    struct SurfaceBuffer<'a> {
        pixels: &'a mut [u32],
        width: usize,
        height: usize,
        scale: f32,
    }

    struct CpuRenderer {
        font_cx: FontContext,
        layout_cx: LayoutContext<[u8; 4]>,
        scale_cx: ScaleContext,
    }

    impl CpuRenderer {
        fn new() -> Self {
            Self {
                font_cx: FontContext::new(),
                layout_cx: LayoutContext::new(),
                scale_cx: ScaleContext::new(),
            }
        }

        fn layout_text(&mut self, text: &str, spec: TextSpec) -> Layout<[u8; 4]> {
            let brush = [
                ((spec.color >> 16) & 0xFF) as u8,
                ((spec.color >> 8) & 0xFF) as u8,
                (spec.color & 0xFF) as u8,
                0xFF,
            ];
            let mut builder =
                self.layout_cx
                    .ranged_builder(&mut self.font_cx, text, spec.scale, true);
            builder.push_default(parley::StyleProperty::FontSize(spec.font_size));
            builder.push_default(parley::StyleProperty::Brush(brush));
            if spec.bold {
                builder.push_default(parley::StyleProperty::FontWeight(
                    parley::FontWeight::SEMI_BOLD,
                ));
            }
            let family = if spec.monospace {
                GenericFamily::Monospace
            } else {
                GenericFamily::SansSerif
            };
            builder.push_default(parley::StyleProperty::FontFamily(
                parley::FontFamily::Single(parley::FontFamilyName::Generic(family)),
            ));
            let mut layout = builder.build(text);
            layout.break_all_lines(Some(spec.max_width));
            layout
        }

        pub(super) fn draw(
            &mut self,
            surface: &mut SurfaceBuffer<'_>,
            content: &ErrorDialogContent,
            hovered: Hovered,
            copied: bool,
        ) -> Buttons {
            let width = surface.width;
            let height = surface.height;
            let scale = surface.scale;
            let pixels = &mut *surface.pixels;
            pixels.fill(BG_COLOR);
            let s = |logical: f32| -> i32 { (logical * scale).round() as i32 };
            let pad = s(24.0);
            let inner_w = (width as i32 - pad * 2).max(1);

            // Top accent stripe.
            fill_rect(
                pixels,
                width,
                height,
                Rect {
                    x: 0,
                    y: 0,
                    width: width as i32,
                    height: s(5.0).max(2),
                },
                ACCENT_RED,
            );

            let mut cursor_y = pad + s(4.0);

            // Headline.
            let headline = self.layout_text(
                &content.headline,
                TextSpec {
                    font_size: 17.0,
                    scale,
                    max_width: inner_w as f32,
                    bold: true,
                    monospace: false,
                    color: TEXT_PRIMARY,
                },
            );
            self.rasterize_layout(pixels, width, height, pad, cursor_y, &headline);
            cursor_y += headline.height().ceil() as i32 + s(10.0);

            // Actionable advice.
            let advice = self.layout_text(
                &content.advice,
                TextSpec {
                    font_size: 13.5,
                    scale,
                    max_width: inner_w as f32,
                    bold: false,
                    monospace: false,
                    color: TEXT_SECONDARY,
                },
            );
            self.rasterize_layout(pixels, width, height, pad, cursor_y, &advice);
            cursor_y += advice.height().ceil() as i32 + s(16.0);

            // Bottom button row geometry.
            let btn_h = s(36.0);
            let btn_gap = s(12.0);
            let close_w = s(96.0);
            let copy_w = s(136.0);
            let btn_y = (height as i32 - pad - btn_h).max(cursor_y + s(40.0));
            let close_rect = Rect {
                x: (width as i32 - pad - close_w).max(pad),
                y: btn_y,
                width: close_w,
                height: btn_h,
            };
            let copy_rect = Rect {
                x: (close_rect.x - btn_gap - copy_w).max(pad),
                y: btn_y,
                width: copy_w,
                height: btn_h,
            };

            // Diagnostic panel between advice and buttons.
            let panel_h = (btn_y - s(16.0) - cursor_y).max(s(64.0));
            let panel = Rect {
                x: pad,
                y: cursor_y,
                width: inner_w,
                height: panel_h,
            };
            fill_rect(pixels, width, height, panel, PANEL_BG);
            stroke_rect(pixels, width, height, panel, s(1.0).max(1), PANEL_BORDER);

            let panel_pad = s(12.0);
            let mut details_text = String::from("Attempted graphics backends:\n");
            for attempt in &content.attempts {
                details_text.push_str("• ");
                details_text.push_str(attempt);
                details_text.push('\n');
            }
            let details_layout = self.layout_text(
                details_text.trim_end(),
                TextSpec {
                    font_size: 12.0,
                    scale,
                    max_width: (panel.width - panel_pad * 2).max(1) as f32,
                    bold: false,
                    monospace: true,
                    color: TEXT_SECONDARY,
                },
            );
            self.rasterize_layout_clipped(
                pixels,
                width,
                height,
                panel.x + panel_pad,
                panel.y + panel_pad,
                &details_layout,
                Rect {
                    x: panel.x + 1,
                    y: panel.y + 1,
                    width: (panel.width - 2).max(0),
                    height: (panel.height - 2).max(0),
                },
            );

            // Status hint on the left of the button row.
            let hint_text = if copied {
                "Diagnostic details copied to clipboard."
            } else {
                "Press C to copy details, Esc to close."
            };
            let hint_color = if copied { COPIED_GREEN } else { TEXT_SECONDARY };
            let hint_max_w = (copy_rect.x - pad - s(12.0)).max(s(80.0));
            let hint_layout = self.layout_text(
                hint_text,
                TextSpec {
                    font_size: 12.0,
                    scale,
                    max_width: hint_max_w as f32,
                    bold: copied,
                    monospace: false,
                    color: hint_color,
                },
            );
            let hint_y = btn_y + (btn_h - hint_layout.height().ceil() as i32) / 2;
            self.rasterize_layout(pixels, width, height, pad, hint_y, &hint_layout);

            // Copy details button.
            let copy_bg = if hovered == Hovered::Copy {
                BTN_COPY_HOVER
            } else {
                BTN_COPY_BG
            };
            fill_rect(pixels, width, height, copy_rect, copy_bg);
            stroke_rect(
                pixels,
                width,
                height,
                copy_rect,
                s(1.0).max(1),
                BTN_COPY_BORDER,
            );
            let copy_label = if copied { "Copied!" } else { "Copy details" };
            let copy_text_color = if copied { COPIED_GREEN } else { TEXT_PRIMARY };
            let copy_text = self.layout_text(
                copy_label,
                TextSpec {
                    font_size: 13.0,
                    scale,
                    max_width: copy_rect.width as f32,
                    bold: true,
                    monospace: false,
                    color: copy_text_color,
                },
            );
            let copy_tx = copy_rect.x + (copy_rect.width - copy_text.width().ceil() as i32) / 2;
            let copy_ty = copy_rect.y + (copy_rect.height - copy_text.height().ceil() as i32) / 2;
            self.rasterize_layout(pixels, width, height, copy_tx, copy_ty, &copy_text);

            // Close button.
            let close_bg = if hovered == Hovered::Close {
                BTN_CLOSE_HOVER
            } else {
                BTN_CLOSE_BG
            };
            fill_rect(pixels, width, height, close_rect, close_bg);
            let close_text = self.layout_text(
                "Close",
                TextSpec {
                    font_size: 13.0,
                    scale,
                    max_width: close_rect.width as f32,
                    bold: true,
                    monospace: false,
                    color: BTN_CLOSE_TEXT,
                },
            );
            let close_tx = close_rect.x + (close_rect.width - close_text.width().ceil() as i32) / 2;
            let close_ty =
                close_rect.y + (close_rect.height - close_text.height().ceil() as i32) / 2;
            self.rasterize_layout(pixels, width, height, close_tx, close_ty, &close_text);

            Buttons {
                copy: copy_rect,
                close: close_rect,
            }
        }

        fn rasterize_layout(
            &mut self,
            pixels: &mut [u32],
            width: usize,
            height: usize,
            origin_x: i32,
            origin_y: i32,
            layout: &Layout<[u8; 4]>,
        ) {
            self.rasterize_layout_clipped(
                pixels,
                width,
                height,
                origin_x,
                origin_y,
                layout,
                Rect {
                    x: 0,
                    y: 0,
                    width: width as i32,
                    height: height as i32,
                },
            );
        }

        #[allow(clippy::too_many_arguments)]
        fn rasterize_layout_clipped(
            &mut self,
            pixels: &mut [u32],
            width: usize,
            height: usize,
            origin_x: i32,
            origin_y: i32,
            layout: &Layout<[u8; 4]>,
            clip: Rect,
        ) {
            for line in layout.lines() {
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                        continue;
                    };
                    let color = glyph_run.style().brush;
                    let run = glyph_run.run();
                    let font = run.font();
                    let Some(font_ref) =
                        swash::FontRef::from_index(font.data.as_ref(), font.index as usize)
                    else {
                        continue;
                    };
                    let mut scaler = self
                        .scale_cx
                        .builder(font_ref)
                        .size(run.font_size())
                        .hint(true)
                        .normalized_coords(run.normalized_coords().iter().map(|c| c.to_bits()))
                        .build();
                    let mut x = glyph_run.offset();
                    let y = glyph_run.baseline();
                    for glyph in glyph_run.glyphs() {
                        let gx = origin_x + (x + glyph.x).round() as i32;
                        let gy = origin_y + (y + glyph.y).round() as i32;
                        x += glyph.advance;
                        let Ok(glyph_id) = u16::try_from(glyph.id) else {
                            continue;
                        };
                        let Some(image) =
                            Render::new(&[Source::Outline, Source::Bitmap(StrikeWith::BestFit)])
                                .format(Format::Alpha)
                                .render(&mut scaler, glyph_id)
                        else {
                            continue;
                        };
                        let placement = image.placement;
                        let left = gx + placement.left;
                        let top = gy - placement.top;
                        let gw = placement.width as usize;
                        let gh = placement.height as usize;
                        match image.content {
                            Content::Mask => {
                                for row in 0..gh {
                                    let py = top + row as i32;
                                    if py < clip.y
                                        || py >= clip.y + clip.height
                                        || py < 0
                                        || py >= height as i32
                                    {
                                        continue;
                                    }
                                    for col in 0..gw {
                                        let px = left + col as i32;
                                        if px < clip.x
                                            || px >= clip.x + clip.width
                                            || px < 0
                                            || px >= width as i32
                                        {
                                            continue;
                                        }
                                        let alpha = image.data[row * gw + col];
                                        if alpha == 0 {
                                            continue;
                                        }
                                        blend_pixel(
                                            &mut pixels[py as usize * width + px as usize],
                                            color,
                                            alpha,
                                        );
                                    }
                                }
                            }
                            Content::Color | Content::SubpixelMask => {
                                for row in 0..gh {
                                    let py = top + row as i32;
                                    if py < clip.y
                                        || py >= clip.y + clip.height
                                        || py < 0
                                        || py >= height as i32
                                    {
                                        continue;
                                    }
                                    for col in 0..gw {
                                        let px = left + col as i32;
                                        if px < clip.x
                                            || px >= clip.x + clip.width
                                            || px < 0
                                            || px >= width as i32
                                        {
                                            continue;
                                        }
                                        let idx = (row * gw + col) * 4;
                                        if idx + 3 >= image.data.len() {
                                            continue;
                                        }
                                        let alpha = image.data[idx + 3];
                                        if alpha == 0 {
                                            continue;
                                        }
                                        blend_pixel(
                                            &mut pixels[py as usize * width + px as usize],
                                            color,
                                            alpha,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn blend_pixel(dst: &mut u32, src: [u8; 4], alpha: u8) {
        let a = u32::from(alpha);
        let inv = 255 - a;
        let dr = (*dst >> 16) & 0xFF;
        let dg = (*dst >> 8) & 0xFF;
        let db = *dst & 0xFF;
        let r = (u32::from(src[0]) * a + dr * inv + 127) / 255;
        let g = (u32::from(src[1]) * a + dg * inv + 127) / 255;
        let b = (u32::from(src[2]) * a + db * inv + 127) / 255;
        *dst = (r << 16) | (g << 8) | b;
    }

    fn fill_rect(pixels: &mut [u32], width: usize, height: usize, rect: Rect, color: u32) {
        let x0 = rect.x.max(0).min(width as i32) as usize;
        let y0 = rect.y.max(0).min(height as i32) as usize;
        let x1 = (rect.x + rect.width).max(0).min(width as i32) as usize;
        let y1 = (rect.y + rect.height).max(0).min(height as i32) as usize;
        for y in y0..y1 {
            let row = &mut pixels[y * width + x0..y * width + x1];
            row.fill(color);
        }
    }

    fn stroke_rect(
        pixels: &mut [u32],
        width: usize,
        height: usize,
        rect: Rect,
        thickness: i32,
        color: u32,
    ) {
        fill_rect(
            pixels,
            width,
            height,
            Rect {
                height: thickness,
                ..rect
            },
            color,
        );
        fill_rect(
            pixels,
            width,
            height,
            Rect {
                y: rect.y + rect.height - thickness,
                height: thickness,
                ..rect
            },
            color,
        );
        fill_rect(
            pixels,
            width,
            height,
            Rect {
                width: thickness,
                ..rect
            },
            color,
        );
        fill_rect(
            pixels,
            width,
            height,
            Rect {
                x: rect.x + rect.width - thickness,
                width: thickness,
                ..rect
            },
            color,
        );
    }

    /// CPU-rendered startup error dialog window driven on an active winit
    /// event loop. Reusing the host's event loop avoids winit's one-loop-per-
    /// process restriction after a windowed GPU startup failure.
    pub(crate) struct LinuxCpuDialog {
        content: ErrorDialogContent,
        renderer: CpuRenderer,
        window: Arc<Window>,
        surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
        buttons: Buttons,
        cursor: Option<PhysicalPosition<f64>>,
        hovered: Hovered,
        modifiers: ModifiersState,
        copied: bool,
        clipboard: Option<arboard::Clipboard>,
        action: DialogAction,
    }

    impl LinuxCpuDialog {
        pub(crate) fn open(
            event_loop: &ActiveEventLoop,
            content: ErrorDialogContent,
        ) -> Option<Self> {
            let attrs = Window::default_attributes()
                .with_title(&content.title)
                .with_inner_size(LogicalSize::new(LOGICAL_WIDTH, LOGICAL_HEIGHT))
                .with_min_inner_size(LogicalSize::new(420, 300));
            let window = Arc::new(event_loop.create_window(attrs).ok()?);
            let context = softbuffer::Context::new(Arc::clone(&window)).ok()?;
            let surface = softbuffer::Surface::new(&context, Arc::clone(&window)).ok()?;
            window.request_redraw();
            Some(Self {
                content,
                renderer: CpuRenderer::new(),
                window,
                surface,
                buttons: Buttons::default(),
                cursor: None,
                hovered: Hovered::None,
                modifiers: ModifiersState::empty(),
                copied: false,
                clipboard: None,
                action: DialogAction::Close,
            })
        }

        pub(crate) fn window_id(&self) -> WindowId {
            self.window.id()
        }

        fn copy_details(&mut self) {
            let tool_ok = copy_linux_clipboard_tool(&self.content.details);
            if !tool_ok {
                if self.clipboard.is_none() {
                    self.clipboard = arboard::Clipboard::new().ok();
                }
                if let Some(cb) = &mut self.clipboard {
                    let _ = cb.set_text(self.content.details.clone());
                }
            }
            self.copied = true;
            self.action = DialogAction::CopyDetails;
            self.window.request_redraw();
        }

        fn redraw(&mut self) {
            let size = self.window.inner_size();
            let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
            else {
                return;
            };
            if self.surface.resize(w, h).is_err() {
                return;
            }
            let Ok(mut buffer) = self.surface.buffer_mut() else {
                return;
            };
            let scale = self.window.scale_factor() as f32;
            let mut canvas = SurfaceBuffer {
                pixels: &mut buffer,
                width: w.get() as usize,
                height: h.get() as usize,
                scale,
            };
            self.buttons =
                self.renderer
                    .draw(&mut canvas, &self.content, self.hovered, self.copied);
            let _ = buffer.present();
        }

        pub(crate) fn window_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
            match event {
                WindowEvent::CloseRequested => {
                    event_loop.exit();
                }
                WindowEvent::RedrawRequested => self.redraw(),
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    self.window.request_redraw();
                }
                WindowEvent::ModifiersChanged(modifiers) => {
                    self.modifiers = modifiers.state();
                }
                WindowEvent::CursorMoved { position, .. } => {
                    self.cursor = Some(position);
                    let next = if self.buttons.copy.contains(position.x, position.y) {
                        Hovered::Copy
                    } else if self.buttons.close.contains(position.x, position.y) {
                        Hovered::Close
                    } else {
                        Hovered::None
                    };
                    if next != self.hovered {
                        self.hovered = next;
                        self.window.request_redraw();
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button: MouseButton::Left,
                    ..
                } => {
                    if let Some(pos) = self.cursor {
                        if self.buttons.copy.contains(pos.x, pos.y) {
                            self.copy_details();
                        } else if self.buttons.close.contains(pos.x, pos.y) {
                            event_loop.exit();
                        }
                    }
                }
                WindowEvent::KeyboardInput {
                    event:
                        KeyEvent {
                            logical_key,
                            state: ElementState::Pressed,
                            ..
                        },
                    ..
                } => match logical_key {
                    Key::Named(NamedKey::Escape | NamedKey::Enter) => event_loop.exit(),
                    Key::Character(ref ch)
                        if ch.eq_ignore_ascii_case("c")
                            && (self.modifiers.is_empty() || self.modifiers.control_key()) =>
                    {
                        self.copy_details();
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    struct StandaloneDialogApp {
        content: Option<ErrorDialogContent>,
        dialog: Option<LinuxCpuDialog>,
        action: DialogAction,
    }

    impl ApplicationHandler for StandaloneDialogApp {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.dialog.is_some() {
                return;
            }
            let Some(content) = self.content.take() else {
                event_loop.exit();
                return;
            };
            match LinuxCpuDialog::open(event_loop, content) {
                Some(dialog) => self.dialog = Some(dialog),
                None => {
                    self.action = DialogAction::Skipped;
                    event_loop.exit();
                }
            }
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            _id: WindowId,
            event: WindowEvent,
        ) {
            if let Some(dialog) = &mut self.dialog {
                dialog.window_event(event_loop, event);
                self.action = dialog.action;
            }
        }
    }

    pub(super) fn show(content: &ErrorDialogContent) -> DialogAction {
        let Ok(event_loop) = EventLoop::new() else {
            return DialogAction::Skipped;
        };
        event_loop.set_control_flow(ControlFlow::Wait);
        let mut app = StandaloneDialogApp {
            content: Some(content.clone()),
            dialog: None,
            action: DialogAction::Close,
        };
        if event_loop.run_app(&mut app).is_err() {
            return DialogAction::Skipped;
        }
        app.action
    }

    #[cfg(test)]
    pub(super) fn render_offscreen(
        content: &ErrorDialogContent,
        width: usize,
        height: usize,
        scale: f32,
    ) -> (Vec<u32>, Buttons) {
        let mut renderer = CpuRenderer::new();
        let mut pixels = vec![0u32; width * height];
        let mut canvas = SurfaceBuffer {
            pixels: &mut pixels,
            width,
            height,
            scale,
        };
        let buttons = renderer.draw(&mut canvas, content, Hovered::None, false);
        (pixels, buttons)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use squark_gpu::{
        AdapterPreference, BackendAttempt, BackendKind, BackendOverride, FailureStage,
        GpuSelectionConfig, TargetPlatform,
    };

    use super::*;

    fn sample_error() -> GraphicsError {
        GraphicsError {
            platform: TargetPlatform::Linux,
            config: GpuSelectionConfig {
                preference: AdapterPreference::Auto,
                backend: BackendOverride::None,
            },
            attempts: vec![
                BackendAttempt {
                    backend: Some(BackendKind::Vulkan),
                    tier: Some(squark_gpu::AdapterTier::Hardware),
                    adapter_name: Some("Test GPU".into()),
                    device_type: None,
                    driver: None,
                    stage: FailureStage::Device,
                    reason: "driver rejected device creation".into(),
                },
                BackendAttempt {
                    backend: None,
                    tier: None,
                    adapter_name: None,
                    device_type: None,
                    driver: None,
                    stage: FailureStage::Config,
                    reason: "GPU backends disabled by configuration (none)".into(),
                },
            ],
        }
    }

    struct RecordingPresenter {
        seen: RefCell<Vec<ErrorDialogContent>>,
        reply: DialogAction,
    }

    impl DialogPresenter for RecordingPresenter {
        fn show(&self, content: &ErrorDialogContent) -> DialogAction {
            self.seen.borrow_mut().push(content.clone());
            self.reply
        }
    }

    #[test]
    fn formats_graphics_error_with_title_advice_and_copyable_details() {
        let content = ErrorDialogContent::from_graphics_error("Excalidraw", &sample_error());
        assert_eq!(content.title, "Excalidraw — Graphics Error");
        assert!(content.headline.contains("Excalidraw"));
        assert!(!content.advice.is_empty());
        assert_eq!(content.attempts.len(), 2);
        assert!(content.attempts[0].contains("Vulkan (hardware) — Test GPU"));
        assert!(content.details.contains("Excalidraw"));
        assert!(
            content
                .plain_body()
                .contains("Attempted graphics backends:")
        );
    }

    #[test]
    fn presenter_runs_for_interactive_and_skips_for_automated_runs() {
        let err = sample_error();
        let presenter = RecordingPresenter {
            seen: RefCell::new(Vec::new()),
            reply: DialogAction::CopyDetails,
        };

        assert_eq!(
            present_graphics_error_with("MyApp", &err, true, &presenter),
            DialogAction::Skipped
        );
        assert!(presenter.seen.borrow().is_empty());

        assert_eq!(
            present_graphics_error_with("MyApp", &err, false, &presenter),
            DialogAction::CopyDetails
        );
        let seen = presenter.seen.borrow();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].title, "MyApp — Graphics Error");
    }

    #[test]
    fn rfd_dialog_result_triggers_copy_only_for_copy_button_or_yes() {
        assert!(rfd_dialog_requests_copy(
            &rfd::MessageDialogResult::Custom("Copy details".into()),
            "Copy details",
        ));
        assert!(!rfd_dialog_requests_copy(
            &rfd::MessageDialogResult::Custom("Close".into()),
            "Copy details",
        ));
        assert!(rfd_dialog_requests_copy(
            &rfd::MessageDialogResult::Yes,
            "Copy details",
        ));
        assert!(rfd_dialog_requests_copy(
            &rfd::MessageDialogResult::Ok,
            "Copy details",
        ));
        assert!(!rfd_dialog_requests_copy(
            &rfd::MessageDialogResult::No,
            "Copy details",
        ));
        assert!(!rfd_dialog_requests_copy(
            &rfd::MessageDialogResult::Cancel,
            "Copy details",
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pango_markup_escapes_special_characters() {
        assert_eq!(
            escape_pango_markup("a < b & c > d"),
            "a &lt; b &amp; c &gt; d"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cpu_dialog_renders_buttons_and_content_without_display_server() {
        let content = ErrorDialogContent::from_graphics_error("Excalidraw", &sample_error());
        let (pixels, buttons) = linux_cpu_dialog::render_offscreen(&content, 620, 430, 1.0);
        assert!(buttons.copy.width > 0 && buttons.copy.height > 0);
        assert!(buttons.close.width > 0 && buttons.close.height > 0);
        assert!(buttons.copy.x + buttons.copy.width < buttons.close.x);
        // Verify non-uniform rendering (background, accent bar, panel, buttons, text).
        let first = pixels[0];
        assert!(pixels.iter().any(|&p| p != first));
    }
}
