//! Optional macOS text rendering for terminals supporting iTerm2 inline images.
//! Keep ANSI as the source of truth for positions, styles, selection and hit-testing.
use crate::{Color, Panel, View, terminal::width};
use base64::{Engine, engine::general_purpose::STANDARD};
use core_foundation::{
    attributed_string::CFMutableAttributedString,
    base::{CFRange, TCFType},
    boolean::CFBoolean,
    string::CFString,
};
use core_graphics::{
    base::kCGImageAlphaPremultipliedLast,
    color_space::CGColorSpace,
    context::CGContext,
    geometry::{CGPoint, CGRect, CGSize},
};
use core_text::{
    font::{self, CTFont},
    line::CTLine,
    string_attributes::{kCTFontAttributeName, kCTForegroundColorFromContextAttributeName},
};
use serde_json::Value;
use std::{collections::HashMap, env, fmt::Write, fs, path::PathBuf};

// Two samples per logical pixel in the 10 x 20 terminal cell.
const W: usize = 20;
const H: usize = 40;

fn supported() -> bool {
    if env::var_os("TMUX").is_some() || env::var_os("STY").is_some() {
        return false;
    }
    match env::var("TERM_PROGRAM").as_deref() {
        Ok("iTerm.app" | "WezTerm") => true,
        Err(_) => env::var("LC_TERMINAL").as_deref() == Ok("iTerm2"),
        _ => false,
    }
}

fn load(name: &str, size: f64) -> Option<CTFont> {
    if name.contains('/') {
        let path = match name.strip_prefix("~/") {
            Some(rel) => PathBuf::from(env::var_os("HOME")?).join(rel),
            None => PathBuf::from(name),
        };
        if !path.is_absolute() || !path.is_file() || path.metadata().ok()?.len() > 32 * 1024 * 1024
        {
            return None;
        }
        let font = font::new_from_buffer(&fs::read(path).ok()?).ok()?;
        return Some(font.clone_with_font_size(size));
    }
    let font = font::new_from_name(name, size).ok()?;
    // Core Text can silently substitute the system font for an unknown name.
    [
        font.family_name(),
        font.postscript_name(),
        font.display_name(),
    ]
    .iter()
    .any(|candidate| candidate.eq_ignore_ascii_case(name))
    .then_some(font)
}

#[derive(Default)]
pub struct Renderer {
    faces: HashMap<&'static str, CTFont>,
    previous: Option<Snapshot>,
    pub warning: Option<String>,
}

#[derive(Default, Clone, PartialEq)]
struct Cell {
    text: String,
    fg: Color,
    bg: Color,
    width: u8,
    cursor: bool,
}

struct Snapshot {
    frame: Frame,
    layout: (usize, usize, usize),
    view: View,
    panel: Option<Panel>,
}

pub struct Frame {
    cols: usize,
    cells: Vec<Cell>,
    pending: Option<(usize, usize, usize, Color, Color)>,
}

impl Frame {
    // At each style change consume the previous run before the next ANSI escape.
    pub fn finish(&mut self, data: &str) {
        let Some((offset, mut x, y, fg, bg)) = self.pending.take() else {
            return;
        };
        let Some(row) = self.cells.chunks_mut(self.cols).nth(y) else {
            return;
        };
        let mut last = x;
        for c in data[offset..].chars() {
            let n = width(c);
            if n == 0 {
                if let Some(cell) = row.get_mut(last) {
                    cell.text.push(c);
                }
                continue;
            }
            if x + n > row.len() {
                break;
            }
            let cell = &mut row[x];
            cell.text.clear();
            if c != ' ' {
                cell.text.push(c);
            }
            cell.fg = fg;
            cell.bg = bg;
            cell.width = n as u8;
            for cell in &mut row[x + 1..x + n] {
                *cell = Cell {
                    bg,
                    ..Cell::default()
                };
            }
            last = x;
            x += n;
        }
    }

    pub fn start(&mut self, offset: usize, x: usize, y: usize, fg: Color, bg: Color) {
        self.pending = Some((offset, x, y, fg, bg));
    }
}

