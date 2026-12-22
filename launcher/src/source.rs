use std::{
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use bytes::{Buf, Bytes};
use reqwest::{redirect::Policy, Client, Response, StatusCode, Url};
use tokio::runtime::{Builder, Runtime};

use crate::{
    files::{open_regular, read_limited},
    manifest::{Artifact, MANIFEST_FILE, MAX_MANIFEST_BYTES},
};

pub trait ReleaseSource {
    fn manifest(&self) -> Result<Vec<u8>>;
    fn artifact(&self, artifact: &Artifact) -> Result<Box<dyn Read>>;
}

pub struct LocalSource {
    directory: PathBuf,
}

impl LocalSource {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }
}

impl ReleaseSource for LocalSource {
    fn manifest(&self) -> Result<Vec<u8>> {
        read_limited(
            open_regular(&self.directory.join(MANIFEST_FILE))?,
            MAX_MANIFEST_BYTES,
        )
    }

    fn artifact(&self, artifact: &Artifact) -> Result<Box<dyn Read>> {
        let path = self.directory.join(object_path(artifact)?);
        Ok(Box::new(open_regular(&path)?))
    }
}

pub struct HttpsSource {
    client: Client,
    manifest_url: Url,
    runtime: Arc<Runtime>,
}

impl HttpsSource {
    pub fn new(url: &str) -> Result<Self> {
        let manifest_url = Url::parse(url).context("invalid manifest URL")?;
        ensure!(
            manifest_url.scheme() == "https"
                && manifest_url.has_host()
                && manifest_url.username().is_empty()
                && manifest_url.password().is_none()
                && manifest_url.query().is_none()
                && manifest_url.fragment().is_none(),
            "manifest URL must use HTTPS without credentials, query, or fragment"
        );
        ensure!(
            manifest_url
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                == Some(MANIFEST_FILE),
            "manifest URL must end in /{MANIFEST_FILE}"
        );
        let client = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("initializing HTTPS updates")?;
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .context("initializing the update networking runtime")?;
        Ok(Self {
            client,
            manifest_url,
            runtime: Arc::new(runtime),
        })
    }

    fn get(&self, url: Url, timeout: Duration) -> Result<Response> {
        let response = self
            .runtime
            .block_on(async { self.client.get(url).timeout(timeout).send().await })
            .context("fetching signed update over HTTPS")?;
        ensure!(
            response.status() == StatusCode::OK,
            "release server returned HTTP {}",
            response.status()
        );
        Ok(response)
    }
}

impl ReleaseSource for HttpsSource {
    fn manifest(&self) -> Result<Vec<u8>> {
        let response = self.get(self.manifest_url.clone(), Duration::from_secs(30))?;
        if let Some(size) = response.content_length() {
            ensure!(
                size <= MAX_MANIFEST_BYTES,
                "manifest exceeds {MAX_MANIFEST_BYTES} bytes"
            );
        }
        read_limited(
            ResponseReader::new(response, self.runtime.clone()),
            MAX_MANIFEST_BYTES,
        )
    }

    fn artifact(&self, artifact: &Artifact) -> Result<Box<dyn Read>> {
        let url = self.manifest_url.join(&object_path(artifact)?)?;
        eprintln!(
            "Downloading object {} ({} bytes)",
            artifact.sha256, artifact.size
        );
        let response = self.get(url, Duration::from_secs(60 * 60))?;
        if let Some(size) = response.content_length() {
            ensure!(
                size == artifact.size,
                "HTTP length {size} does not match signed size {}",
                artifact.size
            );
        }
        Ok(Box::new(ResponseReader::new(
            response,
            self.runtime.clone(),
        )))
    }
}

struct ResponseReader {
    response: Response,
    chunk: Bytes,
    runtime: Arc<Runtime>,
}

impl ResponseReader {
    fn new(response: Response, runtime: Arc<Runtime>) -> Self {
        Self {
            response,
            chunk: Bytes::new(),
            runtime,
        }
    }
}

impl Read for ResponseReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while !self.chunk.has_remaining() {
            let Some(chunk) = self
                .runtime
                .block_on(self.response.chunk())
                .map_err(io::Error::other)?
            else {
                return Ok(0);
            };
            self.chunk = chunk;
        }
        let count = self.chunk.remaining().min(out.len());
        self.chunk.copy_to_slice(&mut out[..count]);
        Ok(count)
    }
}

fn object_path(artifact: &Artifact) -> Result<String> {
    let digest = &artifact.sha256;
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
        "invalid artifact SHA-256"
    );
    Ok(format!("objects/{digest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_http_chunks_with_a_smaller_output_buffer() -> Result<()> {
        use std::{
            io::{BufRead, BufReader, Write},
            net::{Ipv4Addr, TcpListener},
            thread,
        };

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let server = thread::spawn(move || -> io::Result<()> {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            while reader.read_line(&mut line)? != 0 && line != "\r\n" {
                line.clear();
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n")
        });
        let source = HttpsSource {
            client: Client::builder().no_proxy().build()?,
            manifest_url: Url::parse(&format!("http://{address}/fixture"))?,
            runtime: Arc::new(Builder::new_current_thread().enable_all().build()?),
        };
        let response = source.get(source.manifest_url.clone(), Duration::from_secs(3))?;
        let mut reader = ResponseReader::new(response, source.runtime.clone());
        let mut actual = Vec::new();
        let mut buffer = [0; 2];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            actual.extend_from_slice(&buffer[..count]);
        }
        assert_eq!(actual, b"abcde");
        server
            .join()
            .map_err(|_| anyhow::anyhow!("HTTP fixture failed"))??;
        Ok(())
    }

    #[test]
    fn validates_https_manifest_and_keeps_objects_on_its_origin() -> Result<()> {
        for url in [
            "http://example.test/native/manifest.json",
            "file:///manifest.json",
            "https://admin@example.test/native/manifest.json",
            "https://example.test/manifest.json?token=placeholder",
            "https://example.test/native/latest.json",
        ] {
            assert!(HttpsSource::new(url).is_err(), "accepted {url}");
        }
        let source = HttpsSource::new("https://example.test/native/stable/manifest.json")?;
        let digest = "a".repeat(64);
        let artifact = Artifact {
            sha256: digest.clone(),
            size: 2,
        };
        let object = source.manifest_url.join(&object_path(&artifact)?)?;
        assert_eq!(
            object.as_str(),
            format!("https://example.test/native/stable/objects/{digest}")
        );
        assert!(object_path(&Artifact {
            sha256: "../manifest.json".into(),
            size: 2
        })
        .is_err());
        Ok(())
    }
}
