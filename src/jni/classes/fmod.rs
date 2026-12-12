use super::{Call, Registry};
use crate::android::aaudio::{FRAMES_PER_BURST, SAMPLE_RATE};
use crate::jni::heap::Value;

fn yes(_call: &Call) -> Value {
    Value::Boolean(true)
}

fn output_sample_rate(_call: &Call) -> Value {
    Value::Int(SAMPLE_RATE)
}

fn output_block_size(_call: &Call) -> Value {
    Value::Int(FRAMES_PER_BURST)
}

pub fn register(registry: &mut Registry) {
    registry.insert("org/fmod/FMOD.checkInit", yes);
    registry.insert("org/fmod/FMOD.supportsAAudio", yes);
    registry.insert("org/fmod/FMOD.supportsLowLatency", yes);
    registry.insert("org/fmod/FMOD.getOutputSampleRate", output_sample_rate);
    registry.insert("org/fmod/FMOD.getOutputBlockSize", output_block_size);
}
