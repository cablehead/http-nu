use std::io::{self, Seek};
use std::path::PathBuf;
use std::sync::Arc;

use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

#[cfg(windows)]
mod win_uds_compat {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio_util::compat::Compat;
    use win_uds::net::{AsyncListener, AsyncStream};

    pub struct WinUnixStream(Compat<AsyncStream>);

    impl WinUnixStream {
        pub async fn connect<P: AsRef<std::path::Path>>(path: P) -> io::Result<Self> {
            use tokio_util::compat::FuturesAsyncReadCompatExt;
            let stream = AsyncStream::connect(path).await?;
            Ok(Self(stream.compat()))
        }
    }

    impl AsyncRead for WinUnixStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for WinUnixStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }

    pub struct WinUnixListener {
        inner: AsyncListener,
        path: std::path::PathBuf,
    }

    impl WinUnixListener {
        pub fn bind<P: AsRef<std::path::Path>>(path: P) -> io::Result<Self> {
            let path_buf = path.as_ref().to_path_buf();
            Ok(Self {
                inner: AsyncListener::bind(path)?,
                path: path_buf,
            })
        }

        pub async fn accept(&self) -> io::Result<(WinUnixStream, ())> {
            use tokio_util::compat::FuturesAsyncReadCompatExt;
            let (stream, _addr) = self.inner.accept().await?;
            Ok((WinUnixStream(stream.compat()), ()))
        }

        pub fn local_addr(&self) -> io::Result<std::path::PathBuf> {
            Ok(self.path.clone())
        }
    }
}

#[cfg(windows)]
use win_uds_compat::WinUnixListener;

pub trait AsyncReadWrite: AsyncRead + AsyncWrite {}

impl<T: AsyncRead + AsyncWrite> AsyncReadWrite for T {}

pub type AsyncReadWriteBox = Box<dyn AsyncReadWrite + Unpin + Send>;

/// A connection the listener has taken, with its TLS handshake, if it has
/// one, still to run.
pub enum Accepted {
    Plain(AsyncReadWriteBox),
    Tls(TlsAcceptor, TcpStream),
}

impl Accepted {
    /// Runs the TLS handshake, if there is one. Call it on the connection's
    /// own task, so a client that never finishes its handshake holds up only
    /// itself, and not the loop that accepts every connection.
    ///
    /// Also returns the client's certificate, as DER, when the handshake
    /// asked for one (--tls-client-ca) and the client sent it: the first in
    /// its chain, already verified.
    pub async fn ready(self) -> io::Result<(AsyncReadWriteBox, Option<Vec<u8>>)> {
        match self {
            Accepted::Plain(stream) => Ok((stream, None)),
            Accepted::Tls(acceptor, stream) => match acceptor.accept(stream).await {
                Ok(tls_stream) => {
                    let client_cert = tls_stream
                        .get_ref()
                        .1
                        .peer_certificates()
                        .and_then(|chain| chain.first())
                        .map(|cert| cert.to_vec());
                    Ok((Box::new(tls_stream) as AsyncReadWriteBox, client_cert))
                }
                Err(e) => Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    format!("TLS error: {e}"),
                )),
            },
        }
    }
}

pub struct TlsConfig {
    pub config: Arc<ServerConfig>,
    acceptor: TlsAcceptor,
}

/// Mutual TLS: the certificate authorities whose client certificates the
/// server accepts, and whether a client may connect without one.
pub struct ClientCa {
    pub path: PathBuf,
    pub optional: bool,
}

impl TlsConfig {
    pub fn from_pem(pem_path: PathBuf, client_ca: Option<ClientCa>) -> io::Result<Self> {
        let pem = std::fs::File::open(&pem_path).map_err(|e| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Failed to open PEM file {}: {}", pem_path.display(), e),
            )
        })?;
        let mut pem = std::io::BufReader::new(pem);

        let certs = rustls_pemfile::certs(&mut pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid certificate: {e}"),
                )
            })?;

        if certs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "No certificates found",
            ));
        }

        pem.seek(std::io::SeekFrom::Start(0))?;

        let key = rustls_pemfile::private_key(&mut pem)
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid private key: {e}"),
                )
            })?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "No private key found"))?;

        let builder = rustls::ServerConfig::builder();
        let builder = match client_ca {
            None => builder.with_no_client_auth(),
            Some(ca) => builder.with_client_cert_verifier(client_verifier(&ca)?),
        };
        let mut config = builder.with_single_cert(certs, key).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("TLS config error: {e}"))
        })?;

        // Enable HTTP/2 via ALPN (advertise h2 first, then http/1.1)
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

        let config = Arc::new(config);
        let acceptor = TlsAcceptor::from(config.clone());
        Ok(Self { config, acceptor })
    }
}

