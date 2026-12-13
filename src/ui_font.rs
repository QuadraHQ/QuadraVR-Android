use std::sync::OnceLock;

use ab_glyph::FontVec;

use crate::device;

const ROBLOX_UI_FONT: &str = "fonts/BuilderSans-Regular.otf";
const FALLBACK_FONT: &str = "/usr/share/fonts/noto/NotoSans-Regular.ttf";

pub fn font() -> Option<&'static FontVec> {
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
