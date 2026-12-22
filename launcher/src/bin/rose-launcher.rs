#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{
    env,
    io::{self, ErrorKind, IsTerminal},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, ExitStatus},
    thread,
    time::{Duration, Instant},
};

use anyhow::{bail, ensure, Context, Result};
use clap::{value_parser, Arg, ArgMatches, Command as Cli};
use directories::ProjectDirs;
use rose_desktop_launcher::{
    files::{open_regular, read_limited, write_new},
    install::{Installation, InstalledRelease, UpdateProgress},
    manifest::{native_platform, parse_public_key, validate_channel},
    source::{HttpsSource, LocalSource},
};
use serde::Deserialize;

#[path = "rose-launcher/gui.rs"]
mod gui;

const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_CONFIG_BYTES: u64 = 32 * 1024;
const PRODUCTION_HOST: &str = "rose-portal.com";
const PRODUCTION_LOGIN_PORT: &str = "29000";
const PRODUCTION_WS_URL: &str = "wss://rose-portal.com/ws/{port}";
const PRODUCTION_WS_ORIGIN: &str = "https://rose-portal.com";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    channel: String,
    manifest_url: Option<String>,
    public_key_file: PathBuf,
    asset_key_file: PathBuf,
    install_dir: Option<PathBuf>,
    client_config_file: Option<PathBuf>,
    client_config_template: Option<PathBuf>,
    game_ws_url: Option<String>,
    game_ws_origin: Option<String>,
    #[serde(default)]
    use_game_config_server: bool,
    minimum_revision: Option<u64>,
}

struct Config {
    channel: String,
    platform: String,
    manifest_url: Option<String>,
    public_key: [u8; 32],
    asset_key_file: PathBuf,
    install_dir: PathBuf,
    client_config_file: Option<PathBuf>,
    client_config_template: Option<PathBuf>,
    game_server: GameServer,
    minimum_revision: u64,
}

enum GameServer {
    Production,
    WebSocket { url: String, origin: String },
    GameConfig,
}

impl GameServer {
    fn from_config(
        use_game_config: bool,
        url: Option<String>,
        origin: Option<String>,
    ) -> Result<Self> {
        match (use_game_config, url, origin) {
            (true, None, None) => Ok(Self::GameConfig),
            (true, _, _) => bail!(
                "use_game_config_server cannot be combined with game_ws_url or game_ws_origin"
            ),
            (false, None, None) => Ok(Self::Production),
            (false, Some(url), Some(origin)) => {
                ensure!(
                    !url.trim().is_empty() && !origin.trim().is_empty(),
                    "game WebSocket settings must not be empty"
                );
                if url == PRODUCTION_WS_URL && origin == PRODUCTION_WS_ORIGIN {
                    Ok(Self::Production)
                } else {
                    Ok(Self::WebSocket { url, origin })
                }
            }
            (false, _, _) => bail!("set game_ws_url and game_ws_origin together"),
        }
    }

    fn apply(&self, command: &mut Command) {
        match self {
            Self::Production => {
                // The update feed and saved game preferences must not select the live game endpoint.
                command.args([
                    "--ip",
                    PRODUCTION_HOST,
                    "--port",
                    PRODUCTION_LOGIN_PORT,
                    "--ws-url",
                    PRODUCTION_WS_URL,
                    "--ws-origin",
                    PRODUCTION_WS_ORIGIN,
                ]);
            }
            Self::WebSocket { url, origin } => {
                command.args(["--ws-url", url, "--ws-origin", origin]);
            }
            Self::GameConfig => {}
        }
    }
}