/// Checks each client's certificate against the authorities in `ca.path`.
/// Unless `ca.optional`, a client without one is refused in the handshake.
fn client_verifier(
    ca: &ClientCa,
) -> io::Result<Arc<dyn rustls::server::danger::ClientCertVerifier>> {
    let invalid = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    let pem = std::fs::File::open(&ca.path).map_err(|e| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Failed to open client CA file {}: {}", ca.path.display(), e),
        )
    })?;
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_pemfile::certs(&mut std::io::BufReader::new(pem)) {
        let cert = cert.map_err(|e| invalid(format!("Invalid client CA certificate: {e}")))?;
        roots
            .add(cert)
            .map_err(|e| invalid(format!("Invalid client CA certificate: {e}")))?;
    }
    let mut builder = rustls::server::WebPkiClientVerifier::builder(Arc::new(roots));
    if ca.optional {
        builder = builder.allow_unauthenticated();
    }
    builder
        .build()
        .map_err(|e| invalid(format!("Client CA error: {e}")))
}

pub enum Listener {
    Tcp {
        listener: Arc<TcpListener>,
        tls_config: Option<TlsConfig>,
    },
    #[cfg(unix)]
    Unix(UnixListener),
    #[cfg(windows)]
    Unix(WinUnixListener),
}

impl Listener {
    /// Takes the next connection. A TLS connection comes back before its
    /// handshake: [`Accepted::ready`] runs it.
    pub async fn accept(&mut self) -> io::Result<(Accepted, Option<std::net::SocketAddr>)> {
        match self {
            Listener::Tcp {
                listener,
                tls_config,
            } => {
                let (stream, addr) = listener.accept().await?;
                let accepted = match tls_config {
                    Some(tls) => Accepted::Tls(tls.acceptor.clone(), stream),
                    None => Accepted::Plain(Box::new(stream)),
                };
                Ok((accepted, Some(addr)))
            }
            #[cfg(unix)]
            Listener::Unix(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok((Accepted::Plain(Box::new(stream)), None))
            }
            #[cfg(windows)]
            Listener::Unix(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok((Accepted::Plain(Box::new(stream)), None))
            }
        }
    }

    pub async fn bind(addr: &str, tls_config: Option<TlsConfig>) -> io::Result<Self> {
        // Check if address looks like a Unix socket path
        fn is_unix_path(addr: &str) -> bool {
            addr.starts_with('/') || addr.starts_with('.')
        }

        #[cfg(windows)]
        fn is_windows_path(s: &str) -> bool {
            let bytes = s.as_bytes();
            bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
        }

        #[cfg(windows)]
        {
            if is_unix_path(addr) || is_windows_path(addr) {
                if tls_config.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "TLS is not supported with Unix domain sockets",
                    ));
                }
                let _ = std::fs::remove_file(addr);
                let listener = WinUnixListener::bind(addr)?;
                Ok(Listener::Unix(listener))
            } else {
                let mut addr = addr.to_owned();
                if addr.starts_with(':') {
                    addr = format!("127.0.0.1{addr}");
                }
                let listener = TcpListener::bind(addr).await?;
                Ok(Listener::Tcp {
                    listener: Arc::new(listener),
                    tls_config,
                })
            }
        }

        #[cfg(unix)]
        {
            if is_unix_path(addr) {
                if tls_config.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "TLS is not supported with Unix domain sockets",
                    ));
                }
                let _ = std::fs::remove_file(addr);
                let listener = UnixListener::bind(addr)?;
                Ok(Listener::Unix(listener))
            } else {
                let mut addr = addr.to_owned();
                if addr.starts_with(':') {
                    addr = format!("127.0.0.1{addr}");
                }
                let listener = TcpListener::bind(addr).await?;
                Ok(Listener::Tcp {
                    listener: Arc::new(listener),
                    tls_config,
                })
            }
        }
    }

    /// Path of the Unix socket this listener owns, if any. `None` for TCP.
    pub fn socket_path(&self) -> Option<std::path::PathBuf> {
        match self {
            Listener::Tcp { .. } => None,
            #[cfg(unix)]
            Listener::Unix(listener) => listener
                .local_addr()
                .ok()?
                .as_pathname()
                .map(|p| p.to_path_buf()),
            #[cfg(windows)]
            Listener::Unix(listener) => listener.local_addr().ok(),
        }
    }
}

