use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Write},
    net::IpAddr,
    path::{Path, PathBuf},
};

use directories::ProjectDirs;
use rose_game_common::components::CharacterInfo;
use serde::Serialize;

use crate::{
    protocol::ServerEndpoint,
    resources::{ServerConfiguration, ServerList},
    Config,
};

use super::{catalog::lessons, progress::Progress};

const DIRECTORY: &str = "arua-tutorials-v1";

#[derive(Serialize)]
enum ServerKey {
    Tcp(String, u16),
    WebSocket(String),
}

#[derive(Serialize)]
enum CharacterKey<'a> {
    Id(u32),
    Name(&'a str),
}

fn file_name(endpoint: ServerEndpoint, realm: usize, id: u32, name: &str) -> String {
    let endpoint = match endpoint {
        ServerEndpoint::Tcp { host, port } => ServerKey::Tcp(
            host.parse::<IpAddr>()
                .map_or_else(|_| host.to_ascii_lowercase(), |ip| ip.to_string()),
            port,
        ),
        ServerEndpoint::WebSocket { url, .. } => ServerKey::WebSocket(url),
    };
    let character = if id != 0 {
        CharacterKey::Id(id)
    } else {
        CharacterKey::Name(name)
    };
    // Use a fixed-width local filename; no character names or arbitrary endpoint
    // strings (including proxy URLs) are written to disk or used as paths.
    let key =
        serde_json::to_vec(&(endpoint, realm, character)).expect("serializing a tutorial key");
    format!("{:x}.json", md5::compute(key))
}

pub(super) fn path(
    config: &Config,
    server: Option<&ServerConfiguration>,
    list: Option<&ServerList>,
    character: &CharacterInfo,
) -> Option<PathBuf> {
    // Do not guess from an auto-login preset or use a shared default realm.
    let realm = list?.selected_server?;
    let server = server?;
    if server.ip.is_empty() || (character.unique_id == 0 && character.name.is_empty()) {
        return None;
    }
    let endpoint = ServerEndpoint::from_server(
        &config.server,
        &server.ip,
        server.port.parse().unwrap_or(29000), // Same fallback as login_event_system.
    );
    let config_file = &config.filesystem.config_path;
    let dir = if config_file.is_empty() {
        ProjectDirs::from("", "", "rose-offline-client")?
            .data_local_dir()
            .to_owned()
    } else {
        Path::new(config_file).parent()?.to_owned()
    };
    Some(dir.join(DIRECTORY).join(file_name(
        endpoint,
        realm,
        character.unique_id,
        &character.name,
    )))
}

pub(super) fn load(path: &Path) -> anyhow::Result<Progress> {
    match File::open(path) {
        Ok(file) => Ok(Progress::load(
            serde_json::from_reader(BufReader::new(file))?,
            lessons(),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Progress::default()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn save(path: &Path, progress: &Progress) -> anyhow::Result<()> {
    let dir = path
        .parent()
        .expect("tutorial files have a parent directory");
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("progress-{:016x}.tmp", rand::random::<u64>()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        let data = serde_json::to_vec(progress)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rosebrowser_features::guide::progress::{Model, Status};

    fn tcp(host: &str, port: u16) -> ServerEndpoint {
        ServerEndpoint::Tcp {
            host: host.into(),
            port,
        }
    }

    #[test]
    fn isolates_realms_endpoints_and_characters_without_rekeying_a_rename() {
        let base = file_name(tcp("example.test", 29000), 1, 100, "Alice");
        assert_eq!(
            base,
            file_name(tcp("EXAMPLE.TEST", 29000), 1, 100, "Renamed")
        );
        for other in [
            file_name(tcp("other.test", 29000), 1, 100, "Alice"),
            file_name(tcp("example.test", 30000), 1, 100, "Alice"),
            file_name(tcp("example.test", 29000), 2, 100, "Alice"),
            file_name(tcp("example.test", 29000), 1, 101, "Alice"),
            file_name(tcp("example.test", 29000), 1, 0, "100"),
        ] {
            assert_ne!(base, other);
        }
        let proxied = |route| ServerEndpoint::WebSocket {
            url: format!("wss://proxy.example.test/{route}/29001"),
            origin: None,
        };
        assert_ne!(
            file_name(proxied("a"), 1, 100, "Alice"),
            file_name(proxied("b"), 1, 100, "Alice")
        );
        let fallback_name = |name| file_name(tcp("example.test", 29000), 1, 0, name);
        assert_ne!(fallback_name("Alice"), fallback_name("Bob"));
        assert_eq!(
            Path::new(&fallback_name("../../a/b")).components().count(),
            1
        );
    }

    #[test]
    fn disk_roundtrip_keeps_progress_dismissal_and_preference_but_not_active_state() {
        use std::time::Instant;

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(
            std::env::temp_dir().join(format!("rose-arua-test-{:016x}", rand::random::<u64>())),
        );
        fs::create_dir(&dir.0).unwrap();
        let path = dir.0.join("one.json");
        let other = dir.0.join("two.json");
        let now = Instant::now();
        let mut model = Model::new(lessons(), load(&path).unwrap());
        model.set_suggestions(false);
        model.dismiss(2, now);
        model.start(0, false);
        assert!(model.advance(true, now));
        save(&path, &model.saved).unwrap();
        save(&path, &model.saved).unwrap(); // Replaces the old file, rather than appending.

        let mut reloaded = Model::new(lessons(), load(&path).unwrap());
        assert!(reloaded.active.is_none());
        assert!(!reloaded.saved.suggestions);
        reloaded.world_ready(now);
        reloaded.set_suggestions(true);
        reloaded.observe(super::super::catalog::Signal::State(
            super::super::catalog::Condition::WorldMoved,
        ));
        assert_eq!(
            reloaded.offer(2, now + std::time::Duration::from_secs(5)),
            None
        );
        reloaded.start(0, false);
        assert_eq!(reloaded.active.unwrap().step, 1);
        assert!(!reloaded.active.unwrap().checked);
        assert!(load(&other).unwrap().suggestions);

        fs::write(&path, "{").unwrap();
        assert!(load(&path).is_err());
        let mut in_memory = Model::new(lessons(), load(&path).unwrap_or_default());
        assert_eq!(in_memory.status(&lessons()[0]), Status::New);
        in_memory.start(0, false);
        assert!(save(&path.join("unwritable.json"), &in_memory.saved).is_err());
        assert!(in_memory.advance(true, now));
    }

    #[test]
    fn malformed_fields_are_ignored_individually_and_unknown_ids_are_not_saved() {
        let progress = Progress::load(
            serde_json::json!({"suggestions": "false", "progress": {
                "first-steps": 100, "using-the-map": -2, "track-a-quest": true, "alien": 500,
            }}),
            lessons(),
        );
        assert_eq!(
            serde_json::to_value(progress).unwrap(),
            serde_json::json!({
                "suggestions": true, "progress": {"first-steps": 3}
            })
        );
    }
}
