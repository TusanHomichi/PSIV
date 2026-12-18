//! Shared desktop shell UI primitives, pixel typography, focus navigation
//! stack, Pause / System drawer, and four-tab Options overlay for
//! `psiv-bevy-window`.

mod font;
mod hud;
#[cfg(test)]
mod hud_toast_tests;
mod mods;
mod nav;
mod options;
mod pause_drawer;
mod screenshot;
mod setup;
#[cfg(test)]
mod tests;
mod theme;
mod toast;
mod widgets;

pub use font::{SHELL_PIXEL_FONT_FAMILY, ShellFont, build_shell_pixel_ttf, supports_char};
pub use hud::{
    CornerHudDevCard, CornerHudDevLabel, CornerHudFpsCard, CornerHudFpsLabel, CornerHudInput,
    CornerHudPausedCard, CornerHudRoot, CornerHudSnapshot, CornerHudState, CornerHudTurboCard,
    CornerHudTurboLabel, FpsTracker, SHELL_HUD_Z_INDEX,
};
pub use mods::{
    MODS_ROW_SCROLL_STEP_PX, ModsCloseButton, ModsCloseLabel, ModsFooter, ModsHudBanner,
    ModsHudBannerLabel, ModsHudBar, ModsHudButton, ModsHudButtonLabel, ModsHudRoot, ModsNoticeCard,
    ModsNoticeContainer, ModsNoticeDetail, ModsNoticeDismissButton, ModsNoticeDismissLabel,
    ModsNoticeTitle, ModsOverlayRoot, ModsPanel, ModsProblemText, ModsReadOnlyText,
    ModsReloadButton, ModsRescanButton, ModsRowCard, ModsRowMoveButton, ModsRowToggleButton,
    ModsRowsList, ModsRowsScroll, ModsSaveProfileText, ModsSourceSummaryText, ModsState,
    ModsStatusText, ModsSuggestButton, SHELL_MODS_HUD_Z_INDEX, SHELL_MODS_Z_INDEX,
};
pub use nav::{
    PromptAction, ShellNavStack, ShellOverlay, can_open_pause_from_session,
    gamepad_button_prompt_action, prompt_keycap,
};
#[cfg(test)]
pub(crate) use options::StatusTone;
pub use options::{
    OPTIONS_ROW_SCROLL_STEP_PX, OptionsBindingSlotButton, OptionsBindingSlotLabel,
    OptionsCloseButton, OptionsCloseLabel, OptionsDeadzoneFill, OptionsDeadzoneLabel,
    OptionsDeadzoneMarker, OptionsDescriptionText, OptionsFooter, OptionsHeaderBadge,
    OptionsOverlayRoot, OptionsPanel, OptionsResetTabButton, OptionsRowButton, OptionsRowLabel,
    OptionsRowModifiedDot, OptionsRowStepButton, OptionsRowValueText, OptionsRowsList,
    OptionsRowsScroll, OptionsSliderFill, OptionsState, OptionsStatusText, OptionsTabButton,
    OptionsTabLabel, OptionsTabsBar, OptionsTogglePill, OptionsToggleText, SHELL_OPTIONS_Z_INDEX,
};
pub use pause_drawer::{
    LEGEND_SCROLL_STEP_PX, PauseBackButton, PauseConfirmButton, PauseDescriptionText,
    PauseDrawerBody, PauseDrawerFooter, PauseDrawerPanel, PauseDrawerRoot, PauseLegendScroll,
    PauseMenuButton, PauseRowLabel, SHELL_PAUSE_Z_INDEX, SHELL_UI_CAMERA_ORDER,
    SHELL_UI_RENDER_LAYER, ShellInitialOverlay, ShellState, ShellUiCamera, install_shell,
};
pub use screenshot::{ScreenshotState, image_to_rgb24, install_screenshot_capture};
pub use setup::{
    SHELL_SETUP_Z_INDEX, SetupAction, SetupActionButton, SetupOverlayRoot, SetupScreenMode,
    SetupState, install_setup_ui,
};
pub use theme::{
    BADGE_BG, BORDER_FOCUS, BORDER_GLASS, BORDER_SUBTLE, CLOSE_DURATION_SECS, DIVIDER_COLOR,
    GLASS_DRAWER_BG, GLASS_PANEL_BG, GLASS_SURFACE, GLASS_SURFACE_DEEP, GLASS_SURFACE_DISABLED,
    GLASS_SURFACE_FOCUS, OPEN_DURATION_SECS, OverlayBounds, OverlayRect, PILL_OFF_BG, PILL_ON_BG,
    PanelTransition, SCRIM_DRAWER, SCRIM_MODAL, SLIDE_OFFSET_PX, TEXT_BODY, TEXT_CYAN, TEXT_ERROR,
    TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, TEXT_SECTION, TEXT_SHADOW, TEXT_WHITE, TRACK_BG,
    drawer_width_px, pause_drawer_scale, scaled_border_width, scaled_font, scaled_radius,
    ui_scale_factor,
};
pub use toast::{
    MAX_STACKED_TOASTS, SHELL_TOAST_Z_INDEX, TOAST_FADE_SECS, TOAST_HOLD_SECS, ToastCard,
    ToastEntry, ToastOverlayRoot, ToastQueue, ToastStack, ToastState, ToastTick, ToastTone,
};
pub use widgets::{
    ShellFadeColor, description_box_node, divider_node, drawer_panel_node, menu_row_style,
    modal_panel_node, scrim_node, spawn_prompt_footer, spawn_section_header, text_bundle,
};
