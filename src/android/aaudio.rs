use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use super::register;
use crate::log;

pub const SAMPLE_RATE: i32 = 48_000;
pub const FRAMES_PER_BURST: i32 = SAMPLE_RATE / 100;
const BURSTS_PER_CAPACITY: i32 = 8;
const BURSTS_PER_BUFFER: i32 = 2;

const AAUDIO_OK: i32 = 0;
const AAUDIO_ERROR_DISCONNECTED: i32 = -899;
const AAUDIO_ERROR_ILLEGAL_ARGUMENT: i32 = -898;
const AAUDIO_ERROR_INVALID_STATE: i32 = -895;
const AAUDIO_ERROR_UNAVAILABLE: i32 = -889;
const AAUDIO_ERROR_NULL: i32 = -886;
const AAUDIO_ERROR_TIMEOUT: i32 = -885;
const AAUDIO_ERROR_INVALID_FORMAT: i32 = -883;

const AAUDIO_DIRECTION_OUTPUT: i32 = 0;
const AAUDIO_DIRECTION_INPUT: i32 = 1;

const AAUDIO_FORMAT_UNSPECIFIED: i32 = 0;
const AAUDIO_FORMAT_PCM_I16: i32 = 1;
const AAUDIO_FORMAT_PCM_FLOAT: i32 = 2;

const AAUDIO_STREAM_STATE_OPEN: i32 = 2;
const AAUDIO_STREAM_STATE_STARTED: i32 = 4;
const AAUDIO_STREAM_STATE_PAUSED: i32 = 6;
const AAUDIO_STREAM_STATE_STOPPED: i32 = 10;
const AAUDIO_STREAM_STATE_CLOSED: i32 = 12;
const AAUDIO_STREAM_STATE_DISCONNECTED: i32 = 13;

const AAUDIO_CALLBACK_RESULT_CONTINUE: i32 = 0;

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_STREAM_RECORD: c_int = 2;
const PA_SAMPLE_S16LE: c_int = 3;
const PA_SAMPLE_FLOAT32LE: c_int = 5;
const PA_DEFAULT: u32 = u32::MAX;

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

type PaNew = unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const PaSampleSpec, *const c_void, *const PaBufferAttr, *mut c_int) -> usize;
type PaTransfer = unsafe extern "C" fn(usize, *mut c_void, usize, *mut c_int) -> c_int;
type PaFree = unsafe extern "C" fn(usize);
type PaStrerror = unsafe extern "C" fn(c_int) -> *const c_char;

struct Pulse {
    new: PaNew,
    write: PaTransfer,
    read: PaTransfer,
    free: PaFree,
    strerror: PaStrerror,
}

fn pulse() -> Option<&'static Pulse> {
    static PULSE: OnceLock<Option<Pulse>> = OnceLock::new();
    PULSE
        .get_or_init(|| {
            let library = unsafe { libc::dlopen(c"libpulse-simple.so.0".as_ptr(), libc::RTLD_NOW) };
            if library.is_null() {
                log!("aaudio: the host has no libpulse-simple.so.0");
                return None;
            }
            let find = |name: &CStr| {
                let address = unsafe { libc::dlsym(library, name.as_ptr()) };
                (!address.is_null()).then_some(address as usize)
            };
            unsafe {
                Some(Pulse {
                    new: std::mem::transmute::<usize, PaNew>(find(c"pa_simple_new")?),
                    write: std::mem::transmute::<usize, PaTransfer>(find(c"pa_simple_write")?),
                    read: std::mem::transmute::<usize, PaTransfer>(find(c"pa_simple_read")?),
                    free: std::mem::transmute::<usize, PaFree>(find(c"pa_simple_free")?),
                    strerror: std::mem::transmute::<usize, PaStrerror>(find(c"pa_strerror")?),
                })
            }
        })
        .as_ref()
}

fn describe(pulse: &Pulse, error: c_int) -> String {
    unsafe { CStr::from_ptr((pulse.strerror)(error)) }.to_string_lossy().into_owned()
}

pub fn available() -> bool {
    pulse().is_some()
}

type DataCallback = unsafe extern "C" fn(*mut Stream, *mut c_void, *mut c_void, i32) -> i32;
type ErrorCallback = unsafe extern "C" fn(*mut Stream, *mut c_void, i32);

