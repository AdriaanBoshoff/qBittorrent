//! The web panel: Teal in a browser. Off until the user turns it on.
//!
//! It only speaks HTTPS. Addresses that are not allowed are turned away before they can send
//! anything, and nothing but the sign-in page works without signing in.

use crate::{
    activity::activity,
    blocks,
    engine::{Command, Link, NewTorrent, Snapshot, Status as TorrentStatus, Torrent},
    history::now,
    safety::{self, Review},
    settings::{self, Settings},
    storage::Priority,
};
use anyhow::{Context as _, Result, bail, ensure};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path as Part, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

pub const CERTIFICATE: &str = "web-certificate.json";
const COOKIE: &str = "__Host-teal";
/// Browsers refuse certificates that are valid much longer than a year.
const VALID_DAYS: u64 = 397;
const RENEW_DAYS: u64 = 30;
const DAY: u64 = 86_400;
const SESSION: Duration = Duration::from_secs(12 * 3600);
const MOST_SESSIONS: usize = 200;
const MOST_CONNECTIONS: usize = 100;
/// So many wrong passwords from one address, and it has to wait.
const WRONG_TRIES: u32 = 5;
const WAIT: Duration = Duration::from_secs(15 * 60);
pub const MIN_PASSWORD: usize = 10;

/// The addresses of home networks, and of this PC.
pub const HOME: &str = "10.0.0.0/8\n172.16.0.0/12\n192.168.0.0/16\n169.254.0.0/16\n127.0.0.0/8\n\
                        ::1\nfc00::/7\nfe80::/10";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    /// Made with Argon2id. The password itself is not kept.
    pub hash: String,
    /// Others can only look.
    pub admin: bool,
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "User({}, {})", self.name, self.admin)
    }
}

impl User {
    pub fn new(name: &str, password: &str, admin: bool) -> Result<Self> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 40 && name == safety::clean(name),
            "Choose a name of at most 40 characters."
        );
        ensure!(
            password.chars().count() >= MIN_PASSWORD && password.len() <= 1000,
            "The password needs at least {MIN_PASSWORD} characters."
        );
        Ok(Self {
            name: name.to_owned(),
            hash: hash(password)?,
            admin,
        })
    }
}

fn hash(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("The password could not be stored: {e}"))
}

