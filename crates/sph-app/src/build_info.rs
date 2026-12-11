//! The version shown in the title bar and the About box, and where the app keeps its files.

use crate::{storage, AppWindow};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn setup(ui: &AppWindow) {
    ui.set_version_label(format!("v{VERSION}").into());
    let folder = storage::folder().map(|p| p.display().to_string()).unwrap_or_default();
    let where_text = if folder.is_empty() {
        "Settings could not be saved: no folder is available.".to_string()
    } else if storage::is_portable() {
        format!("Portable mode: your settings, room plan and autosaved session are saved next to the app, in\n{folder}")
    } else {
        format!("Your settings, room plan and autosaved session are saved in\n{folder}")
    };
    ui.set_about_version(format!("Version {VERSION}").into());
    ui.set_about_storage(where_text.into());
    ui.on_open_data_folder(storage::open_folder);
}