impl Renderer {
    pub fn new(settings: &Value) -> Self {
        let mut renderer = Self::default();
        for pane in ["editor", "explorer", "git", "terminal", "docker"] {
            let spec = &settings[pane];
            if spec["family"].is_null() && spec["size"].is_null() {
                continue;
            }
            if !supported() {
                renderer.warning =
                    Some("Шрифты панелей требуют iTerm2 или WezTerm без tmux".into());
                break;
            }
            let name = spec["family"].as_str().unwrap_or("Menlo").trim();
            let size = spec["size"].as_f64().unwrap_or(16.0);
            if let Some(face) = load(name, size * 2.0) {
                renderer.faces.insert(pane, face);
            } else {
                renderer.warning = Some(format!("fonts.{pane} · шрифт не найден · {name}"));
            }
        }
        renderer
    }

    pub fn frame(&mut self, cols: usize, rows: usize) -> Option<Frame> {
        if self.faces.is_empty() || !(48..=512).contains(&cols) || !(12..=256).contains(&rows) {
            self.previous = None;
            return None;
        }
        Some(Frame {
            cols,
            cells: vec![
                Cell {
                    bg: 234.into(),
                    ..Cell::default()
                };
                cols * rows
            ],
            pending: None,
        })
    }

    pub fn draw(
        &mut self,
        mut frame: Frame,
        data: &mut String,
        cursor: &mut Option<(usize, usize)>,
        layout: (usize, usize, usize),
        view: View,
        panel: Option<Panel>,
    ) {
        frame.finish(data);
        let (side, bottom, status) = layout;
        let w = frame.cols;
        let rows = frame.cells.len() / w;
        let main = if view == View::File { "editor" } else { "git" };
        let lower = match panel {
            Some(Panel::Git) => "git",
            Some(Panel::Terminal) => "terminal",
            Some(Panel::Docker) => "docker",
            _ => "",
        };
        if let Some((x, y)) = *cursor
            && x < w
            && y < rows
        {
            frame.cells[y * w + x].cursor = true;
        }

        // A full ANSI clear also discards every inline image. Keep the last grid
        // so an edit or a move of the caret only invalidates affected rows.
        let mut dirty = vec![true; rows];
        if let Some(prev) = &self.previous
            && prev.layout == layout
            && prev.view == view
            && prev.panel == panel
            && prev.frame.cols == w
            && prev.frame.cells.len() == frame.cells.len()
        {
            data.clear();
            data.push_str("\x1b[?25l");
            for (y, (now, old)) in frame
                .cells
                .chunks(w)
                .zip(prev.frame.cells.chunks(w))
                .enumerate()
            {
                dirty[y] = now != old;
                if dirty[y] {
                    redraw_row(data, y, now);
                }
            }
        }
        data.insert_str(0, "\x1b[?2026h");
        for (pane, x, right, y, end) in [
            ("explorer", 0, side, 1, bottom),
            (main, side, w, 2, bottom),
            (lower, 0, w, bottom + 1, status),
        ] {
            let Some(face) = self.faces.get(pane) else {
                continue;
            };
            if x >= right || y >= end {
                continue;
            }
            let cols = right - x;
            // Keep each inline packet small and reuse unchanged strips when typing.
            let step = (240 / cols).clamp(1, 6);
            for top in (y..end).step_by(step) {
                let height = step.min(end - top);
                let has_cursor = cursor.is_some_and(|(cx, cy)| {
                    (x..right).contains(&cx) && (top..top + height).contains(&cy)
                });
                if !dirty[top..top + height].contains(&true) {
                    if has_cursor {
                        *cursor = None
                    }
                    continue;
                }
                let cells: Vec<_> = (top..top + height)
                    .flat_map(|row| &frame.cells[row * w + x..row * w + right])
                    .collect();
                if !has_cursor && cells.iter().all(|cell| cell.text.is_empty()) {
                    continue;
                }
                let Some(encoded) = raster(face, &cells, cols) else {
                    continue;
                };
                if has_cursor {
                    *cursor = None
                }
                write!(
                    data,
                    "\x1b[{};{}H\x1b]1337;File=inline=1;width={cols};height={height};preserveAspectRatio=0:{encoded}\x07",
                    top + 1,
                    x + 1
                ).unwrap();
            }
        }
        data.push_str("\x1b[?2026l");
        self.previous = Some(Snapshot {
            frame,
            layout,
            view,
            panel,
        });
    }
}