#[derive(Clone, Copy)]
struct Config {
    direction: i32,
    format: i32,
    sample_rate: i32,
    channel_count: i32,
    capacity: i32,
    data_callback: Option<DataCallback>,
    data_user_data: usize,
    error_callback: Option<ErrorCallback>,
    error_user_data: usize,
}

impl Config {
    fn bytes_per_frame(&self) -> usize {
        let sample = if self.format == AAUDIO_FORMAT_PCM_I16 { 2 } else { 4 };
        sample * self.channel_count as usize
    }
}

pub struct Builder(Config);

pub struct Stream {
    config: Config,
    buffer_size: AtomicI32,
    connection: AtomicUsize,
    state: Mutex<i32>,
    changed: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Stream {
    fn state(&self) -> MutexGuard<'_, i32> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_state(&self, state: i32) {
        *self.state() = state;
        self.changed.notify_all();
    }

    fn connect(&self) -> i32 {
        if self.connection.load(Ordering::Acquire) != 0 {
            return AAUDIO_OK;
        }
        let Some(pulse) = pulse() else { return AAUDIO_ERROR_UNAVAILABLE };
        let config = &self.config;
        let spec = PaSampleSpec {
            format: if config.format == AAUDIO_FORMAT_PCM_I16 { PA_SAMPLE_S16LE } else { PA_SAMPLE_FLOAT32LE },
            rate: config.sample_rate as u32,
            channels: config.channel_count as u8,
        };
        let buffer_bytes = (self.buffer_size.load(Ordering::Relaxed) as usize * config.bytes_per_frame()) as u32;
        let burst_bytes = (FRAMES_PER_BURST as usize * config.bytes_per_frame()) as u32;
        let (direction, attr) = if config.direction == AAUDIO_DIRECTION_INPUT {
            (PA_STREAM_RECORD, PaBufferAttr { maxlength: PA_DEFAULT, tlength: PA_DEFAULT, prebuf: PA_DEFAULT, minreq: PA_DEFAULT, fragsize: burst_bytes })
        } else {
            (PA_STREAM_PLAYBACK, PaBufferAttr { maxlength: PA_DEFAULT, tlength: buffer_bytes, prebuf: PA_DEFAULT, minreq: burst_bytes, fragsize: PA_DEFAULT })
        };
        let mut error = 0;
        let connection = unsafe { (pulse.new)(std::ptr::null(), c"quadrahq-vr".as_ptr(), direction, std::ptr::null(), c"Roblox".as_ptr(), &spec, std::ptr::null(), &attr, &mut error) };
        if connection == 0 {
            log!("aaudio: could not open a host audio stream: {}", describe(pulse, error));
            return AAUDIO_ERROR_UNAVAILABLE;
        }
        self.connection.store(connection, Ordering::Release);
        AAUDIO_OK
    }

    fn disconnect(&self) {
        let connection = self.connection.swap(0, Ordering::AcqRel);
        if let (Some(pulse), true) = (pulse(), connection != 0) {
            unsafe { (pulse.free)(connection) };
        }
    }

    fn transfer(&self, buffer: *mut c_void, frames: i32) -> Result<(), c_int> {
        let pulse = pulse().ok_or(0)?;
        let transfer = if self.config.direction == AAUDIO_DIRECTION_INPUT { pulse.read } else { pulse.write };
        let mut error = 0;
        let bytes = frames as usize * self.config.bytes_per_frame();
        match unsafe { transfer(self.connection.load(Ordering::Acquire), buffer, bytes, &mut error) } {
            0 => Ok(()),
            _ => Err(error),
        }
    }

    fn join_worker(&self) {
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        match worker {
            Some(worker) if worker.thread().id() != std::thread::current().id() => drop(worker.join()),
            Some(worker) => *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker),
            None => {}
        }
    }
}