impl Config {
    fn load(config_path: &Path) -> Result<Self> {
        let path = config_path
            .canonicalize()
            .with_context(|| format!("reading launcher config {}", config_path.display()))?;
        let dir = path
            .parent()
            .context("launcher config has no parent directory")?;
        let bytes = read_limited(open_regular(&path)?, MAX_CONFIG_BYTES)?;
        let raw: ConfigFile = toml::from_str(std::str::from_utf8(&bytes)?)
            .with_context(|| format!("parsing {}", path.display()))?;
        ensure!(
            raw.client_config_file.is_none() || raw.client_config_template.is_none(),
            "client_config_file and client_config_template are mutually exclusive"
        );
        validate_channel(&raw.channel)?;
        let game_server = GameServer::from_config(
            raw.use_game_config_server,
            raw.game_ws_url,
            raw.game_ws_origin,
        )?;
        let platform = native_platform();
        let install_dir = match raw.install_dir {
            Some(path) => dir.join(path),
            None => ProjectDirs::from("net", "JibeStudio", "RosePortalLauncher")
                .context("could not find the user application data directory")?
                .data_local_dir()
                .join("installs")
                .join(&raw.channel)
                .join(&platform),
        };
        let public_path = dir.join(raw.public_key_file);
        let key = read_limited(open_regular(&public_path)?, 256)?;
        let public_key = parse_public_key(std::str::from_utf8(&key)?)
            .with_context(|| format!("reading the pinned public key {}", public_path.display()))?;
        let asset_key_file = dir.join(raw.asset_key_file);
        ensure!(
            open_regular(&asset_key_file)?.metadata()?.len() == 32,
            "asset key file must contain exactly 32 raw bytes"
        );
        let minimum_revision = raw.minimum_revision.unwrap_or(1);
        ensure!(minimum_revision >= 1, "minimum_revision must be at least 1");
        Ok(Self {
            channel: raw.channel,
            platform,
            manifest_url: raw.manifest_url,
            public_key,
            asset_key_file,
            install_dir,
            client_config_file: raw.client_config_file.map(|path| dir.join(path)),
            client_config_template: raw.client_config_template.map(|path| dir.join(path)),
            game_server,
            minimum_revision,
        })
    }

    fn game_command(&self, release: &InstalledRelease, hide_console: bool) -> Command {
        let mut command = Command::new(&release.executable);
        #[cfg(windows)]
        if hide_console {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(not(windows))]
        let _ = hide_console;
        command.current_dir(&self.install_dir);
        for pack in &release.packs {
            command.arg("--asset-pack").arg(pack);
        }
        command.arg("--asset-key-file").arg(&self.asset_key_file);
        if let Some(config) = &self.client_config_file {
            command.arg("--config").arg(config);
        }
        command
    }
}

fn seed_client_config(install_dir: &Path, template: &Path) -> Result<PathBuf> {
    let path = install_dir.join("game-config.toml");
    match path.symlink_metadata() {
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "not a regular client config file: {}",
            path.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let bytes =
                read_limited(open_regular(template)?, MAX_CONFIG_BYTES).with_context(|| {
                    format!("reading client config template {}", template.display())
                })?;
            let parsing = || format!("parsing client config template {}", template.display());
            let text = std::str::from_utf8(&bytes).with_context(parsing)?;
            toml::from_str::<toml::Table>(text).with_context(parsing)?;
            write_new(&path, &bytes)?;
        }
        Err(error) => return Err(error).with_context(|| format!("checking {}", path.display())),
    }
    Ok(path)
}

fn cli() -> Cli<'static> {
    Cli::new("rose-launcher")
        .about("Open the graphical launcher for signed Rose Portal releases")
        .arg(
            Arg::new("config")
                .long("config")
                .takes_value(true)
                .value_parser(value_parser!(PathBuf))
                .help(
                    "Launcher config; defaults to launcher.toml beside the executable \
                     or in macOS bundle Resources",
                ),
        )
        .arg(
            Arg::new("source-dir")
                .long("source-dir")
                .takes_value(true)
                .value_parser(value_parser!(PathBuf))
                .help("Read an explicit local signed release directory instead of HTTPS"),
        )
        .arg(
            Arg::new("update-only")
                .long("update-only")
                .help("Check and install the release in the terminal without opening a window"),
        )
        .arg(
            Arg::new("offline")
                .long("offline")
                .conflicts_with_all(&["source-dir", "update-only"])
                .help(
                    "Launch the last verified installation without contacting the release server",
                ),
        )
        .arg(
            Arg::new("pause-on-error")
                .long("pause-on-error")
                .help("Wait for Enter after an error if standard input is a terminal"),
        )
}

