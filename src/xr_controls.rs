use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Result;
use openxr as xr;

use crate::log;

pub const CHANNELS: usize = 28;
const HAPTIC_PULSE_NANOS: i64 = 200_000_000;
const HAPTIC_RENEW_NANOS: i64 = 100_000_000;
const BUTTON_SELECT_CHANNEL: usize = 26;

enum Kind {
    Button,
    Analog,
}

struct Input {
    name: &'static str,
    kind: Kind,
    slot: usize,
    touch: &'static str,
    index: Option<&'static str>,
    simple: Option<&'static str>,
    vive: Option<&'static str>,
}

const fn button(name: &'static str, slot: usize, touch: &'static str, index: Option<&'static str>, simple: Option<&'static str>, vive: Option<&'static str>) -> Input {
    Input { name, kind: Kind::Button, slot, touch, index, simple, vive }
}

const fn analog(name: &'static str, slot: usize, touch: &'static str, index: Option<&'static str>, simple: Option<&'static str>, vive: Option<&'static str>) -> Input {
    Input { name, kind: Kind::Analog, slot, touch, index, simple, vive }
}

const INPUTS: &[Input] = &[
    button("left_x", 24, "/user/hand/left/input/x/click", Some("/user/hand/left/input/a/click"), None, None),
    button("left_y", 25, "/user/hand/left/input/y/click", Some("/user/hand/left/input/b/click"), None, None),
    button("left_thumbstick_click", 0, "/user/hand/left/input/thumbstick/click", Some("/user/hand/left/input/thumbstick/click"), None, Some("/user/hand/left/input/trackpad/click")),
    button("menu", BUTTON_SELECT_CHANNEL, "/user/hand/left/input/menu/click", None, Some("/user/hand/left/input/menu/click"), Some("/user/hand/left/input/menu/click")),
    button("right_a", 22, "/user/hand/right/input/a/click", Some("/user/hand/right/input/a/click"), None, None),
    button("right_b", 23, "/user/hand/right/input/b/click", Some("/user/hand/right/input/b/click"), None, Some("/user/hand/right/input/menu/click")),
    button("right_thumbstick_click", 9, "/user/hand/right/input/thumbstick/click", Some("/user/hand/right/input/thumbstick/click"), None, Some("/user/hand/right/input/trackpad/click")),
    analog("left_trigger", 3, "/user/hand/left/input/trigger/value", Some("/user/hand/left/input/trigger/value"), Some("/user/hand/left/input/select/click"), Some("/user/hand/left/input/trigger/value")),
    analog("left_grip", 4, "/user/hand/left/input/squeeze/value", Some("/user/hand/left/input/squeeze/value"), None, Some("/user/hand/left/input/squeeze/click")),
    analog("left_thumbstick_x", 1, "/user/hand/left/input/thumbstick/x", Some("/user/hand/left/input/thumbstick/x"), None, Some("/user/hand/left/input/trackpad/x")),
    analog("left_thumbstick_y", 2, "/user/hand/left/input/thumbstick/y", Some("/user/hand/left/input/thumbstick/y"), None, Some("/user/hand/left/input/trackpad/y")),
    analog("right_trigger", 12, "/user/hand/right/input/trigger/value", Some("/user/hand/right/input/trigger/value"), Some("/user/hand/right/input/select/click"), Some("/user/hand/right/input/trigger/value")),
    analog("right_grip", 13, "/user/hand/right/input/squeeze/value", Some("/user/hand/right/input/squeeze/value"), None, Some("/user/hand/right/input/squeeze/click")),
    analog("right_thumbstick_x", 10, "/user/hand/right/input/thumbstick/x", Some("/user/hand/right/input/thumbstick/x"), None, Some("/user/hand/right/input/trackpad/x")),
    analog("right_thumbstick_y", 11, "/user/hand/right/input/thumbstick/y", Some("/user/hand/right/input/thumbstick/y"), None, Some("/user/hand/right/input/trackpad/y")),
];

