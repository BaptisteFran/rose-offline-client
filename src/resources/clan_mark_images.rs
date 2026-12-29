use std::{
    collections::HashMap,
    io::Cursor,
    thread,
    time::{Duration, Instant},
};

use bevy::prelude::{Assets, Handle, Image};
use reqwest::{redirect::Policy, Client, StatusCode};
use tokio::sync::{mpsc, watch};
use url::{Host, Url};

use crate::ServerConfig;

const QUEUE_SIZE: usize = 8;
const CACHE_SIZE: usize = 512;
const RETRY_DELAY: Duration = Duration::from_secs(30);
const MAX_BYTES: usize = 3 * 1024 * 1024;
const MAX_DIMENSION: u32 = 24;

#[derive(Default)]
pub(crate) struct ClanMarkImages {
    configured_origin: Option<String>,
    configured_proxy: Option<String>,
    origin: Option<Url>,
    generation: u64,
    entries: HashMap<u32, CacheEntry>,
    worker: Option<Worker>,
    worker_retry_at: Option<Instant>,
}

struct CacheEntry {
    last_used: Instant,
    state: CacheState,
}

enum CacheState {
    Pending,
    Ready(Handle<Image>),
    RetryAfter(Instant),
}

impl ClanMarkImages {
    pub(crate) fn update(&mut self, config: &ServerConfig, images: &mut Assets<Image>) {
        if self.configured_origin != config.clan_mark_origin
            || self.configured_proxy != config.ws_url
        {
            self.configured_origin.clone_from(&config.clan_mark_origin);
            self.configured_proxy.clone_from(&config.ws_url);
            let origin = select_origin(config);
            if self.origin != origin {
                self.origin = origin;
                self.generation = self.generation.wrapping_add(1);
                self.entries.clear();
                if let Some(worker) = &self.worker {
                    worker.generation.send_replace(self.generation);
                }
            }
        }

        let Some(worker) = &mut self.worker else {
            return;
        };
        let now = Instant::now();
        while let Ok(result) = worker.results.try_recv() {
            if result.generation != self.generation {
                continue;
            }
            if let Some(entry) = self.entries.get_mut(&result.clan_id) {
                entry.state = match result.image {
                    Some(image) => CacheState::Ready(images.add(image)),
                    None => CacheState::RetryAfter(now + RETRY_DELAY),
                };
            }
        }
        if worker.requests.is_closed() {
            self.worker = None;
            self.worker_retry_at = Some(now + RETRY_DELAY);
            self.entries
                .retain(|_, entry| !matches!(entry.state, CacheState::Pending));
        }
    }

    pub(crate) fn get_or_request(&mut self, clan_id: u32) -> Option<Handle<Image>> {
        if clan_id == 0 {
            return None;
        }
        let origin = self.origin.as_ref()?;
        let now = Instant::now();
        if let Some(entry) = self.entries.get_mut(&clan_id) {
            entry.last_used = now;
            match &entry.state {
                CacheState::Ready(handle) => return Some(handle.clone()),
                CacheState::Pending => return None,
                CacheState::RetryAfter(until) if now < *until => return None,
                CacheState::RetryAfter(_) => {}
            }
        }

        if self.worker.is_none() {
            if self.worker_retry_at.is_some_and(|until| now < until) {
                return None;
            }
            match Worker::start(self.generation) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    log::warn!("Could not start clan mark worker: {error}");
                    self.worker_retry_at = Some(now + RETRY_DELAY);
                    return None;
                }
            }
        }
        let permit = self.worker.as_ref()?.requests.try_reserve().ok()?;
        if self.entries.len() >= CACHE_SIZE && !self.entries.contains_key(&clan_id) {
            let evict = self
                .entries
                .iter()
                .filter(|(_, entry)| !matches!(entry.state, CacheState::Pending))
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(&id, _)| id)?;
            self.entries.remove(&evict);
        }

        let mut url = origin.clone();
        url.set_path(&format!("/img/clanmark/{clan_id}.png"));
        permit.send(Request {
            generation: self.generation,
            clan_id,
            url,
        });
        self.entries.insert(
            clan_id,
            CacheEntry {
                last_used: now,
                state: CacheState::Pending,
            },
        );
        None
    }
}

fn select_origin(config: &ServerConfig) -> Option<Url> {
    if let Some(value) = &config.clan_mark_origin {
        let (scheme, authority) = value.trim().split_once("://")?;
        return parse_origin(scheme, authority.strip_suffix('/').unwrap_or(authority));
    }

    // Only the same-host proxy template identifies the HTTPS asset host. The WS
    // Origin header and the server-announced address need not identify this host.
    let (scheme, proxy) = config.ws_url.as_deref()?.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("wss") {
        return None;
    }
    parse_origin("https", proxy.strip_suffix("/ws/{port}")?)
}

fn parse_origin(scheme: &str, authority: &str) -> Option<Url> {
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || authority.is_empty()
        || authority.contains(['/', '?', '#', '@', '\\', '{', '}'])
        || authority
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(&format!("{scheme}://{authority}/")).ok()?;
    let host = url.host()?;
    let loopback = match host {
        Host::Domain(host) => host == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    };
    (url.scheme() == "https" || (url.scheme() == "http" && loopback)).then_some(url)
}

