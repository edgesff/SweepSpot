//! Where SweepSpot keeps its files: settings, the room plan and the autosaved session.
//!
//! The app is portable: everything goes into one folder next to the exe ([`PORTABLE_FOLDER`]),
//! so the exe and that folder can be moved or copied to a USB stick or another PC, and nothing
//! is left behind anywhere else. The per-user folder of the OS (`%APPDATA%\SweepSpot\data` on
//! Windows) is used only when the exe's folder cannot be written (Program Files, a read-only
//! share), when the exe runs from the temp folder (opened straight from a zip, which Windows
//! unpacks there and later deletes), or when it sits inside a macOS app bundle.
//!
//! When that folder is first created, the files of earlier builds are copied into it, so
//! updating keeps the user's settings, room and session: from the folder they kept next to the
//! exe, and from the per-user folders used before that. Both still carry the app's old name,
//! Speaker Position Helper.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The folder created next to the exe.
pub const PORTABLE_FOLDER: &str = "SweepSpot data";
/// Same, for builds made before the rename.
const OLD_PORTABLE_FOLDER: &str = "Speaker Position Helper data";
/// The name the per-user folders of builds before the rename were made from.
const OLD_NAME: &str = "Speaker Position Helper";

#[derive(Debug, Clone, PartialEq)]
struct Place {
    folder: PathBuf,
    portable: bool,
}

fn place() -> Option<&'static Place> {
    static PLACE: OnceLock<Option<Place>> = OnceLock::new();
    PLACE
        .get_or_init(|| {
            let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
            let per_user = directories::ProjectDirs::from("", "", "SweepSpot").map(|d| d.data_dir().to_path_buf());
            resolve(exe_dir.as_deref(), per_user, &old_folders(exe_dir.as_deref()))
        })
        .as_ref()
}

/// Path of one of the app's files (`settings.json`, `planner.json`, the autosaves).
pub fn file(name: &str) -> Option<PathBuf> {
    place().map(|p| p.folder.join(name))
}

/// The folder, to show the user (About box).
pub fn folder() -> Option<&'static Path> {
    place().map(|p| p.folder.as_path())
}

/// Whether the files are kept next to the exe.
pub fn is_portable() -> bool {
    place().is_some_and(|p| p.portable)
}

/// Open the folder in the file manager.
pub fn open_folder() {
    let Some(dir) = folder() else { return };
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

/// Where earlier builds kept their files, most recent first (the first copy of a file wins).
fn old_folders(exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = exe_dir.map(|d| d.join(OLD_PORTABLE_FOLDER)).into_iter().collect();
    if let Some(d) = directories::ProjectDirs::from("", "", OLD_NAME) {
        folders.push(d.config_dir().to_path_buf());
        folders.push(d.data_dir().to_path_buf());
    }
    folders
}

/// The folder next to the exe if allowed and writable, else the per-user one if writable.
fn resolve(exe_dir: Option<&Path>, per_user: Option<PathBuf>, old: &[PathBuf]) -> Option<Place> {
    let portable = exe_dir.filter(|d| portable_allowed(d)).map(|d| d.join(PORTABLE_FOLDER));
    let candidates = portable.map(|f| (f, true)).into_iter().chain(per_user.map(|f| (f, false)));
    for (folder, portable) in candidates {
        let fresh = !folder.exists();
        if writable(&folder) {
            if fresh {
                for from in old {
                    copy_missing_files(from, &folder);
                }
            }
            return Some(Place { folder, portable });
        }
        if fresh {
            let _ = std::fs::remove_dir(&folder);
        }
    }
    None
}

fn portable_allowed(exe_dir: &Path) -> bool {
    let in_temp = std::env::temp_dir()
        .canonicalize()
        .ok()
        .zip(exe_dir.canonicalize().ok())
        .is_some_and(|(t, e)| e.starts_with(t));
    let in_app_bundle = cfg!(target_os = "macos") && exe_dir.to_string_lossy().contains(".app/Contents/");
    !in_temp && !in_app_bundle
}

/// Creates `dir` if needed and checks that a file can be written in it.
fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Copies the files (not folders, not half-written `.tmp` files) of `from` into `to`, keeping
/// any that already exist there.
fn copy_missing_files(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_tmp = path.extension().is_some_and(|e| e == "tmp");
        if !path.is_file() || is_tmp {
            continue;
        }
        let target = to.join(entry.file_name());
        if !target.exists() {
            let _ = std::fs::copy(&path, &target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder under the crate's target dir: not under the temp folder, where portable
    /// mode is refused.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/storage-test")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn portable_folder_next_to_exe_with_old_files_copied_once() {
        let root = scratch("portable");
        let exe_dir = root.join("app");
        let (old_portable, old_config, old_data) =
            (root.join("old-portable"), root.join("old-config"), root.join("old-data"));
        write(&old_portable, "settings.json", "newest");
        write(&old_config, "settings.json", "older");
        write(&old_config, "planner.json", "room");
        write(&old_config, "planner.json.tmp", "half");
        write(&old_data, "autosave.sphs", "session");

        let old = [old_portable, old_config, old_data];
        let place = resolve(Some(&exe_dir), Some(root.join("per-user")), &old).unwrap();
        let folder = exe_dir.join(PORTABLE_FOLDER);
        assert_eq!(place, Place { folder: folder.clone(), portable: true });
        assert_eq!(read(&folder, "settings.json"), "newest", "the most recent copy wins");
        assert_eq!(read(&folder, "planner.json"), "room");
        assert_eq!(read(&folder, "autosave.sphs"), "session");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3, "no .tmp, no probe file");
        assert!(!root.join("per-user").exists());

        // Later runs leave the folder alone (a deleted file is not brought back).
        std::fs::remove_file(folder.join("settings.json")).unwrap();
        resolve(Some(&exe_dir), Some(root.join("per-user")), &old).unwrap();
        assert!(!folder.join("settings.json").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exe_in_temp_folder_uses_the_per_user_folder() {
        let root = scratch("zip");
        let exe_dir = std::env::temp_dir().join(format!("sph-storage-zip-{}", std::process::id()));
        std::fs::create_dir_all(&exe_dir).unwrap();
        write(&root.join("old"), "settings.json", "kept");

        let place = resolve(Some(&exe_dir), Some(root.join("per-user")), &[root.join("old")]).unwrap();
        assert_eq!(place, Place { folder: root.join("per-user"), portable: false });
        assert_eq!(read(&place.folder, "settings.json"), "kept");
        assert!(!exe_dir.join(PORTABLE_FOLDER).exists());

        let _ = std::fs::remove_dir_all(&exe_dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_exe_folder_uses_the_per_user_folder() {
        let root = scratch("no-exe");
        let place = resolve(None, Some(root.join("per-user")), &[]).unwrap();
        assert_eq!(place, Place { folder: root.join("per-user"), portable: false });
        assert_eq!(resolve(None, None, &[]), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