fn right(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebPanel {
    pub on: bool,
    pub port: u16,
    /// Also for other devices. Otherwise only this PC can open it.
    pub network: bool,
    pub users: Vec<User>,
    /// One address or range in each line.
    pub allow: String,
    pub block: String,
}

impl Default for WebPanel {
    fn default() -> Self {
        Self {
            on: false,
            port: 8443,
            network: false,
            users: Vec::new(),
            allow: HOME.into(),
            block: String::new(),
        }
    }
}

fn ranges(text: &str) -> Result<Vec<blocks::Range>> {
    text.split([',', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(blocks::parse)
        .collect()
}

impl WebPanel {
    pub fn check(&self) -> Result<()> {
        ranges(&self.allow).context("Allowed addresses")?;
        ranges(&self.block).context("Blocked addresses")?;
        if self.on {
            ensure!(self.port > 0, "Choose a port for the web panel.");
            ensure!(
                !self.users.is_empty(),
                "Add a user for the web panel first."
            );
            ensure!(
                self.users.iter().any(|u| u.admin),
                "One user of the web panel must be an admin."
            );
        }
        Ok(())
    }

    /// A list that can't be read allows nobody.
    fn lets_in(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        let within = |text: &str| {
            let all = ranges(text).ok()?;
            Some(all.iter().any(|(a, b)| (*a..=*b).contains(&ip)))
        };
        within(&self.block) == Some(false) && within(&self.allow) == Some(true)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Off,
    Running {
        port: u16,
        fingerprint: String,
    },
    Failed(String),
}

struct Login {
    user: String,
    /// A new password ends the sessions that used the old one.
    hash: String,
    until: Instant,
    /// Torrents that were looked at, but not added yet.
    review: Option<Review>,
}

struct Shared {
    settings: RwLock<Settings>,
    changed: Notify,
    status: Mutex<Status>,
    link: Link,
    snapshot: Arc<Mutex<Snapshot>>,
    data: PathBuf,
    sessions: Mutex<HashMap<[u8; 32], Login>>,
    wrong: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    hashing: Semaphore,
    /// Checked for names that don't exist, so that these take just as long.
    nobody: String,
}

/// Runs while Teal does. It listens only when it is turned on.
pub struct Server {
    shared: Arc<Shared>,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
}

impl Server {
    pub(crate) fn new(
        data: &Path,
        settings: &Settings,
        link: Link,
        snapshot: Arc<Mutex<Snapshot>>,
    ) -> Self {
        let server = Self {
            shared: Arc::new(Shared {
                settings: RwLock::new(settings.clone()),
                changed: Notify::new(),
                status: Mutex::default(),
                link,
                snapshot,
                data: data.to_owned(),
                sessions: Mutex::default(),
                wrong: Mutex::default(),
                hashing: Semaphore::new(2),
                nobody: hash("nobody has this password").unwrap_or_default(),
            }),
            runtime: Mutex::new(None),
        };
        server.start_if_on();
        server
    }

    pub(crate) fn apply(&self, settings: &Settings) {
        *self.shared.settings.write().unwrap() = settings.clone();
        self.start_if_on();
        self.shared.changed.notify_one();
    }

    fn start_if_on(&self) {
        let mut runtime = self.runtime.lock().unwrap();
        if runtime.is_some() || !self.shared.settings.read().unwrap().web.on {
            return;
        }
        let new = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("teal-web")
            .enable_all()
            .build();
        match new {
            Ok(new) => {
                new.spawn(run(self.shared.clone()));
                *runtime = Some(new);
            }
            Err(e) => self.shared.set(Status::Failed(e.to_string())),
        }
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.lock().unwrap().take() {
            runtime.shutdown_background();
        }
    }
}

// ---- Certificate ---------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Certificate {
    /// In seconds since 1970.
    ends: u64,
    certificate: String,
    key: String,
}

fn make_certificate(today: u64) -> Result<Certificate> {
    let mut names = vec!["localhost".to_owned(), "127.0.0.1".into(), "::1".into()];
    if let Ok(name) = std::env::var("COMPUTERNAME")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        names.push(name.to_lowercase());
    }
    for ip in crate::adapters::all().into_values().flatten() {
        // Only those of the home network. Others would tell visitors more than they need.
        if matches!(ip, IpAddr::V4(ip) if ip.is_private()) {
            names.push(ip.to_string());
        }
    }
    let mut params = rcgen::CertificateParams::new(names)?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Teal web panel");
    let date = |time: u64| {
        let (y, m, d) = crate::geo::civil((time / DAY) as i64);
        rcgen::date_time_ymd(y as i32, m as u8, d as u8)
    };
    // From yesterday, for devices with a slightly wrong clock.
    params.not_before = date(today - DAY);
    let ends = (today / DAY + VALID_DAYS - 1) * DAY;
    params.not_after = date(ends);
    let key = rcgen::KeyPair::generate()?;
    Ok(Certificate {
        ends,
        certificate: params.self_signed(&key)?.pem(),
        key: key.serialize_pem(),
    })
}

/// The saved certificate, or a new one when there is none or it ends soon.
fn certificate(data: &Path) -> Result<(Certificate, ServerConfig, String)> {
    let file = data.join(CERTIFICATE);
    let today = now();
    let saved: Option<Certificate> = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|c: &Certificate| c.ends > today + RENEW_DAYS * DAY);
    if let Some(saved) = saved
        && let Ok((config, print)) = tls(&saved)
    {
        return Ok((saved, config, print));
    }
    let new = make_certificate(today).context("The certificate could not be made")?;
    settings::save(&file, &new)?;
    let (config, print) = tls(&new)?;
    Ok((new, config, print))
}

fn tls(c: &Certificate) -> Result<(ServerConfig, String)> {
    let certificate = CertificateDer::from_pem_slice(c.certificate.as_bytes())?;
    let key = PrivateKeyDer::from_pem_slice(c.key.as_bytes())?;
    let print: Vec<String> = Sha256::digest(&certificate)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((config, print.join(":")))
}

// ---- Connections ---------------------------------------------------------

async fn run(shared: Arc<Shared>) {
    loop {
        let web = shared.settings.read().unwrap().web.clone();
        if !web.on {
            shared.sessions.lock().unwrap().clear();
            shared.set(Status::Off);
            shared.changed.notified().await;
            continue;
        }
        if let Err(e) = listen(&shared, &web).await {
            shared.set(Status::Failed(format!("{e:#}")));
            // Another program may leave the port later.
            tokio::select! {
                _ = shared.changed.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
        }
    }
}

/// Ends when the port changes, the panel is turned off, or the certificate is renewed.
async fn listen(shared: &Arc<Shared>, web: &WebPanel) -> Result<()> {
    web.check()?;
    let (saved, config, fingerprint) = certificate(&shared.data)?;
    let tls = TlsAcceptor::from(Arc::new(config));
    let address: SocketAddr = match web.network {
        true => (Ipv6Addr::UNSPECIFIED, web.port).into(),
        false => (Ipv4Addr::LOCALHOST, web.port).into(),
    };
    let options = librqbit::sockets::BindOpts {
        request_dualstack: true,
        ..Default::default()
    };
    let listener = librqbit::sockets::TcpListener::bind_tcp(address, options).map_err(|_| {
        anyhow::anyhow!(
            "Port {} is used by another program. Choose another one.",
            web.port
        )
    })?;
    shared.set(Status::Running {
        port: web.port,
        fingerprint,
    });
    let router = router(shared.clone());
    let room = Arc::new(Semaphore::new(MOST_CONNECTIONS));
    // Ends all connections with the listener.
    let mut open = tokio::task::JoinSet::new();
    let mut hour = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tokio::select! {
            _ = shared.changed.notified() => {
                let new = shared.settings.read().unwrap().web.clone();
                if (new.on, new.port, new.network) != (web.on, web.port, web.network) {
                    return Ok(());
                }
                new.check()?;
            }
            _ = hour.tick() => {
                if saved.ends < now() + RENEW_DAYS * DAY {
                    return Ok(());
                }
            }
            Some(_) = open.join_next() => {}
            Ok((stream, from)) = listener.accept() => {
                let ip = from.ip().to_canonical();
                if !shared.settings.read().unwrap().web.lets_in(ip) {
                    continue;
                }
                let Ok(place) = room.clone().try_acquire_owned() else {
                    continue;
                };
                let (tls, router) = (tls.clone(), router.clone().layer(Extension(ip)));
                open.spawn(async move {
                    let _place = place;
                    let shake = tokio::time::timeout(Duration::from_secs(10), tls.accept(stream));
                    let Ok(Ok(stream)) = shake.await else { return };
                    let serve = hyper::server::conn::http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(20))
                        .max_buf_size(32 << 10)
                        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router));
                    // Nobody needs one connection for longer, and slow ones should not pile up.
                    let _ = tokio::time::timeout(Duration::from_secs(600), serve).await;
                });
            }
        }
    }
}

