use std::{net::IpAddr, time::Duration};

use anyhow::{ensure, Context, Result};
use rose_network_common::{NetworkStream, WebSocketByteStream};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::header::ORIGIN},
};

use crate::ServerConfig;

#[derive(Debug, PartialEq, Eq)]
pub enum ServerEndpoint {
    Tcp { host: String, port: u16 },
    WebSocket { url: String, origin: Option<String> },
}

impl ServerEndpoint {
    pub fn from_server(config: &ServerConfig, announced_host: &str, port: u16) -> Self {
        let announced_host = unbracket(announced_host);
        let address = announced_host.parse::<IpAddr>();
        let host = if address.is_ok_and(|ip| ip.is_unspecified()) {
            unbracket(&config.ip)
        } else {
            announced_host
        };

        let Some(template) = &config.ws_url else {
            return Self::Tcp {
                host: host.into(),
                port,
            };
        };
        let url_host = if matches!(host.parse::<IpAddr>(), Ok(IpAddr::V6(_))) {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let ws_port = u32::from(port) + u32::from(config.ws_port_offset);
        let url = template
            .replace("{port}", &port.to_string())
            .replace("{wsPort}", &ws_port.to_string())
            .replace("{host}", &url_host);
        Self::WebSocket {
            url,
            origin: config.ws_origin.clone(),
        }
    }

    pub async fn connect(&self) -> Result<Box<dyn NetworkStream>> {
        timeout(Duration::from_secs(10), self.open())
            .await
            .context("game connection timed out")?
    }

    async fn open(&self) -> Result<Box<dyn NetworkStream>> {
        match self {
            Self::Tcp { host, port } => {
                let socket = TcpStream::connect((host.as_str(), *port))
                    .await
                    .with_context(|| format!("failed to connect to {host} port {port}"))?;
                socket.set_nodelay(true)?;
                Ok(Box::new(socket))
            }
            Self::WebSocket { url, origin } => {
                let mut request = url
                    .as_str()
                    .into_client_request()
                    .context("invalid WebSocket URL")?;
                ensure!(
                    matches!(request.uri().scheme_str(), Some("ws" | "wss")),
                    "game WebSocket URL must use ws:// or wss://"
                );
                if let Some(origin) = origin {
                    request
                        .headers_mut()
                        .insert(ORIGIN, origin.parse().context("invalid WebSocket Origin")?);
                }
                let (socket, _) = connect_async(request)
                    .await
                    .context("failed to open game WebSocket")?;
                Ok(Box::new(WebSocketByteStream::new(socket)))
            }
        }
    }
}

pub(crate) fn parse_https_page(value: &str) -> Option<url::Url> {
    let value = value.trim();
    let (scheme, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    // The URL parser normalizes away empty userinfo and accepts some missing slashes.
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || value.contains('\\')
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn unbracket(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_pages_require_https_without_userinfo() {
        assert!(parse_https_page("https://game.example.test/login").is_some());
        for invalid in [
            "http://game.example.test",
            "file:///tmp/login.html",
            "https:...",
            "https://player:password@game.example.test",
            "https://@game.example.test/",
            "https:///game.example.test",
        ] {
            assert!(parse_https_page(invalid).is_none());
        }
    }

    #[test]
    fn tcp_handoffs_replace_only_unspecified_addresses() {
        let config = ServerConfig {
            ip: "localhost".into(),
            ..Default::default()
        };
        for host in ["0.0.0.0", "[::]", "0:0:0:0:0:0:0:0"] {
            assert_eq!(
                ServerEndpoint::from_server(&config, host, 29100),
                ServerEndpoint::Tcp {
                    host: "localhost".into(),
                    port: 29100
                }
            );
        }
        assert_eq!(
            ServerEndpoint::from_server(&config, "[::1]", 29102),
            ServerEndpoint::Tcp {
                host: "::1".into(),
                port: 29102
            }
        );
    }

    #[test]
    fn proxy_uses_announced_tcp_ports_and_provided_origin() {
        let config = ServerConfig {
            ws_url: Some("wss://game.example.test/ws/{port}".into()),
            ws_origin: Some("https://game.example.test".into()),
            ..Default::default()
        };
        for port in [29000, 29100, 29200] {
            assert_eq!(
                ServerEndpoint::from_server(&config, "0.0.0.0", port),
                ServerEndpoint::WebSocket {
                    url: format!("wss://game.example.test/ws/{port}"),
                    origin: config.ws_origin.clone(),
                }
            );
        }
    }

    #[test]
    fn direct_websocket_supports_an_absolute_ipv6_endpoint() {
        let config = ServerConfig {
            ip: "::1".into(),
            ws_url: Some("ws://{host}:{wsPort}".into()),
            ws_port_offset: 2,
            ..Default::default()
        };
        assert_eq!(
            ServerEndpoint::from_server(&config, "::", 29200),
            ServerEndpoint::WebSocket {
                url: "ws://[::1]:29202".into(),
                origin: None,
            }
        );
    }

    #[tokio::test]
    async fn wss_starts_tls_and_reports_a_closed_peer() -> Result<()> {
        use tokio::{io::AsyncReadExt, net::TcpListener};

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = ServerEndpoint::WebSocket {
            url: format!("wss://{}/ws/29000", listener.local_addr()?),
            origin: None,
        };
        let peer = async {
            let (mut socket, _) = listener.accept().await?;
            let mut hello = [0; 6];
            socket.read_exact(&mut hello).await?;
            assert_eq!(hello[0], 22, "expected a TLS handshake record");
            assert_eq!(
                hello[5], 1,
                "expected a ClientHello before WebSocket negotiation"
            );
            anyhow::Ok(())
        };
        let client = async {
            // The fixture closes before sending a certificate; this must be an error, not a panic.
            ensure!(
                endpoint.connect().await.is_err(),
                "closed peer unexpectedly accepted WSS"
            );
            anyhow::Ok(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(peer, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn websocket_sends_origin_and_exposes_one_binary_stream() -> Result<()> {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        use tokio_tungstenite::{
            accept_hdr_async,
            tungstenite::handshake::server::{Request, Response},
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("ws://{}/ws/29100", listener.local_addr()?);
        let transfer = async {
            let (socket, _) = listener.accept().await?;
            let ws = accept_hdr_async(socket, |request: &Request, response: Response| {
                assert_eq!(request.uri().path(), "/ws/29100");
                assert_eq!(request.headers()[ORIGIN], "http://localhost:4040");
                Ok(response)
            })
            .await?;
            let mut stream = WebSocketByteStream::new(ws);
            let mut bytes = [0; 3];
            stream.read_exact(&mut bytes).await?;
            assert_eq!(&bytes, b"req");
            stream.write_all(b"re").await?;
            stream.flush().await?;
            stream.write_all(b"ply").await?;
            stream.flush().await?;
            anyhow::Ok(())
        };
        let client = async {
            let endpoint = ServerEndpoint::WebSocket {
                url,
                origin: Some("http://localhost:4040".into()),
            };
            let mut stream = endpoint.connect().await?;
            stream.write_all(b"req").await?;
            stream.flush().await?;
            let mut response = [0; 5];
            stream.read_exact(&mut response).await?;
            assert_eq!(&response, b"reply");
            anyhow::Ok(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(transfer, client)
        })
        .await??;
        Ok(())
    }
}
