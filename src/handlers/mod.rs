//! Input handling: a key, click or paste changes `AppState`. What a screen
//! lists comes from `view_model`, never from `ui`.

pub(crate) mod dispatch;
pub(crate) mod keyboard;
pub(crate) mod mcp_popup;
pub(crate) mod mouse;
pub(crate) mod pane;
pub(crate) mod search;
pub(crate) mod tasks;
