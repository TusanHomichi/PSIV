use std::cell::RefCell;

use psiv_data::PackOverlay;
use psiv_frame::battle::art::Pictures;
use psiv_frame::surface::Sheet;

/// Interactive-style asset source matching `psiv-godot`'s `PackAssets`
/// policy: decodes indexed PNGs from `packs/sandbox` while recording mod-pack
/// geometry/palette diagnostics (sandbox `00_Meadow.png` is 320x160 and
/// `slime.png` uses non-CRAM RGB values) without aborting the stage.
pub(crate) struct SandboxPictures {
    overlay: PackOverlay,
    diagnostics: RefCell<Vec<String>>,
}

impl SandboxPictures {
    pub(crate) fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay,
            diagnostics: RefCell::new(Vec::new()),
        }
    }
}

impl Pictures for SandboxPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.overlay.sheet(path)
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        self.diagnostics.borrow_mut().push(error);
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        self.diagnostics
            .borrow_mut()
            .push(format!("unknown_colour:{path}"));
        Ok(())
    }
}