fn run_callbacks(stream: &'static Stream) {
    let config = stream.config;
    let Some(callback) = config.data_callback else { return };
    let mut buffer = vec![0u8; FRAMES_PER_BURST as usize * config.bytes_per_frame()];
    let handle = stream as *const Stream as *mut Stream;
    let input = config.direction == AAUDIO_DIRECTION_INPUT;
    while *stream.state() == AAUDIO_STREAM_STATE_STARTED {
        let moved = if input { stream.transfer(buffer.as_mut_ptr().cast(), FRAMES_PER_BURST) } else { Ok(()) };
        let result = moved.and_then(|()| {
            let wants = unsafe { callback(handle, config.data_user_data as *mut c_void, buffer.as_mut_ptr().cast(), FRAMES_PER_BURST) };
            if !input {
                stream.transfer(buffer.as_mut_ptr().cast(), FRAMES_PER_BURST)?;
            }
            Ok(wants)
        });
        match result {
            Ok(AAUDIO_CALLBACK_RESULT_CONTINUE) => {}
            Ok(_) => return stream.set_state(AAUDIO_STREAM_STATE_STOPPED),
            Err(error) => {
                log!("aaudio: the host audio stream failed: {}", pulse().map_or_else(String::new, |p| describe(p, error)));
                stream.set_state(AAUDIO_STREAM_STATE_DISCONNECTED);
                if let Some(on_error) = config.error_callback {
                    let user_data = config.error_user_data;
                    let handle = handle as usize;
                    std::thread::spawn(move || unsafe { on_error(handle as *mut Stream, user_data as *mut c_void, AAUDIO_ERROR_DISCONNECTED) });
                }
                return;
            }
        }
    }
}

unsafe fn stream<'a>(stream: *mut Stream) -> Option<&'a Stream> {
    unsafe { stream.as_ref() }
}

unsafe extern "C" fn create_stream_builder(out: *mut *mut Builder) -> i32 {
    if out.is_null() {
        return AAUDIO_ERROR_NULL;
    }
    let config = Config {
        direction: AAUDIO_DIRECTION_OUTPUT,
        format: AAUDIO_FORMAT_UNSPECIFIED,
        sample_rate: 0,
        channel_count: 0,
        capacity: 0,
        data_callback: None,
        data_user_data: 0,
        error_callback: None,
        error_user_data: 0,
    };
    unsafe { *out = Box::into_raw(Box::new(Builder(config))) };
    AAUDIO_OK
}

unsafe extern "C" fn builder_delete(builder: *mut Builder) -> i32 {
    if !builder.is_null() {
        drop(unsafe { Box::from_raw(builder) });
    }
    AAUDIO_OK
}

unsafe extern "C" fn set_direction(builder: *mut Builder, direction: i32) {
    unsafe { (*builder).0.direction = direction };
}

unsafe extern "C" fn set_format(builder: *mut Builder, format: i32) {
    unsafe { (*builder).0.format = format };
}

unsafe extern "C" fn set_sample_rate(builder: *mut Builder, rate: i32) {
    unsafe { (*builder).0.sample_rate = rate };
}

unsafe extern "C" fn set_channel_count(builder: *mut Builder, channels: i32) {
    unsafe { (*builder).0.channel_count = channels };
}

unsafe extern "C" fn set_buffer_capacity(builder: *mut Builder, frames: i32) {
    unsafe { (*builder).0.capacity = frames };
}

unsafe extern "C" fn set_data_callback(builder: *mut Builder, callback: Option<DataCallback>, user_data: *mut c_void) {
    unsafe {
        (*builder).0.data_callback = callback;
        (*builder).0.data_user_data = user_data as usize;
    }
}

unsafe extern "C" fn set_error_callback(builder: *mut Builder, callback: Option<ErrorCallback>, user_data: *mut c_void) {
    unsafe {
        (*builder).0.error_callback = callback;
        (*builder).0.error_user_data = user_data as usize;
    }
}

unsafe extern "C" fn ignore_builder_setting(_builder: *mut Builder, _value: i32) {}

