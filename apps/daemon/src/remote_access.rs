use crate::network::{self, DiscoveredNetwork};
use meerkat_protocol::{
    Status,
    management::{RemoteAccess, RemoteAccessControl},
};
use meerkat_runtime::RuntimePeerAdapter;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, oneshot};

const NETWORK_CACHE_TTL: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct Identity {
    certificate: Vec<u8>,
    key: Vec<u8>,
}
struct Listener {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Result<(), meerkat_protocol::link::LinkError>>,
}
struct State {
    access: RemoteAccess,
    bound_port: Option<u16>,
    listener: Option<Listener>,
}
struct CachedNetwork {
    captured_at: Instant,
    discovered: DiscoveredNetwork,
}

/// Weak handle handed to the remote TLS listener so it can advertise fresh
/// routes without creating a reference cycle with `RemoteMachines`.
struct RouteAdvertiser(Weak<RemoteMachines>);

#[async_trait::async_trait]
impl RemoteAccessControl for RouteAdvertiser {
    async fn get(&self) -> Result<RemoteAccess, Status> {
        Err(Status::permission_denied("request forbidden"))
    }
    async fn enable(&self) -> Result<RemoteAccess, Status> {
        Err(Status::permission_denied("request forbidden"))
    }
    async fn set(&self, _: Option<String>) -> Result<RemoteAccess, Status> {
        Err(Status::permission_denied("request forbidden"))
    }
    async fn advertised_routes(&self) -> Vec<String> {
        match self.0.upgrade() {
            Some(remote) => remote.advertised_routes().await,
            None => Vec::new(),
        }
    }
}

