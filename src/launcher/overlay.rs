use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct OverlaySettings {
    pub enabled: bool,
    pub transparent: bool,
    pub fps: bool,
    pub cpu: bool,
    pub ram: bool,
    pub fps_graph: bool,
    pub frame_graph: bool,
    pub frame_time: bool,
    pub slow_frame: bool,
    pub refresh_rate: bool,
    pub eye_resolution: bool,
    pub gpu: bool,
    pub vram: bool,
    pub gpu_temperature: bool,
    pub logo: bool,
    graph_history: usize,
    visibility: usize,
    position: usize,
    size: usize,
    glance_depth: usize,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            transparent: true,
            fps: true,
            cpu: true,
            ram: true,
            logo: true,
            fps_graph: false,
            frame_graph: false,
            frame_time: false,
            slow_frame: false,
            refresh_rate: false,
            eye_resolution: false,
            gpu: false,
            vram: false,
            gpu_temperature: false,
            graph_history: 1,
            visibility: 0,
            position: 0,
            size: 1,
            glance_depth: 1,
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    Toggle(fn(&mut OverlaySettings) -> &mut bool),
    Choice(fn(&mut OverlaySettings) -> &mut usize, &'static [&'static str]),
}

impl Field {
    fn value(self, mut settings: OverlaySettings) -> &'static str {
        match self {
            Self::Toggle(field) => super::on_off(*field(&mut settings)),
            Self::Choice(field, choices) => choices[*field(&mut settings)],
        }
    }

    fn change(self, settings: &mut OverlaySettings, backwards: bool) {
        match self {
            Self::Toggle(field) => {
                let enabled = field(settings);
                *enabled = !*enabled;
            }
            Self::Choice(field, choices) => {
                let selected = field(settings);
                *selected = super::cycle(*selected, choices.len(), backwards);
            }
        }
    }
}

const OPTIONS: &[(&str, &str, Field)] = &[
    ("enabled", "enabled", Field::Toggle(|s| &mut s.enabled)),
    ("fps", "fps", Field::Toggle(|s| &mut s.fps)),
    ("fps_graph", "fps graph", Field::Toggle(|s| &mut s.fps_graph)),
    ("frame_time", "frame time", Field::Toggle(|s| &mut s.frame_time)),
    ("frame_graph", "frame time graph", Field::Toggle(|s| &mut s.frame_graph)),
    ("slow_frame", "p99 frame time", Field::Toggle(|s| &mut s.slow_frame)),
    ("cpu", "process cpu", Field::Toggle(|s| &mut s.cpu)),
    ("ram", "process ram", Field::Toggle(|s| &mut s.ram)),
    ("gpu", "gpu load", Field::Toggle(|s| &mut s.gpu)),
    ("vram", "gpu vram", Field::Toggle(|s| &mut s.vram)),
    ("gpu_temperature", "gpu temperature", Field::Toggle(|s| &mut s.gpu_temperature)),
    ("refresh_rate", "headset refresh", Field::Toggle(|s| &mut s.refresh_rate)),
    ("eye_resolution", "eye resolution", Field::Toggle(|s| &mut s.eye_resolution)),
    (
        "graph_history",
        "graph history",
        Field::Choice(|s| &mut s.graph_history, &["10s", "30s", "60s"]),
    ),
    (
        "visibility",
        "visibility",
        Field::Choice(|s| &mut s.visibility, &["look down", "always"]),
    ),
    (
        "glance_depth",
        "look angle",
        Field::Choice(|s| &mut s.glance_depth, &["shallow", "normal", "deep"]),
    ),
    (
        "position",
        "position",
        Field::Choice(|s| &mut s.position, &["left", "center", "right"]),
    ),
    ("size", "size", Field::Choice(|s| &mut s.size, &["small", "medium", "large"])),
    ("transparent", "transparent", Field::Toggle(|s| &mut s.transparent)),
    ("logo", "quadra logo", Field::Toggle(|s| &mut s.logo)),
];

impl OverlaySettings {
    pub(super) const ROWS: usize = OPTIONS.len();

    pub(super) fn rows(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        OPTIONS.iter().map(move |&(_, label, field)| (label, field.value(self)))
    }

    pub(super) fn change(&mut self, row: usize, backwards: bool) {
        OPTIONS[row].2.change(self, backwards);
    }

    pub(super) fn load(value: &Value) -> Self {
        let mut settings = Self::default();
        for &(key, _, field) in OPTIONS {
            match field {
                Field::Toggle(field) => {
                    if let Some(enabled) = value[key].as_bool() {
                        *field(&mut settings) = enabled;
                    }
                }
                Field::Choice(field, choices) => {
                    if let Some(index) = choices.iter().position(|&choice| Some(choice) == value[key].as_str()) {
                        *field(&mut settings) = index;
                    }
                }
            }
        }
        settings
    }

    pub(super) fn save(self) -> Value {
        OPTIONS
            .iter()
            .map(|&(key, _, field)| {
                let value = field.value(self);
                (
                    key.to_owned(),
                    match field {
                        Field::Toggle(_) => Value::Bool(value == "on"),
                        Field::Choice(..) => Value::from(value),
                    },
                )
            })
            .collect()
    }

    pub fn history_seconds(self) -> u64 {
        [10, 30, 60][self.graph_history]
    }

    pub fn always_visible(self) -> bool {
        self.visibility == 1
    }

    pub fn horizontal_offset(self) -> f32 {
        [-0.24, 0.0, 0.24][self.position]
    }

    pub fn scale(self) -> f32 {
        [0.8, 1.0, 1.25][self.size]
    }

    pub fn look_angle(self) -> f32 {
        [18.0, 25.0, 35.0][self.glance_depth]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_preferences_keep_their_values_and_new_preferences_get_defaults() {
        let loaded = OverlaySettings::load(&serde_json::json!({"cpu": false, "size": "invalid"}));
        assert!(!loaded.cpu);
        assert!(loaded.ram);
        assert!(!loaded.fps_graph);
        assert_eq!(loaded.scale(), 1.0);
        assert_eq!(loaded.history_seconds(), 30);
        let mut changed = loaded;
        for row in 0..OverlaySettings::ROWS {
            changed.change(row, false);
        }
        assert!(changed == OverlaySettings::load(&changed.save()));
    }
}
