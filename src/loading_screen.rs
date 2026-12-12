use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::{device, log, splash};

const MONO_FONT: &str = "fonts/BuilderMono-Regular.otf";
const FALLBACK_MONO_FONTS: &[&str] = &["/usr/share/fonts/noto/NotoSansMono-Regular.ttf", "/usr/share/fonts/TTF/DejaVuSansMono.ttf"];
const BACKGROUND: [u8; 3] = [0x12, 0x10, 0x18];
const CELL_ASPECT: f32 = 2.2;
const SCREEN_FILL: f32 = 0.82;
const HAND_OVER_TIMEOUT: Duration = Duration::from_secs(2);
pub const FRAME_INTERVAL: Duration = Duration::from_millis(33);

static STATUS: Mutex<String> = Mutex::new(String::new());
static SHOWING: AtomicBool = AtomicBool::new(true);
static RELEASED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
static WAKER: OnceLock<EventLoopProxy<()>> = OnceLock::new();

pub fn set_status(text: &str) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = text.to_string();
}

pub fn showing() -> bool {
    SHOWING.load(Ordering::Relaxed)
}

pub fn set_waker(proxy: EventLoopProxy<()>) {
    let _ = WAKER.set(proxy);
}

pub fn hand_window_to_roblox() {
    if !SHOWING.swap(false, Ordering::Relaxed) {
        return;
    }
    let Some(waker) = WAKER.get() else { return };
    if waker.send_event(()).is_err() {
        return;
    }
    let (released, signal) = &RELEASED;
    let guard = released.lock().unwrap_or_else(|e| e.into_inner());
    let (guard, timeout) = signal.wait_timeout_while(guard, HAND_OVER_TIMEOUT, |done| !*done).unwrap_or_else(|e| e.into_inner());
    if timeout.timed_out() && !*guard {
        log!("loading screen: the window thread did not release the window in time");
    }
}

pub fn confirm_released() {
    let (released, signal) = &RELEASED;
    *released.lock().unwrap_or_else(|e| e.into_inner()) = true;
    signal.notify_all();
}

fn mono_font() -> Option<FontVec> {
    let payload = device::try_get().map(|d| d.asset_folder.join(MONO_FONT));
    payload
        .into_iter()
        .chain(FALLBACK_MONO_FONTS.iter().map(std::path::PathBuf::from))
        .find_map(|path| std::fs::read(path).ok().and_then(|bytes| FontVec::try_from_vec(bytes).ok()))
}

struct Glyph {
    left: i32,
    top: i32,
    width: u32,
    coverage: Vec<f32>,
}

pub struct LoadingScreen {
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    window: Arc<Window>,
    font: Option<FontVec>,
    glyphs: HashMap<char, Option<Glyph>>,
    cell_size: (f32, f32),
    started: Instant,
}

impl LoadingScreen {
    pub fn new(window: Arc<Window>) -> Option<LoadingScreen> {
        let context = softbuffer::Context::new(window.clone()).map_err(|e| log!("loading screen: {e}")).ok()?;
        let surface = softbuffer::Surface::new(&context, window.clone()).map_err(|e| log!("loading screen: {e}")).ok()?;
        Some(LoadingScreen { surface, window, font: None, glyphs: HashMap::new(), cell_size: (0.0, 0.0), started: Instant::now() })
    }

    fn glyph(&mut self, ch: char) -> Option<&Glyph> {
        let (cell_width, cell_height) = self.cell_size;
        let font = self.font.as_ref()?;
        self.glyphs
            .entry(ch)
            .or_insert_with(|| {
                let scaled = font.as_scaled(PxScale::from(1.0));
                let scale = cell_width / scaled.h_advance(font.glyph_id('M')).max(0.01);
                let px = PxScale::from(scale.min(cell_height));
                let scaled = font.as_scaled(px);
                let baseline = (cell_height + scaled.ascent() + scaled.descent()) / 2.0;
                let glyph = font.glyph_id(ch).with_scale_and_position(px, ab_glyph::point(0.0, baseline));
                let outlined = font.outline_glyph(glyph)?;
                let bounds = outlined.px_bounds();
                let width = bounds.width().ceil() as u32;
                let height = bounds.height().ceil() as u32;
                let mut coverage = vec![0.0; (width * height) as usize];
                outlined.draw(|x, y, c| {
                    if x < width && y < height {
                        coverage[(y * width + x) as usize] = c;
                    }
                });
                Some(Glyph { left: bounds.min.x as i32, top: bounds.min.y as i32, width, coverage })
            })
            .as_ref()
    }

    pub fn draw(&mut self) {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        if self.surface.resize(width, height).is_err() {
            return;
        }
        if self.font.is_none() && device::try_get().is_some() {
            self.font = mono_font();
            self.glyphs.clear();
        }
        let angle = self.started.elapsed().as_secs_f32() / splash::SECONDS_PER_TURN * std::f32::consts::TAU;
        let status = STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let rows = splash::cells(angle, &status);
        let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1) as f32;
        let fit_width = size.width as f32 * SCREEN_FILL / columns;
        let fit_height = size.height as f32 * SCREEN_FILL / rows.len().max(1) as f32 / CELL_ASPECT;
        let cell_width = fit_width.min(fit_height).max(1.0);
        let cell_size = (cell_width, cell_width * CELL_ASPECT);
        if cell_size != self.cell_size {
            self.cell_size = cell_size;
            self.glyphs.clear();
        }
        let origin_y = (size.height as f32 - cell_size.1 * rows.len() as f32) / 2.0;
        let pack = |[r, g, b]: [u8; 3]| (r as u32) << 16 | (g as u32) << 8 | b as u32;
        let mut pixels = vec![pack(BACKGROUND); (size.width * size.height) as usize];
        for (row_index, row) in rows.iter().enumerate() {
            let origin_x = (size.width as f32 - cell_size.0 * row.len() as f32) / 2.0;
            for (column, &(ch, color)) in row.iter().enumerate() {
                if ch == ' ' {
                    continue;
                }
                let cell_x = (origin_x + column as f32 * cell_size.0) as i32;
                let cell_y = (origin_y + row_index as f32 * cell_size.1) as i32;
                let Some(glyph) = self.glyph(ch) else { continue };
                for (i, &c) in glyph.coverage.iter().enumerate() {
                    if c <= 0.0 {
                        continue;
                    }
                    let x = cell_x + glyph.left + (i as u32 % glyph.width) as i32;
                    let y = cell_y + glyph.top + (i as u32 / glyph.width) as i32;
                    if x < 0 || y < 0 || x as u32 >= size.width || y as u32 >= size.height {
                        continue;
                    }
                    let mix = |from: u8, to: u8| (from as f32 + (to as f32 - from as f32) * c.min(1.0)) as u8;
                    let blended = [mix(BACKGROUND[0], color[0]), mix(BACKGROUND[1], color[1]), mix(BACKGROUND[2], color[2])];
                    pixels[(y as u32 * size.width + x as u32) as usize] = pack(blended);
                }
            }
        }
        let Ok(mut buffer) = self.surface.buffer_mut() else { return };
        buffer.copy_from_slice(&pixels);
        let _ = buffer.present();
    }
}