fn redraw_row(data: &mut String, y: usize, row: &[Cell]) {
    write!(data, "\x1b[{};1H\x1b[48;5;234m\x1b[2K", y + 1).unwrap();
    let mut style = None;
    let mut skip = 0;
    for (x, cell) in row.iter().enumerate() {
        if x < skip {
            continue;
        }
        skip = x + usize::from(cell.width);
        if style != Some((cell.fg, cell.bg)) {
            write!(data, "\x1b[38;{};48;{}m", cell.fg, cell.bg).unwrap();
            style = Some((cell.fg, cell.bg));
        }
        if cell.text.is_empty() {
            data.push(' ')
        } else {
            data.push_str(&cell.text)
        }
    }
}

fn color(ctx: &CGContext, color: Color) {
    let rgb = color.rgb();
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.0);
    ctx.set_rgb_fill_color(r, g, b, 1.0);
}

fn glyph(face: &CTFont, text: &str) -> CTLine {
    let mut s = CFMutableAttributedString::new();
    s.replace_str(&CFString::new(text), CFRange::init(0, 0));
    let range = CFRange::init(0, s.char_len());
    // SAFETY: both attribute keys are immutable constants exported by Core Text.
    unsafe {
        s.set_attribute(range, kCTFontAttributeName, face);
        s.set_attribute(
            range,
            kCTForegroundColorFromContextAttributeName,
            &CFBoolean::true_value(),
        );
    }
    CTLine::new_with_attributed_string(s.as_concrete_TypeRef())
}

