//! Native popup menu model (tray menu, layout-editor template menu) rendered by the platform
//! crate with `TrackPopupMenuEx`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MenuItem {
    Command { id: u32, label: String, checked: bool, enabled: bool },
    Submenu { label: String, items: Vec<MenuItem>, enabled: bool },
    Separator,
}