struct Request {
    generation: u64,
    clan_id: u32,
    url: Url,
}

struct Response {
    generation: u64,
    clan_id: u32,
    image: Option<Image>,
}

struct Worker {
    requests: mpsc::Sender<Request>,
    results: mpsc::Receiver<Response>,
    generation: watch::Sender<u64>,
}

impl Worker {
    fn start(current_generation: u64) -> std::io::Result<Self> {
        let (requests, request_rx) = mpsc::channel(QUEUE_SIZE);
        let (result_tx, results) = mpsc::channel(QUEUE_SIZE);
        let (generation, generation_rx) = watch::channel(current_generation);
        thread::Builder::new()
            .name("clan-mark-images".into())
            .spawn(move || {
                if let Err(error) = run_worker(request_rx, result_tx, generation_rx) {
                    log::warn!("Clan mark worker could not initialize: {error}");
                }
            })?;
        Ok(Self {
            requests,
            results,
            generation,
        })
    }
}

fn run_worker(
    mut requests: mpsc::Receiver<Request>,
    results: mpsc::Sender<Response>,
    mut generation: watch::Receiver<u64>,
) -> anyhow::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let client = Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(5))
                .build()?;
            while let Some(request) = requests.recv().await {
                if request.generation != *generation.borrow_and_update() {
                    continue;
                }
                let image = tokio::select! {
                    _ = generation.changed() => continue,
                    image = fetch_image(&client, request.url) => image,
                };
                if results
                    .send(Response {
                        generation: request.generation,
                        clan_id: request.clan_id,
                        image,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok(())
        })
}

async fn fetch_image(client: &Client, url: Url) -> Option<Image> {
    let response = client.get(url).send().await;
    log::info!(
        target: "player_audit",
        "event=server_call platform=native service=http method=GET route=clan_mark status={}",
        response.as_ref().map_or(0, |response| response.status().as_u16()),
    );
    let mut response = response.ok()?;
    if response.status() != StatusCode::OK
        || response
            .content_length()
            .is_some_and(|len| len > MAX_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    decode_png(&bytes).ok()
}

fn decode_png(bytes: &[u8]) -> image::ImageResult<Image> {
    let mut reader = image::io::Reader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::io::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_BYTES as u64);
    reader.limits(limits);
    Ok(Image::from_dynamic(
        image::DynamicImage::ImageRgba8(reader.decode()?.into_rgba8()),
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, ColorType, ImageEncoder, Rgba, RgbaImage};

    #[test]
    fn infers_only_the_https_proxy_origin() {
        let mut config = ServerConfig {
            ws_url: Some("wss://Game.example.test:8443/ws/{port}".into()),
            ws_origin: Some("https://different.example.test".into()),
            ..Default::default()
        };
        assert_eq!(
            select_origin(&config).unwrap().as_str(),
            "https://game.example.test:8443/"
        );
        for template in [
            None,
            Some("ws://localhost:4040/ws/{port}"),
            Some("wss://game.example.test:{wsPort}"),
            Some("wss://{host}/ws/{port}"),
            Some("wss://game.example.test//ws/{port}"),
            Some("wss://game.example.test/ws/{port}?key=secret"),
            Some("wss://user@game.example.test/ws/{port}"),
        ] {
            config.ws_url = template.map(str::to_owned);
            assert!(select_origin(&config).is_none(), "{template:?}");
        }
    }

    #[test]
    fn explicit_origin_takes_precedence_and_only_allows_loopback_http() {
        let mut config = ServerConfig {
            ws_url: Some("wss://game.example.test/ws/{port}".into()),
            ..Default::default()
        };
        for origin in [
            "https://assets.example.test/",
            "http://localhost:4040/",
            "http://127.0.0.1:4040/",
            "http://[::1]:4040/",
        ] {
            config.clan_mark_origin = Some(origin.trim_end_matches('/').into());
            assert_eq!(select_origin(&config).unwrap().as_str(), origin);
        }
        for origin in [
            "http://assets.example.test",
            "https://@assets.example.test",
            "https://assets.example.test/not-an-origin",
            "https://assets.example.test/?query",
            "https://assets.example.test/#fragment",
            "https:///assets.example.test",
            "https:assets.example.test/?query://other.example.test",
        ] {
            config.clan_mark_origin = Some(origin.into());
            assert!(select_origin(&config).is_none(), "{origin}");
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let rgba = RgbaImage::from_pixel(width, height, Rgba([40, 60, 80, 128]));
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(rgba.as_raw(), width, height, ColorType::Rgba8)
            .unwrap();
        bytes
    }

    #[test]
    fn png_decode_preserves_rgba_and_enforces_both_dimensions() {
        for size in [20, 24] {
            let image = decode_png(&png(size, size)).unwrap();
            assert_eq!(image.texture_descriptor.size.width, size);
            assert_eq!(image.texture_descriptor.size.height, size);
            assert_eq!(&image.data[..4], &[40, 60, 80, 128]);
        }
        for (width, height) in [(25, 20), (20, 25)] {
            assert!(matches!(
                decode_png(&png(width, height)),
                Err(image::ImageError::Limits(_))
            ));
        }
        assert!(decode_png(b"not a PNG").is_err());
    }
}