unsafe extern "C" fn open_stream(builder: *mut Builder, out: *mut *mut Stream) -> i32 {
    let (Some(builder), false) = (unsafe { builder.as_ref() }, out.is_null()) else { return AAUDIO_ERROR_NULL };
    let mut config = builder.0;
    if ![AAUDIO_DIRECTION_OUTPUT, AAUDIO_DIRECTION_INPUT].contains(&config.direction) {
        return AAUDIO_ERROR_ILLEGAL_ARGUMENT;
    }
    config.format = match config.format {
        AAUDIO_FORMAT_UNSPECIFIED => AAUDIO_FORMAT_PCM_FLOAT,
        AAUDIO_FORMAT_PCM_I16 | AAUDIO_FORMAT_PCM_FLOAT => config.format,
        _ => return AAUDIO_ERROR_INVALID_FORMAT,
    };
    if config.sample_rate <= 0 {
        config.sample_rate = SAMPLE_RATE;
    }
    if config.channel_count <= 0 {
        config.channel_count = if config.direction == AAUDIO_DIRECTION_INPUT { 1 } else { 2 };
    }
    config.capacity = config.capacity.max(FRAMES_PER_BURST * BURSTS_PER_CAPACITY);
    let stream = Stream {
        config,
        buffer_size: AtomicI32::new(FRAMES_PER_BURST * BURSTS_PER_BUFFER),
        connection: AtomicUsize::new(0),
        state: Mutex::new(AAUDIO_STREAM_STATE_OPEN),
        changed: Condvar::new(),
        worker: Mutex::new(None),
    };
    log!(
        "aaudio: opened an {} stream, {} Hz, {} channels, format {}, callback {}",
        if config.direction == AAUDIO_DIRECTION_INPUT { "input" } else { "output" },
        config.sample_rate,
        config.channel_count,
        config.format,
        config.data_callback.is_some()
    );
    unsafe { *out = Box::into_raw(Box::new(stream)) };
    AAUDIO_OK
}

unsafe extern "C" fn request_start(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if [AAUDIO_STREAM_STATE_CLOSED, AAUDIO_STREAM_STATE_DISCONNECTED].contains(&*stream.state()) {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    stream.join_worker();
    let connected = stream.connect();
    if connected != AAUDIO_OK {
        return connected;
    }
    stream.set_state(AAUDIO_STREAM_STATE_STARTED);
    if stream.config.data_callback.is_some() {
        let worker = std::thread::Builder::new().name("aaudio".into()).spawn(move || run_callbacks(stream));
        *stream.worker.lock().unwrap_or_else(|e| e.into_inner()) = worker.ok();
    }
    AAUDIO_OK
}

unsafe extern "C" fn request_pause(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if stream.config.direction == AAUDIO_DIRECTION_INPUT {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    stream.set_state(AAUDIO_STREAM_STATE_PAUSED);
    stream.join_worker();
    AAUDIO_OK
}

unsafe extern "C" fn request_stop(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    stream.set_state(AAUDIO_STREAM_STATE_STOPPED);
    stream.join_worker();
    if stream.worker.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        stream.disconnect();
    }
    AAUDIO_OK
}

unsafe extern "C" fn close(handle: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(handle) }) else { return AAUDIO_ERROR_NULL };
    stream.set_state(AAUDIO_STREAM_STATE_CLOSED);
    stream.join_worker();
    if stream.worker.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    stream.disconnect();
    drop(unsafe { Box::from_raw(handle) });
    AAUDIO_OK
}

unsafe extern "C" fn get_state(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| *s.state())
}

unsafe extern "C" fn wait_for_state_change(stream: *mut Stream, input: i32, next: *mut i32, timeout_nanos: i64) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    let timeout = Duration::from_nanos(timeout_nanos.max(0) as u64);
    let (state, waited) = stream.changed.wait_timeout_while(stream.state(), timeout, |state| *state == input).unwrap_or_else(|e| e.into_inner());
    if let Some(next) = unsafe { next.as_mut() } {
        *next = *state;
    }
    if waited.timed_out() && *state == input { AAUDIO_ERROR_TIMEOUT } else { AAUDIO_OK }
}

unsafe extern "C" fn read(stream: *mut Stream, buffer: *mut c_void, frames: i32, _timeout_nanos: i64) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if stream.config.direction != AAUDIO_DIRECTION_INPUT || stream.config.data_callback.is_some() || frames < 0 {
        return AAUDIO_ERROR_ILLEGAL_ARGUMENT;
    }
    if *stream.state() != AAUDIO_STREAM_STATE_STARTED {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    match stream.transfer(buffer, frames) {
        Ok(()) => frames,
        Err(_) => AAUDIO_ERROR_DISCONNECTED,
    }
}

unsafe extern "C" fn set_buffer_size(stream: *mut Stream, frames: i32) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    let frames = frames.clamp(FRAMES_PER_BURST, stream.config.capacity);
    stream.buffer_size.store(frames, Ordering::Relaxed);
    frames
}

unsafe extern "C" fn get_buffer_size(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.buffer_size.load(Ordering::Relaxed))
}