fn main() -> ExitCode {
    #[cfg(all(windows, not(debug_assertions)))]
    attach_console_for_cli();
    let matches = match cli().try_get_matches() {
        Ok(matches) => matches,
        Err(error) if error.use_stderr() => {
            let _ = error.print();
            if env::args_os()
                .skip(1)
                .take_while(|arg| arg.as_os_str() != "--")
                .any(|arg| arg == "--pause-on-error")
            {
                pause_if_interactive();
            }
            return ExitCode::from(2);
        }
        Err(help) => help.exit(),
    };
    match run(&matches) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:?}");
            if matches.is_present("pause-on-error") {
                pause_if_interactive();
            }
            ExitCode::FAILURE
        }
    }
}

fn pause_if_interactive() {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        eprintln!("Press Enter to close...");
        let _ = stdin.read_line(&mut String::new());
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn attach_console_for_cli() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

    if env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| {
            matches!(
                arg.to_str(),
                Some("--update-only" | "--offline" | "--help" | "-h" | "--pause-on-error")
            )
        })
    {
        // A launcher opened from the desktop must not create a console of its own.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

fn run(matches: &ArgMatches) -> Result<()> {
    let config_path = match matches.get_one::<PathBuf>("config") {
        Some(path) => path.clone(),
        None => default_config_path()?,
    };
    let request = LaunchRequest {
        config_path,
        source_dir: matches.get_one::<PathBuf>("source-dir").cloned(),
    };
    if matches.is_present("update-only") {
        request.prepare(Mode::UpdateOnly, |_| {})?.print_version();
    } else if matches.is_present("offline") {
        let prepared = request.prepare(Mode::Offline, |_| {})?;
        prepared.print_version();
        prepared.play(false)?;
    } else {
        return gui::run(request);
    }
    Ok(())
}

fn default_config_path() -> Result<PathBuf> {
    let executable = env::current_exe()?;
    #[cfg(target_os = "macos")]
    if let Some(resources) = macos_bundle_resources(&executable) {
        return Ok(resources.join("launcher.toml"));
    }
    Ok(executable.with_file_name("launcher.toml"))
}

#[cfg(any(target_os = "macos", test))]
fn macos_bundle_resources(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| contents.join("Resources"))
}

#[derive(Clone)]
struct LaunchRequest {
    config_path: PathBuf,
    source_dir: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Window,
    UpdateOnly,
    Offline,
}

struct PreparedRelease {
    config: Config,
    release: InstalledRelease,
    update_warning: Option<String>,
    // Keep the installed version locked while the player is deciding when to play.
    _installation: Installation,
}

impl LaunchRequest {
    fn prepare(
        &self,
        mode: Mode,
        mut progress: impl FnMut(UpdateProgress<'_>),
    ) -> Result<PreparedRelease> {
        let mut config = Config::load(&self.config_path)?;
        let installation = Installation::open(
            &config.install_dir,
            &config.channel,
            &config.platform,
            config.minimum_revision,
            &config.public_key,
        )?;
        if let Some(template) = &config.client_config_template {
            config.client_config_file = Some(seed_client_config(&config.install_dir, template)?);
        }
        let mut update_warning = None;
        let release = if mode == Mode::Offline {
            installation.current()?
        } else {
            match update(
                &installation,
                &config,
                self.source_dir.as_deref(),
                mode,
                &mut progress,
            ) {
                Ok(release) => release,
                Err(error) if mode == Mode::Window => {
                    progress(UpdateProgress::CheckingCache);
                    let installed = installation.current().with_context(|| {
                        format!(
                            "update not applied: {error:#}; cannot use the previous installation"
                        )
                    })?;
                    update_warning = Some(format!("{error:#}"));
                    installed
                }
                Err(error) => return Err(error),
            }
        };
        Ok(PreparedRelease {
            config,
            release,
            update_warning,
            _installation: installation,
        })
    }
}

impl PreparedRelease {
    fn print_version(&self) {
        println!(
            "Rose Portal {} (revision {})",
            self.release.manifest.version, self.release.manifest.revision
        );
    }

