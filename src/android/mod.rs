pub mod aaudio;
mod assets;
mod configuration;
pub mod keycodes;
pub mod looper;
mod input_bar;
mod present;
pub mod vulkan;
pub mod window;

use std::collections::HashMap;

pub(crate) use crate::bionic::register;
pub(crate) use present::Staging;

pub fn register_all(table: &mut HashMap<&'static str, usize>) {
    window::register(table);
    looper::register(table);
    configuration::register(table);
    assets::register(table);
    aaudio::register(table);
}
