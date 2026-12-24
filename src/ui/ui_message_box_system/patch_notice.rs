use std::{fs, path::PathBuf};

use directories::ProjectDirs;

const CONTENT: &str = include_str!(concat!(env!("OUT_DIR"), "/patch-notice.txt"));

pub(super) fn latest() -> Option<(&'static str, &'static str)> {
    let (version, notes) = CONTENT.split_once('\n')?;
    let notes = notes.trim();
    (!version.is_empty() && !notes.is_empty()).then_some((version, notes))
}

fn dismissal_path() -> Option<PathBuf> {
    let project = ProjectDirs::from("", "", "rose-offline-client")?;
    Some(project.data_local_dir().join("dismissed-patch-notice"))
}

pub(super) fn dismissed(version: &str) -> bool {
    dismissal_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .is_some_and(|saved| saved == version)
}

pub(super) fn dismiss(version: &str) {
    if let Some(path) = dismissal_path() {
        let result = fs::create_dir_all(path.parent().expect("notice storage directory"))
            .and_then(|_| fs::write(path, version));
        if let Err(error) = result {
            log::warn!("Could not save patch notice dismissal: {error}");
        }
    }
}