fn raster(face: &CTFont, cells: &[&Cell], cols: usize) -> Option<String> {
    let width = cols * W;
    let height = cells.len() / cols * H;
    let mut ctx = CGContext::create_bitmap_context(
        None,
        width,
        height,
        8,
        width * 4,
        &CGColorSpace::create_device_rgb(),
        kCGImageAlphaPremultipliedLast,
    );
    let mut glyphs = HashMap::new();
    for (i, c) in cells.iter().enumerate() {
        let x = (i % cols * W) as f64;
        let y = (height - (i / cols + 1) * H) as f64;
        let origin = CGPoint::new(x, y);
        let w = W as f64;
        let h = H as f64;
        color(&ctx, c.bg);
        ctx.fill_rect(CGRect::new(&origin, &CGSize::new(w, h)));
    }
    for (i, c) in cells.iter().enumerate() {
        let x = (i % cols * W) as f64;
        let y = (height - (i / cols + 1) * H) as f64;
        let w = f64::from(c.width) * W as f64;
        let h = H as f64;
        if !c.text.is_empty() {
            let line = glyphs
                .entry(&c.text)
                .or_insert_with(|| glyph(face, &c.text));
            let bounds = line.get_typographic_bounds();
            let sx = (w / bounds.width.max(1.0)).min(1.0);
            let sy = (h / (bounds.ascent + bounds.descent).max(1.0)).min(1.0);
            ctx.save();
            ctx.clip_to_rect(CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h)));
            ctx.translate(
                x + (w - bounds.width * sx) / 2.0,
                y + (h - (bounds.ascent - bounds.descent) * sy) / 2.0,
            );
            ctx.scale(sx, sy);
            ctx.set_text_position(0.0, 0.0);
            color(&ctx, c.fg);
            line.draw(&ctx);
            ctx.restore();
        }
        if c.cursor {
            color(&ctx, 117.into());
            ctx.fill_rect(CGRect::new(&CGPoint::new(x, y), &CGSize::new(3.0, h)));
        }
    }
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .ok()?
        .write_image_data(ctx.data())
        .ok()?;
    (bytes.len() < 750_000).then(|| STANDARD.encode(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn true_color_survives_partial_redraw_and_font_rendering() {
        let cell = Cell {
            text: "A".into(),
            fg: Color::Rgb([17, 34, 51]),
            bg: Color::Rgb([12, 123, 231]),
            width: 1,
            cursor: false,
        };
        let mut data = String::new();
        redraw_row(&mut data, 0, std::slice::from_ref(&cell));
        assert!(data.ends_with("\x1b[38;2;17;34;51;48;2;12;123;231mA"));
        let face = load("Menlo", 24.0).unwrap();
        let png = STANDARD
            .decode(raster(&face, &[&cell], 1).unwrap())
            .unwrap();
        let mut reader = png::Decoder::new(png.as_slice()).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        reader.next_frame(&mut pixels).unwrap();
        assert_eq!(&pixels[..4], &[12, 123, 231, 255]);
    }

    #[test]
    fn raster_uses_requested_face_and_size() {
        let render = |name, size| {
            let face = load(name, size).unwrap();
            let cell = Cell {
                text: "Я".into(),
                width: 1,
                fg: 189.into(),
                bg: 234.into(),
                cursor: false,
            };
            let image = STANDARD
                .decode(raster(&face, &[&cell], 1).unwrap())
                .unwrap();
            let mut reader = png::Decoder::new(image.as_slice()).read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size()];
            let info = reader.next_frame(&mut pixels).unwrap();
            assert_eq!((info.width, info.height), (W as u32, H as u32));
            pixels
        };
        let large = render("Menlo", 36.0);
        let small = render("Menlo", 20.0);
        let ink = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[0] > 80)
                .count()
        };
        assert!(ink(&small) > 0);
        assert!(ink(&large) > ink(&small));
        assert_ne!(large, render("Monaco", 36.0));
        let file = "/System/Library/Fonts/Monaco.ttf";
        if std::path::Path::new(file).exists() {
            assert_eq!(load(file, 28.0).unwrap().family_name(), "Monaco");
        }
        assert!(load("NonexistentFont_03401", 30.0).is_none());
        assert!(load("/no/such/font.ttf", 30.0).is_none());
    }

    #[test]
    fn only_repaint_changed_strips_and_redraw_after_resize() {
        let mut renderer = Renderer::default();
        renderer
            .faces
            .insert("editor", load("Menlo", 32.0).unwrap());
        let mut paint = |cols: usize, x: usize| {
            let mut frame = renderer.frame(cols, 24).unwrap();
            frame.start(0, 0, 2, 189.into(), 234.into());
            frame.finish("first");
            frame.start(0, 0, 15, 189.into(), 234.into());
            frame.finish("last");
            let mut data = String::new();
            let mut cursor = Some((x, 2));
            renderer.draw(frame, &mut data, &mut cursor, (0, 22, 22), View::File, None);
            assert!(cursor.is_none());
            data.matches("1337;File=").count()
        };
        assert_eq!(paint(70, 0), 2);
        assert_eq!(paint(70, 0), 0);
        assert_eq!(paint(70, 1), 1);
        assert_eq!(paint(80, 1), 2);
    }

    #[test]
    fn independent_panels_preserve_ansi_positions_and_cursor() {
        let mut renderer = Renderer::default();
        assert!(renderer.frame(60, 20).is_none());
        for (pane, size) in [
            ("editor", 30.),
            ("explorer", 24.),
            ("git", 28.),
            ("terminal", 32.),
        ] {
            renderer.faces.insert(pane, load("Menlo", size).unwrap());
        }
        let mut frame = renderer.frame(60, 20).unwrap();
        frame.cells[60].text.push('A');
        frame.cells[13 * 60].text.push('B');
        frame.start(0, 20, 2, 189.into(), 234.into());
        let mut data = "中e\u{301}".to_owned();
        let mut cursor = Some((23, 2));
        renderer.draw(
            frame,
            &mut data,
            &mut cursor,
            (20, 12, 18),
            View::File,
            Some(Panel::Git),
        );
        assert!(data.contains("\x1b[2;1H\x1b]1337;File=inline=1;width=20;"));
        assert!(data.contains("\x1b[3;21H\x1b]1337;File=inline=1;width=40;"));
        assert!(data.contains("\x1b[14;1H\x1b]1337;File=inline=1;width=60;"));
        assert!(cursor.is_none());
        let editor = &renderer.previous.as_ref().unwrap().frame.cells[2 * 60 + 20..];
        assert_eq!(editor[0].text, "中");
        assert_eq!(editor[2].text, "e\u{301}");
        assert!(editor[3].cursor);
        let mut cursor = Some((4, 19));
        let mut frame = renderer.frame(60, 20).unwrap();
        frame.cells[2 * 60].text.push('C');
        frame.cells[13 * 60].text.push('D');
        data.clear();
        renderer.draw(
            frame,
            &mut data,
            &mut cursor,
            (0, 12, 18),
            View::History,
            Some(Panel::Terminal),
        );
        assert_eq!(cursor, Some((4, 19)));
        assert!(data.contains("\x1b[3;1H\x1b]1337;File=inline=1;width=60;"));
        assert!(data.contains("\x1b[14;1H\x1b]1337;File=inline=1;width=60;"));
    }
}