    fn play(&self, hide_console: bool) -> Result<()> {
        let mut command = self.config.game_command(&self.release, hide_console);
        self.config.game_server.apply(&mut command);
        command
            .spawn()
            .with_context(|| format!("launching {}", self.release.executable.display()))?;
        Ok(())
    }
}

fn update(
    installation: &Installation,
    config: &Config,
    local: Option<&Path>,
    mode: Mode,
    progress: impl FnMut(UpdateProgress<'_>),
) -> Result<InstalledRelease> {
    let preflight =
        |release: &InstalledRelease| check_release(config, release, mode == Mode::Window);
    if let Some(dir) = local {
        return installation.update_with_progress(
            &LocalSource::new(dir.to_path_buf()),
            preflight,
            progress,
        );
    }
    let url = config
        .manifest_url
        .as_deref()
        .context("set manifest_url or pass --source-dir")?;
    installation.update_with_progress(&HttpsSource::new(url)?, preflight, progress)
}

fn check_release(config: &Config, release: &InstalledRelease, hide_console: bool) -> Result<()> {
    println!(
        "Checking client and packs for revision {}",
        release.manifest.revision
    );
    let mut child = config
        .game_command(release, hide_console)
        .arg("--check-assets")
        .spawn()
        .context("starting the client's asset check")?;
    let status = match wait_for_check(&mut child) {
        Ok(status) => status,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    ensure!(
        status.success(),
        "the client's asset check exited with {status}"
    );
    Ok(())
}

fn wait_for_check(child: &mut Child) -> Result<ExitStatus> {
    let deadline = Instant::now() + PREFLIGHT_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            bail!(
                "the client's asset check exceeded {} seconds",
                PREFLIGHT_TIMEOUT.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use ring::rand::{SecureRandom, SystemRandom};

    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let mut nonce = [0; 16];
            SystemRandom::new().fill(&mut nonce).unwrap();
            let dir = env::temp_dir().join(format!(
                "rose-launcher-config-{:032x}",
                u128::from_be_bytes(nonce)
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn launcher_config(&self, settings: &str) -> PathBuf {
            fs::write(self.0.join("public.key"), "00".repeat(32)).unwrap();
            fs::write(self.0.join("assets.key"), [0; 32]).unwrap();
            let path = self.0.join("launcher.toml");
            fs::write(
                &path,
                format!(
                    "channel = 'stable'\n\
                     public_key_file = 'public.key'\n\
                     asset_key_file = 'assets.key'\n\
                     install_dir = 'install'\n\
                     {settings}"
                ),
            )
            .unwrap();
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn seeds_relative_template_once_and_keeps_user_edits() {
        let fixture = Fixture::new();
        let config_path = fixture.launcher_config("client_config_template = 'defaults.toml'");
        let config = Config::load(&config_path).unwrap();
        let root = fixture.0.canonicalize().unwrap();
        let template = config.client_config_template.as_deref().unwrap();
        assert_eq!(template, root.join("defaults.toml"));
        let defaults: &[u8] = b"# Packaged defaults\n[server]\nip = 'localhost'\n";
        fs::write(template, defaults).unwrap();
        let _installation = Installation::open(
            &config.install_dir,
            &config.channel,
            &config.platform,
            config.minimum_revision,
            &config.public_key,
        )
        .unwrap();

        let path = seed_client_config(&config.install_dir, template).unwrap();
        assert_eq!(path, root.join("install/game-config.toml"));
        assert_eq!(fs::read(&path).unwrap(), defaults);

        let user_config: &[u8] = b"[server]\nip = 'custom.example'\n";
        fs::write(&path, user_config).unwrap();
        fs::remove_file(template).unwrap();
        assert_eq!(
            seed_client_config(&config.install_dir, template).unwrap(),
            path
        );
        assert_eq!(fs::read(&path).unwrap(), user_config);
    }

    #[test]
    fn rejects_client_config_file_and_template_together() {
        let fixture = Fixture::new();
        let config_path = fixture.launcher_config(
            "client_config_file = 'custom.toml'\nclient_config_template = 'defaults.toml'",
        );
        let error = Config::load(&config_path).err().unwrap();
        assert!(error.to_string().contains("mutually exclusive"));
    }

    #[test]
    fn resolves_explicit_client_config_relative_to_launcher_config() {
        let fixture = Fixture::new();
        let config_path = fixture.launcher_config("client_config_file = 'custom.toml'");
        let config = Config::load(&config_path).unwrap();
        let expected = fixture.0.canonicalize().unwrap().join("custom.toml");
        assert_eq!(config.client_config_file, Some(expected));
        assert!(config.client_config_template.is_none());
    }

    #[test]
    fn play_uses_production_even_if_saved_preferences_point_to_localhost() {
        let fixture = Fixture::new();
        let path = fixture.launcher_config("client_config_file = 'game.toml'");
        let preferences = b"[server]\nip = '127.0.0.1'\nport = 29010\n";
        fs::write(fixture.0.join("game.toml"), preferences).unwrap();
        let config = Config::load(&path).unwrap();
        let mut command = Command::new("game");
        config.game_server.apply(&mut command);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--ip",
                "rose-portal.com",
                "--port",
                "29000",
                "--ws-url",
                "wss://rose-portal.com/ws/{port}",
                "--ws-origin",
                "https://rose-portal.com",
            ]
        );
        assert_eq!(
            fs::read(config.client_config_file.unwrap()).unwrap(),
            preferences
        );
    }

    #[test]
    fn explicit_launcher_endpoint_overrides_production() {
        let fixture = Fixture::new();
        let path = fixture.launcher_config(
            "game_ws_url = 'wss://staging.example.test/ws/{port}'\n\
             game_ws_origin = 'https://staging.example.test'",
        );
        let config = Config::load(&path).unwrap();
        let mut command = Command::new("game");
        config.game_server.apply(&mut command);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--ws-url",
                "wss://staging.example.test/ws/{port}",
                "--ws-origin",
                "https://staging.example.test",
            ]
        );
    }

    #[test]
    fn local_config_can_take_over_only_when_explicitly_requested() {
        let fixture = Fixture::new();
        let path = fixture.launcher_config("use_game_config_server = true");
        let config = Config::load(&path).unwrap();
        let mut command = Command::new("game");
        config.game_server.apply(&mut command);
        assert_eq!(command.get_args().len(), 0);
        for settings in [
            "game_ws_url = 'wss://staging.example.test/ws/{port}'",
            "game_ws_origin = 'https://staging.example.test'",
            "use_game_config_server = true\ngame_ws_url = 'wss://staging.example.test/ws/{port}'\n\
             game_ws_origin = 'https://staging.example.test'",
        ] {
            assert!(
                Config::load(&fixture.launcher_config(settings)).is_err(),
                "accepted {settings}"
            );
        }
    }

    #[test]
    fn invalid_toml_template_is_not_copied() {
        let fixture = Fixture::new();
        let template = fixture.0.join("defaults.toml");
        fs::write(&template, "[server").unwrap();
        let error = seed_client_config(&fixture.0, &template).unwrap_err();
        assert!(error.to_string().contains("parsing client config template"));
        assert!(!fixture.0.join("game-config.toml").exists());
    }

    #[test]
    fn rejects_non_regular_user_config() {
        let fixture = Fixture::new();
        let template = fixture.0.join("defaults.toml");
        fs::write(&template, "[server]").unwrap();
        let path = fixture.0.join("game-config.toml");
        fs::create_dir(&path).unwrap();
        assert!(seed_client_config(&fixture.0, &template).is_err());

        #[cfg(unix)]
        {
            fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(fixture.0.join("missing.toml"), &path).unwrap();
            assert!(seed_client_config(&fixture.0, &template).is_err());
        }
    }

    #[test]
    fn finds_resources_only_inside_a_macos_app_bundle() {
        let app = Path::new("Rose Portal Native.app");
        assert_eq!(
            macos_bundle_resources(&app.join("Contents/MacOS/rose-launcher")),
            Some(app.join("Contents/Resources"))
        );
        assert!(macos_bundle_resources(&app.join("Contents/bin/rose-launcher")).is_none());
        assert!(
            macos_bundle_resources(Path::new("standalone/Contents/MacOS/rose-launcher")).is_none()
        );
    }

    #[test]
    fn accepts_pause_on_error_with_explicit_config() {
        let matches = cli()
            .try_get_matches_from([
                "rose-launcher",
                "--pause-on-error",
                "--config",
                "launcher.toml",
            ])
            .unwrap();
        assert!(matches.is_present("pause-on-error"));
    }

    #[test]
    fn offline_mode_cannot_also_fetch_or_activate_a_new_release() {
        assert!(cli()
            .try_get_matches_from(["rose-launcher", "--offline"])
            .is_ok());
        assert!(cli()
            .try_get_matches_from(["rose-launcher", "--offline", "--update-only"])
            .is_err());
        assert!(cli()
            .try_get_matches_from(["rose-launcher", "--offline", "--source-dir", "local"])
            .is_err());
    }
}