/// Connect to an HTTP/1 server listening on the Unix domain socket at `path`.
/// Uses the same platform shim as the serve side, so it works on Windows too.
#[cfg(unix)]
pub async fn connect_unix(path: &str) -> io::Result<AsyncReadWriteBox> {
    Ok(Box::new(tokio::net::UnixStream::connect(path).await?))
}

#[cfg(windows)]
pub async fn connect_unix(path: &str) -> io::Result<AsyncReadWriteBox> {
    Ok(Box::new(
        win_uds_compat::WinUnixStream::connect(path).await?,
    ))
}

impl Clone for Listener {
    fn clone(&self) -> Self {
        match self {
            Listener::Tcp {
                listener,
                tls_config,
            } => Listener::Tcp {
                listener: listener.clone(),
                tls_config: tls_config.clone(),
            },
            #[cfg(unix)]
            Listener::Unix(_) => {
                panic!("Cannot clone a Unix listener")
            }
            #[cfg(windows)]
            Listener::Unix(_) => {
                panic!("Cannot clone a Unix listener")
            }
        }
    }
}

impl Clone for TlsConfig {
    fn clone(&self) -> Self {
        TlsConfig {
            config: self.config.clone(),
            acceptor: TlsAcceptor::from(self.config.clone()),
        }
    }
}

impl std::fmt::Display for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Listener::Tcp {
                listener,
                tls_config,
            } => {
                let addr = listener.local_addr().unwrap();
                let tls_suffix = if tls_config.is_some() { " (TLS)" } else { "" };
                write!(f, "{}:{}{}", addr.ip(), addr.port(), tls_suffix)
            }
            #[cfg(unix)]
            Listener::Unix(listener) => {
                let addr = listener.local_addr().unwrap();
                let path = addr.as_pathname().unwrap();
                write!(f, "{}", path.display())
            }
            #[cfg(windows)]
            Listener::Unix(listener) => {
                let path = listener.local_addr().unwrap();
                write!(f, "{}", path.display())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    #[cfg(windows)]
    use super::win_uds_compat::WinUnixStream;

    async fn exercise_listener(addr: &str) {
        let mut listener = Listener::bind(addr, None).await.unwrap();
        let listener_addr = match &listener {
            Listener::Tcp { listener, .. } => {
                let addr = listener.local_addr().unwrap();
                format!("{}:{}", addr.ip(), addr.port())
            }
            #[cfg(unix)]
            Listener::Unix(listener) => {
                let addr = listener.local_addr().unwrap();
                addr.as_pathname().unwrap().to_string_lossy().to_string()
            }
            #[cfg(windows)]
            Listener::Unix(listener) => {
                let path = listener.local_addr().unwrap();
                path.to_string_lossy().to_string()
            }
        };

        let client_task: tokio::task::JoinHandle<
            Result<Box<dyn AsyncReadWrite + Send + Unpin>, std::io::Error>,
        > = tokio::spawn(async move {
            #[cfg(unix)]
            if listener_addr.starts_with('/') {
                use tokio::net::UnixStream;
                let stream = UnixStream::connect(&listener_addr).await?;
                return Ok(Box::new(stream) as AsyncReadWriteBox);
            }
            #[cfg(windows)]
            if listener_addr.starts_with('/') || listener_addr.chars().nth(1) == Some(':') {
                let stream = WinUnixStream::connect(&listener_addr).await?;
                return Ok(Box::new(stream) as AsyncReadWriteBox);
            }
            let stream = TcpStream::connect(&listener_addr).await?;
            Ok(Box::new(stream) as AsyncReadWriteBox)
        });

        let (accepted, _) = listener.accept().await.unwrap();
        let (mut serve, _) = accepted.ready().await.unwrap();
        let want = b"Hello from server!";
        serve.write_all(want).await.unwrap();
        drop(serve);

        let mut client = client_task.await.unwrap().unwrap();
        let mut got = Vec::new();
        client.read_to_end(&mut got).await.unwrap();
        assert_eq!(want.to_vec(), got);
    }

    #[tokio::test]
    async fn test_bind_tcp() {
        exercise_listener("127.0.0.1:0").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bind_unix() {
        let temp_dir = tempfile::tempdir().unwrap();
        let path = temp_dir.path().join("test.sock");
        let path = path.to_str().unwrap();
        exercise_listener(path).await;
    }
}