// ---- Pages ---------------------------------------------------------------

type App = State<Arc<Shared>>;

/// A mistake with a text that the visitor can read.
struct Refused(StatusCode, String);

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn wrong(text: impl Into<String>) -> Refused {
    Refused(StatusCode::BAD_REQUEST, text.into())
}

fn router(shared: Arc<Shared>) -> Router {
    let file = |kind: &'static str, content: &'static [u8]| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], content) })
    };
    let html = include_bytes!("../assets/web/index.html");
    Router::new()
        .route("/", file("text/html; charset=utf-8", html))
        .route(
            "/app.js",
            file("text/javascript", include_bytes!("../assets/web/app.js")),
        )
        .route(
            "/style.css",
            file("text/css", include_bytes!("../assets/web/style.css")),
        )
        .route(
            "/font-400.ttf",
            file(
                "font/ttf",
                include_bytes!("../assets/HankenGrotesk-400.ttf"),
            ),
        )
        .route(
            "/font-600.ttf",
            file(
                "font/ttf",
                include_bytes!("../assets/HankenGrotesk-600.ttf"),
            ),
        )
        .route(
            "/icon.ico",
            file("image/x-icon", include_bytes!("../assets/teal.ico")),
        )
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/state", get(state))
        .route("/api/torrents/{id}/files", get(files).post(select))
        .route("/api/torrents/{id}/{action}", post(act))
        .route("/api/review", post(review))
        .route("/api/add", post(add))
        .layer(DefaultBodyLimit::max(safety::MAX_TORRENT_BYTES))
        .layer(middleware::from_fn(guard))
        .with_state(shared)
}

