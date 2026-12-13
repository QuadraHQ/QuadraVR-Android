use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::window::{Window, WindowId};

use crate::log;

#[derive(Clone, Copy, Debug)]
pub enum SurfaceKind {
    Xlib { display: usize, window: u64 },
    Xcb { connection: usize, window: u32 },
    Wayland { display: usize, surface: usize },
}

pub struct NativeSurface {
    pub kind: SurfaceKind,
    width: AtomicU32,
    height: AtomicU32,
    scale_bits: AtomicU32,
    refresh_millihertz: AtomicU32,
}

impl NativeSurface {
    pub fn size(&self) -> (u32, u32) {
        (self.width.load(Ordering::Relaxed), self.height.load(Ordering::Relaxed))
    }

    pub fn refresh_rate(&self) -> f32 {
        self.refresh_millihertz.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn scale(&self) -> f32 {
        f32::from_bits(self.scale_bits.load(Ordering::Relaxed))
    }

    fn resize(&self, width: u32, height: u32) {
        self.width.store(width, Ordering::Relaxed);
        self.height.store(height, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug)]
pub enum InputEvent {
    Resized { width: u32, height: u32 },
    MouseMove { x: f32, y: f32, dx: f32, dy: f32 },
    MouseButton { x: f32, y: f32, pressed: bool, button: i32 },
    MouseWheel { x: f32, y: f32, delta: f32 },
    Key { pressed: bool, scancode: i32, keycode: i32, repeat: bool },
    DismissVrSettingsMenu,
    Text(String),
    LaunchGame(String),
    ExperienceEnded(Option<i32>),
    Task(fn() -> anyhow::Result<()>),
    Closed,
}

const DEFAULT_REFRESH_MILLIHERTZ: u32 = 60_000;

static SURFACE: OnceLock<Arc<NativeSurface>> = OnceLock::new();
static QUEUE: Mutex<VecDeque<InputEvent>> = Mutex::new(VecDeque::new());
static WAKE_FD: OnceLock<i32> = OnceLock::new();

pub fn surface() -> Option<Arc<NativeSurface>> {
    SURFACE.get().cloned()
}

pub fn wake_fd() -> i32 {
    *WAKE_FD.get_or_init(|| unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) })
}

fn push(event: InputEvent) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(event);
    let one: u64 = 1;
    unsafe { libc::write(wake_fd(), (&one as *const u64).cast(), 8) };
}

pub fn run_on_ui_thread(task: fn() -> anyhow::Result<()>) {
    push(InputEvent::Task(task));
}

pub fn dismiss_vr_settings_menu() {
    push(InputEvent::DismissVrSettingsMenu);
}

pub fn launch_game(payload: String) {
    push(InputEvent::LaunchGame(payload));
}

pub fn experience_ended(error: Option<i32>) {
    push(InputEvent::ExperienceEnded(error));
}

pub fn drain() -> Vec<InputEvent> {
    let mut counter = 0u64;
    unsafe { libc::read(wake_fd(), (&mut counter as *mut u64).cast(), 8) };
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
}

fn surface_kind(window: &Window) -> Result<SurfaceKind> {
    let display = window.display_handle()?.as_raw();
    let handle = window.window_handle()?.as_raw();
    Ok(match (display, handle) {
        (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) => {
            SurfaceKind::Wayland { display: d.display.as_ptr() as usize, surface: w.surface.as_ptr() as usize }
        }
        (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) => {
            SurfaceKind::Xlib { display: d.display.map_or(0, |p| p.as_ptr() as usize), window: w.window }
        }
        (RawDisplayHandle::Xcb(d), RawWindowHandle::Xcb(w)) => {
            SurfaceKind::Xcb { connection: d.connection.map_or(0, |p| p.as_ptr() as usize), window: w.window.get() }
        }
        other => anyhow::bail!("unsupported window system {other:?}"),
    })
}

struct App {
    library: PathBuf,
    splash: Option<crate::splash::Splash>,
    window: Option<Arc<Window>>,
    loading_screen: Option<crate::loading_screen::LoadingScreen>,
    cursor: PhysicalPosition<f64>,
    startup_error: Option<anyhow::Error>,
}

