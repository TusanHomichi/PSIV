use std::sync::Mutex;

use psiv_data::PackOverlay;
use psiv_frame::battle::art::Pictures as BattlePictures;
use psiv_frame::surface::Sheet;

/// Interactive-style battle asset source over `PackOverlay`, matching
/// `psiv-godot`'s `PackAssets` policy so sandbox battles with 320x160
/// backgrounds and non-CRAM enemy pixels render cleanly while recording art
/// diagnostics, yet failing closed whenever a referenced battle art sheet
/// cannot be read or decoded.
pub(crate) struct HostBattleAssets {
    overlay: PackOverlay,
    diagnostics: Mutex<Vec<String>>,
    sheet_errors: Mutex<Vec<String>>,
}

impl HostBattleAssets {
    pub(crate) fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay,
            diagnostics: Mutex::new(Vec::new()),
            sheet_errors: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub(crate) fn take_sheet_errors(&self) -> Vec<String> {
        self.sheet_errors
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    fn has_sheet_errors(&self) -> bool {
        self.sheet_errors
            .lock()
            .is_ok_and(|guard| !guard.is_empty())
    }
}

impl BattlePictures for HostBattleAssets {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        match self.overlay.sheet(path) {
            Ok(sheet) => Ok(sheet),
            Err(err) => {
                let message = format!("battle art sheet {path}: {err}");
                if let Ok(mut guard) = self.sheet_errors.lock() {
                    guard.push(message.clone());
                }
                Err(message)
            }
        }
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        if let Ok(mut guard) = self.diagnostics.lock() {
            guard.push(error.clone());
        }
        if self.has_sheet_errors() {
            return Err(error);
        }
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        if let Ok(mut guard) = self.diagnostics.lock() {
            guard.push(format!("unknown_colour:{path}"));
        }
        Ok(())
    }
}