/// Refuses requests that another website made, and tells the browser what it may do.
async fn guard(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let own = |origin: &HeaderValue| {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        origin
            .to_str()
            .ok()
            .and_then(|o| o.strip_prefix("https://"))
            == host
    };
    let from_us = headers.get(header::ORIGIN).is_none_or(own) && headers.contains_key("x-teal");
    let mut response = if request.method() != Method::GET && !from_us {
        Refused(StatusCode::FORBIDDEN, "Not from this page.".into()).into_response()
    } else {
        next.run(request).await
    };
    let policy = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
                  img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
                  frame-ancestors 'none'";
    for (name, value) in [
        ("content-security-policy", policy),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cache-control", "no-store"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

fn token(headers: &HeaderMap) -> Option<[u8; 32]> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = cookies
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)?
        .1;
    // Only a digest is kept, so finding it takes no time that tells something.
    Some(Sha256::digest(value).into())
}

impl Shared {
    fn set(&self, status: Status) {
        *self.status.lock().unwrap() = status;
    }

    /// Who this is. Changes in the settings count at once.
    fn who(&self, headers: &HeaderMap) -> Result<([u8; 32], User), Refused> {
        let nobody = || Refused(StatusCode::UNAUTHORIZED, "Sign in first.".into());
        let token = token(headers).ok_or_else(nobody)?;
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| s.until > Instant::now());
        let session = sessions.get(&token).ok_or_else(nobody)?;
        let settings = self.settings.read().unwrap();
        let user = settings
            .web
            .users
            .iter()
            .find(|u| u.name == session.user && u.hash == session.hash);
        user.map(|u| (token, u.clone())).ok_or_else(nobody)
    }

    fn admin(&self, headers: &HeaderMap) -> Result<[u8; 32], Refused> {
        match self.who(headers)? {
            (token, user) if user.admin => Ok(token),
            _ => Err(Refused(
                StatusCode::FORBIDDEN,
                "You can look, but not change anything.".into(),
            )),
        }
    }

    fn torrent(&self, id: &str) -> Result<Torrent, Refused> {
        let snapshot = self.snapshot.lock().unwrap();
        let found = snapshot.torrents.iter().find(|t| t.id == id);
        found.cloned().ok_or_else(|| {
            Refused(
                StatusCode::NOT_FOUND,
                "This torrent is no longer in the list.".into(),
            )
        })
    }

    /// Counts a try before the password is checked, so that many at once don't help.
    fn may_try(&self, ip: IpAddr) -> bool {
        let who = blocks::person(ip).0;
        let mut wrong = self.wrong.lock().unwrap();
        wrong.retain(|_, (_, last)| last.elapsed() < WAIT);
        if wrong.len() > 10_000 {
            return false;
        }
        let (count, last) = wrong.entry(who).or_insert((0, Instant::now()));
        if *count >= WRONG_TRIES {
            return false;
        }
        (*count, *last) = (*count + 1, Instant::now());
        true
    }
}

#[derive(Deserialize)]
struct SignIn {
    name: String,
    password: String,
}

async fn login(
    State(app): App,
    Extension(ip): Extension<IpAddr>,
    Json(sent): Json<SignIn>,
) -> Result<Response, Refused> {
    if sent.password.len() > 1000 {
        return Err(wrong("The password is too long."));
    }
    if !app.may_try(ip) {
        return Err(Refused(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many wrong passwords. Try again in 15 minutes.".into(),
        ));
    }
    let user = {
        let settings = app.settings.read().unwrap();
        let mut users = settings.web.users.iter();
        users.find(|u| u.name == sent.name.trim()).cloned()
    };
    let hash = user.as_ref().map_or(&app.nobody, |u| &u.hash).clone();
    let _turn = app.hashing.acquire().await;
    let good = tokio::task::spawn_blocking(move || right(&sent.password, &hash)).await;
    let Some(user) = user.filter(|_| good.unwrap_or(false)) else {
        return Err(Refused(
            StatusCode::UNAUTHORIZED,
            "The name or the password is wrong.".into(),
        ));
    };
    app.wrong.lock().unwrap().remove(&blocks::person(ip).0);
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(|_| {
        Refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "No random numbers.".into(),
        )
    })?;
    let secret: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let mut sessions = app.sessions.lock().unwrap();
    sessions.retain(|_, s| s.until > Instant::now());
    if sessions.len() >= MOST_SESSIONS
        && let Some(oldest) = sessions.iter().min_by_key(|(_, s)| s.until).map(|s| *s.0)
    {
        sessions.remove(&oldest);
    }
    sessions.insert(
        Sha256::digest(&secret).into(),
        Login {
            user: user.name,
            hash: user.hash,
            until: Instant::now() + SESSION,
            review: None,
        },
    );
    let cookie = format!(
        "{COOKIE}={secret}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={}",
        SESSION.as_secs()
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response())
}

