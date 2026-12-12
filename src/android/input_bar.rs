use std::sync::{Mutex, OnceLock};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};

use crate::device;
use crate::jni::classes::roblox::focused_text_box;

const ROBLOX_UI_FONT: &str = "fonts/BuilderSans-Regular.otf";
const FALLBACK_FONT: &str = "/usr/share/fonts/noto/NotoSans-Regular.ttf";
const BAR_HEIGHT: u32 = 56;
const TEXT_SIZE: f32 = 26.0;
const SIDE_PADDING: f32 = 18.0;
const CURSOR_WIDTH: u32 = 2;
const BACKGROUND: [u8; 3] = [0x23, 0x25, 0x2a];
const BORDER: [u8; 3] = [0x39, 0x3b, 0x3d];
const FOREGROUND: [u8; 3] = [0xff, 0xff, 0xff];

pub struct Rendered {
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn font() -> Option<&'static FontVec> {
    static FONT: OnceLock<Option<FontVec>> = OnceLock::new();
    FONT.get_or_init(|| {
        let roblox = device::try_get().map(|d| d.asset_folder.join(ROBLOX_UI_FONT));
        roblox
            .into_iter()
            .chain([std::path::PathBuf::from(FALLBACK_FONT)])
            .find_map(|path| std::fs::read(path).ok().and_then(|bytes| FontVec::try_from_vec(bytes).ok()))
    })
    .as_ref()
}

fn blend(pixels: &mut [u8], width: u32, x: i32, y: i32, color: [u8; 3], coverage: f32, swap_red_blue: bool) {
    if x < 0 || y < 0 || x as u32 >= width || y as u32 >= BAR_HEIGHT {
        return;
    }
    let at = ((y as u32 * width + x as u32) * 4) as usize;
    let (r, b) = if swap_red_blue { (2, 0) } else { (0, 2) };
    for (channel, value) in [(r, color[0]), (1, color[1]), (b, color[2])] {
        let old = pixels[at + channel] as f32;
        pixels[at + channel] = (old + (value as f32 - old) * coverage.clamp(0.0, 1.0)).round() as u8;
    }
    pixels[at + 3] = 0xff;
}

fn render(text: &str, cursor: usize, width: u32, swap_red_blue: bool) -> Rendered {
    let mut pixels = vec![0u8; (width * BAR_HEIGHT * 4) as usize];
    for y in 0..BAR_HEIGHT as i32 {
        let color = if y == 0 { BORDER } else { BACKGROUND };
        for x in 0..width as i32 {
            blend(&mut pixels, width, x, y, color, 1.0, swap_red_blue);
        }
    }
    let Some(font) = font() else { return Rendered { height: BAR_HEIGHT, pixels } };
    let scaled = font.as_scaled(PxScale::from(TEXT_SIZE));
    let mut positions = Vec::new();
    let mut pen = 0.0f32;
    let mut previous = None;
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(previous) = previous {
            pen += scaled.kern(previous, id);
        }
        positions.push((id, pen));
        pen += scaled.h_advance(id);
        previous = Some(id);
    }
    let cursor_x = positions.get(cursor).map_or(pen, |(_, x)| *x);
    let visible_width = width as f32 - 2.0 * SIDE_PADDING;
    let scroll = (cursor_x - visible_width).max(0.0);
    let baseline = (BAR_HEIGHT as f32 + scaled.ascent() + scaled.descent()) / 2.0;
    for (id, x) in &positions {
        let glyph = id.with_scale_and_position(PxScale::from(TEXT_SIZE), ab_glyph::point(SIDE_PADDING + x - scroll, baseline));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i32 + gx as i32;
                if (px as f32) >= SIDE_PADDING && (px as f32) < width as f32 - SIDE_PADDING {
                    blend(&mut pixels, width, px, bounds.min.y as i32 + gy as i32, FOREGROUND, coverage, swap_red_blue);
                }
            });
        }
    }
    let caret_x = (SIDE_PADDING + cursor_x - scroll) as i32;
    let (top, bottom) = ((baseline - scaled.ascent()) as i32, (baseline - scaled.descent()) as i32);
    for y in top..bottom {
        for dx in 0..CURSOR_WIDTH as i32 {
            blend(&mut pixels, width, caret_x + dx, y, FOREGROUND, 1.0, swap_red_blue);
        }
    }
    Rendered { height: BAR_HEIGHT, pixels }
}

type CacheKey = (String, usize, u32, bool);

pub fn current(width: u32, swap_red_blue: bool) -> Option<std::sync::Arc<Rendered>> {
    static CACHE: Mutex<Option<(CacheKey, std::sync::Arc<Rendered>)>> = Mutex::new(None);
    let text_box = focused_text_box()?;
    let shown = if text_box.hidden { "\u{2022}".repeat(text_box.text.chars().count()) } else { text_box.text.clone() };
    let key = (shown, text_box.cursor, width, swap_red_blue);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached_key, rendered)) = cache.as_ref()
        && *cached_key == key
    {
        return Some(rendered.clone());
    }
    let rendered = std::sync::Arc::new(render(&key.0, text_box.cursor, width, swap_red_blue));
    *cache = Some((key, rendered.clone()));
    Some(rendered)
}