pub(super) struct RemoteMachines {
    home: PathBuf,
    peer: RuntimePeerAdapter,
    secret: String,
    settings: meerkat_protocol::link::LinkSettings,
    default_port: u16,
    self_ref: OnceLock<Weak<Self>>,
    network_cache: Mutex<Option<CachedNetwork>>,
    state: Mutex<State>,
}
impl RemoteMachines {
    pub async fn open(
        home: PathBuf,
        peer: RuntimePeerAdapter,
        secret: String,
        settings: meerkat_protocol::link::LinkSettings,
        default_port: u16,
    ) -> Result<Arc<Self>, Status> {
        let address: Option<String> = match fs::read(home.join("remote-access.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(internal)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(internal(error)),
        };
        let this = Arc::new(Self {
            home,
            peer,
            secret,
            settings,
            default_port,
            self_ref: OnceLock::new(),
            network_cache: Mutex::new(None),
            state: Mutex::new(State {
                access: RemoteAccess {
                    install_script_url: install_script_url(),
                    ..RemoteAccess::default()
                },
                bound_port: None,
                listener: None,
            }),
        });
        let _ = this.self_ref.set(Arc::downgrade(&this));
        if address.is_some() {
            this.set(address).await?;
        }
        Ok(this)
    }
    pub async fn stop(&self) {
        let mut state = self.state.lock().await;
        if let Some(listener) = state.listener.take() {
            let _ = listener.stop.send(());
            let _ = listener.task.await;
        }
        state.bound_port = None;
    }
    fn identity(&self) -> Result<Identity, Status> {
        let path = self.home.join("machine-link-identity.json");
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(internal),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let rcgen::CertifiedKey { cert, signing_key } =
                    rcgen::generate_simple_self_signed(vec!["meerkat.local".into()])
                        .map_err(internal)?;
                let identity = Identity {
                    certificate: cert.der().to_vec(),
                    key: signing_key.serialize_der(),
                };
                private_write(&path, &serde_json::to_vec(&identity).map_err(internal)?)
                    .map_err(internal)?;
                Ok(identity)
            }
            Err(error) => Err(internal(error)),
        }
    }
    async fn discover_network(&self, force_refresh: bool) -> DiscoveredNetwork {
        if !force_refresh {
            let cache = self.network_cache.lock().await;
            if let Some(entry) = cache.as_ref()
                && entry.captured_at.elapsed() < NETWORK_CACHE_TTL
            {
                return entry.discovered.clone();
            }
        }
        let discovered = network::discover().await;
        let mut cache = self.network_cache.lock().await;
        *cache = Some(CachedNetwork {
            captured_at: Instant::now(),
            discovered: discovered.clone(),
        });
        discovered
    }
    fn route_advertiser(&self) -> Option<Arc<dyn RemoteAccessControl>> {
        self.self_ref
            .get()
            .cloned()
            .map(|weak| Arc::new(RouteAdvertiser(weak)) as Arc<dyn RemoteAccessControl>)
    }
}
#[async_trait::async_trait]
impl RemoteAccessControl for RemoteMachines {
    async fn enable(&self) -> Result<RemoteAccess, Status> {
        let discovered = self.discover_network(true).await;
        {
            let mut state = self.state.lock().await;
            if state.access.address.is_some() {
                if let Some(port) = state.bound_port {
                    state.access.endpoints = discovered.endpoints(port);
                }
                return Ok(state.access.clone());
            }
        }
        let Some(address) = discovered.preferred_address(self.default_port) else {
            return Ok(self.state.lock().await.access.clone());
        };
        self.configure(Some(address), true, Some(discovered)).await
    }
    async fn get(&self) -> Result<RemoteAccess, Status> {
        let bound_port = self.state.lock().await.bound_port;
        if let Some(port) = bound_port {
            let discovered = self.discover_network(false).await;
            let mut state = self.state.lock().await;
            if state.bound_port == Some(port) {
                state.access.endpoints = discovered.endpoints(port);
            }
            return Ok(state.access.clone());
        }
        Ok(self.state.lock().await.access.clone())
    }
    async fn set(&self, address: Option<String>) -> Result<RemoteAccess, Status> {
        self.configure(address, false, None).await
    }
    async fn advertised_routes(&self) -> Vec<String> {
        let (bound_port, active_address) = {
            let state = self.state.lock().await;
            (state.bound_port, state.access.address.clone())
        };
        let Some(port) = bound_port else {
            return Vec::new();
        };
        let discovered = self.discover_network(false).await;
        discovered.advertised_routes(port, active_address.as_deref())
    }
}
impl RemoteMachines {
    async fn configure(
        &self,
        address: Option<String>,
        automatic: bool,
        discovered: Option<DiscoveredNetwork>,
    ) -> Result<RemoteAccess, Status> {
        let mut address = address
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let port = address
            .as_deref()
            .map(|address| {
                if automatic {
                    Ok(self.default_port)
                } else {
                    validate_address(address)
                }
            })
            .transpose()?;
        let discovered = if port.is_some() {
            match discovered {
                Some(discovered) => Some(discovered),
                None => Some(self.discover_network(false).await),
            }
        } else {
            None
        };
        let mut state = self.state.lock().await;
        if automatic && state.access.address.is_some() {
            if let (Some(bound_port), Some(discovered)) = (state.bound_port, discovered.as_ref()) {
                state.access.endpoints = discovered.endpoints(bound_port);
            }
            return Ok(state.access.clone());
        }
        let mut next = RemoteAccess {
            address: address.clone(),
            cert_sha256: None,
            install_script_url: install_script_url(),
            endpoints: Vec::new(),
        };
        let mut bound_port = None;
        let prepared = if let Some(port) = port {
            let identity = self.identity()?;
            next.cert_sha256 = Some(meerkat_protocol::tls::fingerprint(&identity.certificate));
            let config = rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(internal)?
            .with_no_client_auth()
            .with_single_cert(
                vec![identity.certificate.into()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(identity.key).into(),
            )
            .map_err(internal)?;
            // The advertised host may change while the port stays the same.
            // Reuse the listening socket in that case; existing links stay valid.
            if state.bound_port == Some(port) && state.listener.is_some() {
                next.endpoints = discovered
                    .as_ref()
                    .map(|net| net.endpoints(port))
                    .unwrap_or_default();
                private_write(
                    &self.home.join("remote-access.json"),
                    &serde_json::to_vec(&address).map_err(internal)?,
                )
                .map_err(internal)?;
                state.access = next.clone();
                return Ok(next);
            }
            let socket = bind_all(port).map_err(|_| {
                Status::unavailable("This address cannot be used. Choose another port.")
            })?;
            let actual_port = socket.local_addr().map_err(internal)?.port();
            bound_port = Some(actual_port);
            if port == 0 {
                let host = address.as_deref().unwrap().rsplit_once(':').unwrap().0;
                address = Some(format!("{host}:{actual_port}"));
                next.address = address.clone();
            }
            next.endpoints = discovered
                .as_ref()
                .map(|net| net.endpoints(actual_port))
                .unwrap_or_default();
            Some((socket, tokio_rustls::TlsAcceptor::from(Arc::new(config))))
        } else {
            None
        };
        private_write(
            &self.home.join("remote-access.json"),
            &serde_json::to_vec(&address).map_err(internal)?,
        )
        .map_err(internal)?;
        if let Some(listener) = state.listener.take() {
            let _ = listener.stop.send(());
            let _ = listener.task.await;
        }
        if let Some((socket, tls)) = prepared {
            let (stop, stopped) = oneshot::channel();
            let peer = self.peer.clone();
            let secret = self.secret.clone();
            let settings = self.settings.clone();
            let advertiser = self.route_advertiser();
            let task = tokio::spawn(meerkat_protocol::resources::serve_configured(
                socket,
                secret,
                peer,
                settings,
                advertiser,
                Some(tls),
                None,
                async {
                    let _ = stopped.await;
                },
            ));
            state.listener = Some(Listener { stop, task });
        }
        state.bound_port = bound_port;
        state.access = next.clone();
        Ok(next)
    }
}
/// Set by the release build to this release's install script.
fn install_script_url() -> Option<String> {
    option_env!("MEERKAT_INSTALL_SCRIPT_URL").map(str::to_owned)
}

fn validate_address(address: &str) -> Result<u16, Status> {
    let invalid = || Status::invalid_argument("Enter an address such as 192.168.1.20:7443.");
    let (host, port) = address.rsplit_once(':').ok_or_else(invalid)?;
    if host.is_empty()
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    {
        return Err(invalid());
    }
    if host.contains(':') {
        if !host.starts_with('[')
            || !host.ends_with(']')
            || host[1..host.len() - 1]
                .parse::<std::net::Ipv6Addr>()
                .is_err()
        {
            return Err(invalid());
        }
    } else if host.contains(['[', ']'])
        || host
            .trim_end_matches('.')
            .split('.')
            .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        return Err(invalid());
    }
    let port: u16 = port.parse().map_err(|_| invalid())?;
    if port == 0 {
        return Err(invalid());
    }
    Ok(port)
}
fn internal(error: impl std::fmt::Display) -> Status {
    Status::internal(error.to_string())
}
fn private_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = path.with_extension(format!("tmp-{}-{nonce}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        fs::File::open(path.parent().expect("home"))?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn bind_all(port: u16) -> io::Result<tokio::net::TcpListener> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_only_v6(false)?;
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&std::net::SocketAddr::new(std::net::Ipv6Addr::UNSPECIFIED.into(), port).into())?;
    socket.listen(128)?;
    tokio::net::TcpListener::from_std(socket.into())
}