const SNAPPING_SLOTS: [usize; 4] = [3, 4, 12, 13];
const HANDS: [&str; 2] = ["left", "right"];
const PROFILES: [&str; 4] = [
    "/interaction_profiles/oculus/touch_controller",
    "/interaction_profiles/valve/index_controller",
    "/interaction_profiles/khr/simple_controller",
    "/interaction_profiles/htc/vive_controller",
];

enum Action {
    Button(xr::Action<bool>),
    Analog(xr::Action<f32>),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HandPose {
    pub position: [f32; 3],
    pub orientation: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub connected: bool,
    pub hands: [Option<HandPose>; 2],
    pub channels: [f32; CHANNELS],
}

pub struct Controls {
    set: xr::ActionSet,
    actions: Vec<Action>,
    grips: [xr::Space; 2],
    aims: [xr::Space; 2],
    haptics: [xr::Action<xr::Haptic>; 2],
    haptic_applied: [f32; 2],
    haptic_renew_at: [i64; 2],
    channels: [f32; CHANNELS],
}

static HAPTIC_REQUEST: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

pub fn request_haptics(hand: usize, amplitude: f32) {
    if hand < 2 {
        HAPTIC_REQUEST[hand].store(amplitude.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

fn path(instance: &xr::Instance, text: &str) -> Result<xr::Path> {
    Ok(instance.string_to_path(text)?)
}

impl Controls {
    pub fn new(instance: &xr::Instance, session: &xr::Session<xr::Vulkan>) -> Result<Controls> {
        let set = instance.create_action_set("roblox", "Roblox", 0)?;
        let actions = INPUTS
            .iter()
            .map(|input| {
                Ok(match input.kind {
                    Kind::Button => Action::Button(set.create_action::<bool>(input.name, input.name, &[])?),
                    Kind::Analog => Action::Analog(set.create_action::<f32>(input.name, input.name, &[])?),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let grip_actions = [set.create_action::<xr::Posef>("left_grip_pose", "left grip pose", &[])?, set.create_action::<xr::Posef>("right_grip_pose", "right grip pose", &[])?];
        let aim_actions = [set.create_action::<xr::Posef>("left_aim_pose", "left aim pose", &[])?, set.create_action::<xr::Posef>("right_aim_pose", "right aim pose", &[])?];
        let haptics = [set.create_action::<xr::Haptic>("left_haptic", "left haptic", &[])?, set.create_action::<xr::Haptic>("right_haptic", "right haptic", &[])?];
        for (column, profile) in PROFILES.iter().enumerate() {
            let mut bindings = Vec::new();
            for (input, action) in INPUTS.iter().zip(&actions) {
                let source = match column {
                    0 => Some(input.touch),
                    1 => input.index,
                    2 => input.simple,
                    _ => input.vive,
                };
                let Some(source) = source else { continue };
                let binding = path(instance, source)?;
                bindings.push(match action {
                    Action::Button(a) => xr::Binding::new(a, binding),
                    Action::Analog(a) => xr::Binding::new(a, binding),
                });
            }
            for hand in 0..2 {
                bindings.push(xr::Binding::new(&grip_actions[hand], path(instance, &format!("/user/hand/{}/input/grip/pose", HANDS[hand]))?));
                bindings.push(xr::Binding::new(&aim_actions[hand], path(instance, &format!("/user/hand/{}/input/aim/pose", HANDS[hand]))?));
                bindings.push(xr::Binding::new(&haptics[hand], path(instance, &format!("/user/hand/{}/output/haptic", HANDS[hand]))?));
            }
            if let Err(error) = instance.suggest_interaction_profile_bindings(path(instance, profile)?, &bindings) {
                log!("xr: {profile} bindings were refused ({error})");
            }
        }
        session.attach_action_sets(&[&set])?;
        let grips = [grip_actions[0].create_space(session, xr::Path::NULL, xr::Posef::IDENTITY)?, grip_actions[1].create_space(session, xr::Path::NULL, xr::Posef::IDENTITY)?];
        let aims = [aim_actions[0].create_space(session, xr::Path::NULL, xr::Posef::IDENTITY)?, aim_actions[1].create_space(session, xr::Path::NULL, xr::Posef::IDENTITY)?];
        log!("xr: controller actions ready");
        Ok(Controls { set, actions, grips, aims, haptics, haptic_applied: [0.0; 2], haptic_renew_at: [0; 2], channels: [0.0; CHANNELS] })
    }

    fn apply_haptics(&mut self, session: &xr::Session<xr::Vulkan>, time: xr::Time) {
        for hand in 0..2 {
            let amplitude = f32::from_bits(HAPTIC_REQUEST[hand].load(Ordering::Relaxed));
            if amplitude <= 0.0 {
                if self.haptic_applied[hand] > 0.0 {
                    let _ = self.haptics[hand].stop_feedback(session, xr::Path::NULL);
                }
                self.haptic_applied[hand] = 0.0;
                continue;
            }
            if amplitude == self.haptic_applied[hand] && time.as_nanos() < self.haptic_renew_at[hand] {
                continue;
            }
            let vibration = xr::HapticVibration::new().duration(xr::Duration::from_nanos(HAPTIC_PULSE_NANOS)).frequency(xr::FREQUENCY_UNSPECIFIED).amplitude(amplitude);
            if self.haptics[hand].apply_feedback(session, xr::Path::NULL, &vibration).is_ok() {
                self.haptic_applied[hand] = amplitude;
                self.haptic_renew_at[hand] = time.as_nanos() + HAPTIC_RENEW_NANOS;
            }
        }
    }

    pub fn sample(&mut self, session: &xr::Session<xr::Vulkan>, world: &xr::Space, time: xr::Time) -> Snapshot {
        let mut snapshot = Snapshot { connected: false, hands: [None; 2], channels: self.channels };
        if session.sync_actions(&[(&self.set).into()]).is_err() {
            self.channels = [0.0; CHANNELS];
            snapshot.channels = self.channels;
            return snapshot;
        }
        snapshot.connected = true;
        self.apply_haptics(session, time);
        for (input, action) in INPUTS.iter().zip(&self.actions) {
            let value = match action {
                Action::Button(a) => a.state(session, xr::Path::NULL).ok().filter(|s| s.is_active).map(|s| if s.current_state { 1.0 } else { 0.0 }),
                Action::Analog(a) => a.state(session, xr::Path::NULL).ok().filter(|s| s.is_active).map(|s| {
                    let v = s.current_state;
                    if SNAPPING_SLOTS.contains(&input.slot) {
                        if v > 0.99 { 1.0 } else if v < 0.01 { 0.0 } else { v }
                    } else {
                        v
                    }
                }),
            };
            // An inactive action (runtime menu has focus, controller asleep) must read as released, or a button held when the menu opened stays stuck.
            let value = value.unwrap_or(0.0);
            if (self.channels[input.slot] > 0.5) != (value > 0.5) {
                log!("xr: {} {}", input.name, if value > 0.5 { "down" } else { "up" });
            }
            self.channels[input.slot] = value;
        }
        snapshot.channels = self.channels;
        for hand in 0..2 {
            let Ok(grip) = self.grips[hand].locate(world, time) else { continue };
            if !grip.location_flags.contains(xr::SpaceLocationFlags::POSITION_VALID) {
                continue;
            }
            let mut orientation = grip.pose.orientation;
            if let Ok(aim) = self.aims[hand].locate(world, time)
                && aim.location_flags.contains(xr::SpaceLocationFlags::ORIENTATION_VALID)
            {
                orientation = aim.pose.orientation;
            }
            snapshot.hands[hand] = Some(HandPose {
                position: [grip.pose.position.x, grip.pose.position.y, grip.pose.position.z],
                orientation: [orientation.x, orientation.y, orientation.z, orientation.w],
            });
        }
        snapshot
    }
}