impl App {
    fn cursor(&self) -> (f32, f32) {
        (self.cursor.x as f32, self.cursor.y as f32)
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes().with_title("Quadra VR").with_inner_size(LogicalSize::new(1280.0, 720.0));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                self.startup_error = Some(anyhow::Error::new(error).context("could not open the Roblox window"));
                event_loop.exit();
                return;
            }
        };
        let kind = match surface_kind(&window) {
            Ok(kind) => kind,
            Err(error) => {
                self.startup_error = Some(error);
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        log!("window: {}x{} on {kind:?}", size.width, size.height);
        let _ = SURFACE.set(Arc::new(NativeSurface {
            kind,
            width: AtomicU32::new(size.width),
            height: AtomicU32::new(size.height),
            scale_bits: AtomicU32::new((window.scale_factor() as f32).to_bits()),
            refresh_millihertz: AtomicU32::new(
                window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).unwrap_or(DEFAULT_REFRESH_MILLIHERTZ),
            ),
        }));
        let library = self.library.clone();
        let splash = self.splash.take().unwrap_or_else(|| crate::splash::Splash::start("loading libroblox.so"));
        let started = std::thread::Builder::new()
            .name("AndroidUI".into())
            .spawn(move || {
                if let Err(error) = crate::runtime::run(&library, splash) {
                    log!("runtime: {error:#}");
                    std::process::exit(1);
                }
            });
        if let Err(error) = started {
            self.startup_error = Some(anyhow::Error::new(error).context("could not start the Roblox runtime thread"));
            event_loop.exit();
            return;
        }
        self.loading_screen = crate::loading_screen::LoadingScreen::new(window.clone());
        window.request_redraw();
        self.window = Some(window);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {
        if !crate::loading_screen::showing() && self.loading_screen.take().is_some() {
            log!("loading screen: handing the window to Roblox");
        }
        crate::loading_screen::confirm_released();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.loading_screen.is_some() {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(std::time::Instant::now() + crate::loading_screen::FRAME_INTERVAL));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested if crate::loading_screen::showing() => {
                log!("runtime: window closed while loading");
                unsafe { libc::_exit(0) };
            }
            WindowEvent::CloseRequested => push(InputEvent::Closed),
            WindowEvent::RedrawRequested => {
                if let Some(screen) = self.loading_screen.as_mut() {
                    screen.draw();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(surface) = SURFACE.get() {
                    surface.resize(size.width, size.height);
                }
                push(InputEvent::Resized { width: size.width, height: size.height });
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(surface) = SURFACE.get() {
                    surface.scale_bits.store((scale_factor as f32).to_bits(), Ordering::Relaxed);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (old_x, old_y) = self.cursor();
                self.cursor = position;
                let (x, y) = self.cursor();
                push(InputEvent::MouseMove { x, y, dx: x - old_x, dy: y - old_y });
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => 1,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 4,
                    _ => return,
                };
                let (x, y) = self.cursor();
                push(InputEvent::MouseButton { x, y, pressed: state == ElementState::Pressed, button: button - 1 });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let delta = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 40.0) as f32,
                };
                let (x, y) = self.cursor();
                push(InputEvent::MouseWheel { x, y, delta });
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let Some(keycode) = crate::android::keycodes::from_winit(event.physical_key) {
                    let scancode = event.physical_key.to_scancode().unwrap_or(0) as i32;
                    let pressed = event.state == ElementState::Pressed;
                    push(InputEvent::Key { pressed, scancode, keycode, repeat: event.repeat });
                }
                if event.state == ElementState::Pressed
                    && let Some(text) = event.text.as_ref().filter(|t| t.chars().all(|c| !c.is_control()))
                {
                    push(InputEvent::Text(text.to_string()));
                }
            }
            _ => {}
        }
    }
}

pub fn run(library: PathBuf, splash: crate::splash::Splash) -> Result<()> {
    let event_loop = EventLoop::new().context("could not connect to Wayland or X11")?;
    crate::loading_screen::set_waker(event_loop.create_proxy());
    let mut app = App { library, splash: Some(splash), window: None, loading_screen: None, cursor: PhysicalPosition::new(0.0, 0.0), startup_error: None };
    event_loop.run_app(&mut app)?;
    app.startup_error.map_or(Ok(()), Err)
}