unsafe extern "C" fn get_buffer_capacity(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.capacity)
}

unsafe extern "C" fn get_channel_count(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.channel_count)
}

unsafe extern "C" fn get_format(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.format)
}

unsafe extern "C" fn get_sample_rate(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.sample_rate)
}

unsafe extern "C" fn get_frames_per_burst(_stream: *mut Stream) -> i32 {
    FRAMES_PER_BURST
}

unsafe extern "C" fn get_xrun_count(_stream: *mut Stream) -> i32 {
    0
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "AAudio_createStreamBuilder" => create_stream_builder,
        "AAudioStreamBuilder_delete" => builder_delete,
        "AAudioStreamBuilder_openStream" => open_stream,
        "AAudioStreamBuilder_setDirection" => set_direction,
        "AAudioStreamBuilder_setFormat" => set_format,
        "AAudioStreamBuilder_setSampleRate" => set_sample_rate,
        "AAudioStreamBuilder_setChannelCount" => set_channel_count,
        "AAudioStreamBuilder_setBufferCapacityInFrames" => set_buffer_capacity,
        "AAudioStreamBuilder_setDataCallback" => set_data_callback,
        "AAudioStreamBuilder_setErrorCallback" => set_error_callback,
        "AAudioStreamBuilder_setPerformanceMode" => ignore_builder_setting,
        "AAudioStreamBuilder_setUsage" => ignore_builder_setting,
        "AAudioStreamBuilder_setInputPreset" => ignore_builder_setting,
        "AAudioStreamBuilder_setSharingMode" => ignore_builder_setting,
        "AAudioStream_close" => close,
        "AAudioStream_requestStart" => request_start,
        "AAudioStream_requestPause" => request_pause,
        "AAudioStream_requestStop" => request_stop,
        "AAudioStream_getState" => get_state,
        "AAudioStream_waitForStateChange" => wait_for_state_change,
        "AAudioStream_read" => read,
        "AAudioStream_setBufferSizeInFrames" => set_buffer_size,
        "AAudioStream_getBufferSizeInFrames" => get_buffer_size,
        "AAudioStream_getBufferCapacityInFrames" => get_buffer_capacity,
        "AAudioStream_getChannelCount" => get_channel_count,
        "AAudioStream_getFormat" => get_format,
        "AAudioStream_getSampleRate" => get_sample_rate,
        "AAudioStream_getFramesPerBurst" => get_frames_per_burst,
        "AAudioStream_getXRunCount" => get_xrun_count,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    static FRAMES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn silence(_stream: *mut Stream, _user: *mut c_void, data: *mut c_void, frames: i32) -> i32 {
        unsafe { std::ptr::write_bytes(data.cast::<f32>(), 0, frames as usize * 2) };
        FRAMES.fetch_add(frames as usize, Ordering::Relaxed);
        AAUDIO_CALLBACK_RESULT_CONTINUE
    }

    #[test]
    fn output_stream_pulls_frames_from_the_data_callback() {
        assert!(crate::bionic::resolve("AAudioStream_requestStart").is_some());
        if !available() {
            return;
        }
        unsafe {
            let mut builder = std::ptr::null_mut();
            assert_eq!(create_stream_builder(&mut builder), AAUDIO_OK);
            set_format(builder, AAUDIO_FORMAT_PCM_FLOAT);
            set_data_callback(builder, Some(silence), std::ptr::null_mut());
            let mut stream = std::ptr::null_mut();
            assert_eq!(open_stream(builder, &mut stream), AAUDIO_OK);
            builder_delete(builder);
            assert_eq!((get_sample_rate(stream), get_channel_count(stream)), (SAMPLE_RATE, 2));
            assert_eq!(request_start(stream), AAUDIO_OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request_stop(stream), AAUDIO_OK);
            let mut next = 0;
            assert_eq!(wait_for_state_change(stream, AAUDIO_STREAM_STATE_STARTED, &mut next, 1_000_000), AAUDIO_OK);
            assert_eq!(next, AAUDIO_STREAM_STATE_STOPPED);
            assert_eq!(close(stream), AAUDIO_OK);
        }
        let pulled = FRAMES.load(Ordering::Relaxed);
        assert!((SAMPLE_RATE as usize / 5..SAMPLE_RATE as usize).contains(&pulled), "{pulled} frames pulled in 300 ms");
    }
}