async fn logout(State(app): App, headers: HeaderMap) -> Response {
    if let Some(token) = token(&headers) {
        app.sessions.lock().unwrap().remove(&token);
    }
    let cookie = format!("{COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0");
    ([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response()
}

async fn state(State(app): App, headers: HeaderMap) -> Result<Json<Value>, Refused> {
    let (_, user) = app.who(&headers)?;
    let s = app.snapshot.lock().unwrap();
    let torrents: Vec<Value> = s
        .torrents
        .iter()
        .map(|t| {
            let now = activity(t, s.search.is_some());
            json!({
                "id": t.id,
                "name": t.name,
                "status": format!("{:?}", t.status),
                "runs": !matches!(
                    t.status,
                    TorrentStatus::Paused | TorrentStatus::Finished | TorrentStatus::Error
                ),
                "progress": t.progress(),
                "size": t.size,
                "have": t.have,
                "down": t.down,
                "up": t.up,
                "uploaded": t.uploaded,
                "ratio": t.ratio(),
                "peers": t.peers,
                "left": t.seconds_left(),
                "priority": format!("{:?}", t.priority),
                "error": t.error.is_some(),
                // The long text can have a folder of this PC in it.
                "now": if t.moving.is_some() { now.short.to_owned() } else { now.long },
            })
        })
        .collect();
    Ok(Json(json!({
        "user": user.name,
        "admin": user.admin,
        "version": env!("CARGO_PKG_VERSION"),
        "online": s.health == crate::engine::Health::Running,
        "session": [s.session.down, s.session.up],
        "torrents": torrents,
    })))
}

async fn files(
    State(app): App,
    headers: HeaderMap,
    Part(id): Part<String>,
) -> Result<Json<Value>, Refused> {
    app.who(&headers)?;
    let t = app.torrent(&id)?;
    let files = t.files.iter().enumerate().filter(|(_, f)| !f.padding);
    let files: Vec<Value> = files
        .map(|(i, f)| {
            json!({
                "id": i,
                "path": f.path,
                "size": f.len,
                "have": t.file_have.get(i).copied().unwrap_or(0),
                "wanted": f.wanted,
            })
        })
        .collect();
    Ok(Json(json!(files)))
}

#[derive(Deserialize)]
struct Selection {
    files: Vec<usize>,
    on: bool,
}

async fn select(
    State(app): App,
    headers: HeaderMap,
    Part(id): Part<String>,
    Json(sent): Json<Selection>,
) -> Result<Json<Value>, Refused> {
    app.admin(&headers)?;
    app.torrent(&id)?;
    app.link.send(Command::Select {
        id,
        files: sent.files,
        on: sent.on,
    });
    Ok(Json(json!({})))
}

async fn act(
    State(app): App,
    headers: HeaderMap,
    Part((id, action)): Part<(String, String)>,
) -> Result<Json<Value>, Refused> {
    app.admin(&headers)?;
    app.torrent(&id)?;
    app.link.send(match action.as_str() {
        "pause" => Command::Pause(id),
        "resume" => Command::Resume(id),
        "recheck" => Command::Recheck(id),
        "reannounce" => Command::Reannounce(id),
        "high" => Command::SetPriority(id, Priority::High),
        "normal" => Command::SetPriority(id, Priority::Normal),
        "low" => Command::SetPriority(id, Priority::Low),
        "remove" => Command::Remove {
            id,
            delete_files: false,
        },
        "delete" => Command::Remove {
            id,
            delete_files: true,
        },
        _ => return Err(wrong("Teal can't do that.")),
    });
    Ok(Json(json!({})))
}

/// Takes a magnet link as text, or a torrent file. Nothing is on the disk yet after this.
async fn review(State(app): App, headers: HeaderMap, body: Bytes) -> Result<Json<Value>, Refused> {
    let token = app.admin(&headers)?;
    let found = if body.starts_with(b"magnet:") {
        let link = String::from_utf8_lossy(&body).trim().to_owned();
        let (reply, answer) = oneshot::channel();
        app.link.send(Command::ReviewFor(link, reply));
        answer
            .await
            .unwrap_or_else(|_| Err("Teal is offline.".into()))
    } else {
        safety::review_torrent(&body, &[]).map_err(|e| format!("{e:#}"))
    };
    let found = found.map_err(wrong)?;
    let files = found.files.iter().enumerate().filter(|(_, f)| !f.padding);
    let files: Vec<Value> = files
        .map(|(i, f)| json!({ "id": i, "path": f.path, "size": f.len, "risk": f.risk }))
        .collect();
    let answer = json!({ "name": found.name, "size": found.total, "files": files });
    if let Some(session) = app.sessions.lock().unwrap().get_mut(&token) {
        session.review = Some(found);
    }
    Ok(Json(answer))
}

/// Adds the torrent of the last review, with the chosen files.
async fn add(
    State(app): App,
    headers: HeaderMap,
    Json(wanted): Json<Vec<usize>>,
) -> Result<Json<Value>, Refused> {
    let token = app.admin(&headers)?;
    let review = app
        .sessions
        .lock()
        .unwrap()
        .get_mut(&token)
        .and_then(|s| s.review.take())
        .ok_or_else(|| wrong("Choose the torrent again."))?;
    let download_dir = app.settings.read().unwrap().download_dir.clone();
    let (reply, answer) = oneshot::channel();
    let new = NewTorrent {
        download_dir,
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted,
        reuse_files: false,
        review,
    };
    app.link.send(Command::AddFor(Box::new(new), reply));
    match answer.await {
        Ok(Ok(name)) => Ok(Json(json!({ "name": name }))),
        Ok(Err(e)) => Err(wrong(e)),
        Err(_) => Err(wrong("Teal is offline.")),
    }
}

/// For the settings: where other devices find the panel.
pub fn addresses(web: &WebPanel) -> Vec<String> {
    let mut hosts = vec!["localhost".to_owned()];
    if web.network {
        let all = crate::adapters::all().into_values().flatten();
        hosts.extend(
            all.filter(|ip| matches!(ip, IpAddr::V4(ip) if ip.is_private()))
                .map(|ip| ip.to_string()),
        );
    }
    hosts
        .iter()
        .map(|h| format!("https://{h}:{}", web.port))
        .collect()
}

/// For the settings: adds a user, or changes the password and role of one.
pub fn set_user(web: &mut WebPanel, name: &str, password: &str, admin: bool) -> Result<()> {
    let user = User::new(name, password, admin)?;
    if web.users.len() >= 50 {
        bail!("There can be at most 50 users.");
    }
    match web.users.iter_mut().find(|u| u.name == user.name) {
        Some(old) => *old = user,
        None => web.users.push(user),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lets_in_only_who_is_allowed() {
        let mut web = WebPanel::default();
        let ip = |t: &str| t.parse().unwrap();
        for good in [
            "192.168.1.9",
            "127.0.0.1",
            "::1",
            "::ffff:10.0.0.4",
            "fe80::5",
        ] {
            assert!(web.lets_in(ip(good)), "{good}");
        }
        assert!(!web.lets_in(ip("8.8.8.8")) && !web.lets_in(ip("2001:db8::1")));
        web.block = "192.168.1.0/24".into();
        assert!(!web.lets_in(ip("192.168.1.9")) && web.lets_in(ip("192.168.2.9")));
        web.block = "nonsense".into();
        assert!(!web.lets_in(ip("192.168.2.9")) && web.check().is_err());
        (web.block, web.allow) = (String::new(), String::new());
        assert!(!web.lets_in(ip("127.0.0.1")));
    }

    #[test]
    fn makes_keeps_and_renews_the_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _, first) = certificate(dir.path()).unwrap();
        let (_, _, again) = certificate(dir.path()).unwrap();
        assert!(first == again && first.len() == 95);
        // One that ends in 20 days.
        let old = make_certificate(now() - (VALID_DAYS - 21) * DAY).unwrap();
        settings::save(&dir.path().join(CERTIFICATE), &old).unwrap();
        let old = tls(&old).unwrap().1;
        let (new, _, print) = certificate(dir.path()).unwrap();
        assert!(print != old && new.ends > now() + 390 * DAY);
        std::fs::write(dir.path().join(CERTIFICATE), "broken").unwrap();
        assert!(certificate(dir.path()).unwrap().2 != print);
    }

    #[test]
    fn needs_a_good_user() {
        assert!(User::new("sam", "short", true).is_err());
        assert!(User::new(" ", "long enough 1", true).is_err());
        let user = User::new("sam", "long enough 1", true).unwrap();
        assert!(right("long enough 1", &user.hash) && !right("long enough 2", &user.hash));
        assert!(user.hash.starts_with("$argon2id$") && !format!("{user:?}").contains("argon"));
        let web = WebPanel {
            on: true,
            ..Default::default()
        };
        assert!(web.check().is_err());
    }
}
