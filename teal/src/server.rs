//! The web panel: Teal in a browser. Off until the user turns it on.
//!
//! It speaks HTTPS unless the user turns that off. Addresses that are not allowed are turned
//! away before they can send anything, and nothing but the sign-in page works without signing in.

use crate::{
    activity::activity,
    blocks::{self, Blocks},
    engine::Link,
    folders,
    history::now,
    model::{
        Command, EXAMPLE_FOLDER, FileRow, Health, Lookup, NewTorrent, Priority, Snapshot,
        Status as TorrentStatus, Temp, Torrent, full_path,
    },
    safety::{self, Review},
    settings::{self, Settings},
    web::*,
};
use anyhow::{Context as _, Result, ensure};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path as Part, Query, Request, State},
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
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Notify, Semaphore, oneshot, watch},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

/// Browsers accept this name only over HTTPS, so nobody can set it from a plain page.
const COOKIE: &str = "__Host-teal";
const PLAIN_COOKIE: &str = "teal";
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

pub(crate) fn hash(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("The password could not be stored: {e}"))
}

pub(crate) fn right(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

struct Login {
    user: String,
    /// A new password ends the sessions that used the old one.
    hash: String,
    until: Instant,
    /// Torrents that were looked at, but not added yet.
    review: Option<Review>,
    /// A magnet link that is being looked up. Without this, the search stops.
    lookup: Option<watch::Receiver<Option<Lookup>>>,
}

struct Looking {
    what: Option<(String, Option<SocketAddr>)>,
    last: Instant,
}

struct Shared {
    settings: RwLock<Settings>,
    changed: Notify,
    status: Mutex<Status>,
    link: Link,
    snapshot: Arc<Mutex<Snapshot>>,
    blocks: Arc<Blocks>,
    /// Goes up when the settings change.
    version: AtomicU64,
    windowless: AtomicBool,
    /// Who looks at a torrent in a browser, and when they asked last.
    viewers: Mutex<HashMap<u64, Looking>>,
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
        blocks: Arc<Blocks>,
    ) -> Self {
        let server = Self {
            shared: Arc::new(Shared {
                settings: RwLock::new(settings.clone()),
                changed: Notify::new(),
                status: Mutex::default(),
                link,
                snapshot,
                blocks,
                version: AtomicU64::new(1),
                windowless: AtomicBool::new(false),
                viewers: Mutex::default(),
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
        self.shared.apply(settings);
        self.start_if_on();
    }

    /// Teal runs without a window, so nobody may turn the web panel off in a browser.
    pub fn windowless(&self) {
        self.shared.windowless.store(true, Ordering::Relaxed);
    }

    pub(crate) fn new_settings(&self, seen: &mut u64) -> Option<Settings> {
        let version = self.shared.version.load(Ordering::Relaxed);
        if std::mem::replace(seen, version) == version {
            return None;
        }
        Some(self.shared.settings.read().unwrap().clone())
    }

    pub(crate) fn host(&self) -> Host {
        self.shared.host()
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
        let (y, m, d) = crate::history::civil((time / DAY) as i64);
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

/// Of the certificate that browsers get. Makes one if there is none.
pub fn fingerprint(data: &Path) -> Result<String> {
    Ok(certificate(data)?.2)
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
    // Whoever saw a session over plain HTTP can't use it any longer.
    shared.sessions.lock().unwrap().clear();
    let (mut tls, mut fingerprint, mut ends) = (None, None, u64::MAX);
    if web.https {
        let (saved, config, print) = certificate(&shared.data)?;
        tls = Some(TlsAcceptor::from(Arc::new(config)));
        (fingerprint, ends) = (Some(print), saved.ends);
    }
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
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            _ = shared.changed.notified() => {
                let new = shared.settings.read().unwrap().web.clone();
                let main = |w: &WebPanel| (w.on, w.port, w.https, w.network);
                if main(&new) != main(web) {
                    return Ok(());
                }
                new.check()?;
            }
            _ = tick.tick() => {
                shared.forget_viewers();
                if ends < now().saturating_add(RENEW_DAYS * DAY) {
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
                    let Some(tls) = tls else {
                        return serve(stream, router).await;
                    };
                    let soon = Duration::from_secs(10);
                    let mut first = [0];
                    let look = tokio::time::timeout(soon, stream.peek(&mut first));
                    if !matches!(look.await, Ok(Ok(1))) {
                        return;
                    }
                    // Every HTTPS connection starts with this byte, and no HTTP one does.
                    if first[0] != 0x16 {
                        return serve(stream, Router::new().fallback(to_https)).await;
                    }
                    let shake = tokio::time::timeout(soon, tls.accept(stream));
                    if let Ok(Ok(stream)) = shake.await {
                        serve(stream, router).await;
                    }
                });
            }
        }
    }
}

async fn serve(stream: impl AsyncRead + AsyncWrite + Unpin, router: Router) {
    let serve = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(20))
        .max_buf_size(32 << 10)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router));
    // Nobody needs one connection for longer, and slow ones should not pile up.
    let _ = tokio::time::timeout(Duration::from_secs(600), serve).await;
}

/// Sends a browser that came with http:// to the same address with https://.
/// Not permanently: browsers would remember that after HTTPS is turned off.
async fn to_https(request: Request) -> Response {
    let host = request.headers().get(header::HOST);
    let host = host.and_then(|h| h.to_str().ok()).unwrap_or_default();
    let path = request.uri().path_and_query().map_or("/", |p| p.as_str());
    let good = |c: char| c.is_ascii_alphanumeric() || "-._:[]".contains(c);
    match HeaderValue::from_str(&format!("https://{host}{path}")) {
        Ok(to) if !host.is_empty() && host.chars().all(good) && path.starts_with('/') => (
            StatusCode::TEMPORARY_REDIRECT,
            [
                (header::LOCATION, to),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            ],
        )
            .into_response(),
        _ => StatusCode::BAD_REQUEST.into_response(),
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
        .route(
            "/teal.js",
            file(
                "text/javascript",
                include_bytes!(concat!(env!("TEAL_WEB"), "/teal.js")),
            ),
        )
        .route(
            "/teal.wasm",
            get(|| async {
                let program = include_bytes!(concat!(env!("TEAL_WEB"), "/teal.wasm.gz"));
                let kind = (header::CONTENT_TYPE, "application/wasm");
                (
                    [kind, (header::CONTENT_ENCODING, "gzip")],
                    program.as_slice(),
                )
            }),
        )
        .route("/api/full", get(full))
        .route("/api/command", post(command))
        .route("/api/folders", get(folders).post(create_folder))
        .route("/api/full-review", post(full_review))
        .route("/api/full-add", post(full_add))
        .route(
            "/api/blocklist",
            post(import_list).layer(DefaultBodyLimit::max(100 << 20)),
        )
        .route("/api/state", get(state))
        .route("/api/torrents/{id}/files", get(files).post(select))
        .route("/api/torrents/{id}/{action}", post(act))
        .route("/api/review", post(review))
        .route("/api/add", post(add))
        .layer(DefaultBodyLimit::max(safety::MAX_TORRENT_BYTES))
        .layer(middleware::from_fn_with_state(shared.clone(), guard))
        .with_state(shared)
}

/// Refuses requests that another website made, and tells the browser what it may do.
async fn guard(State(app): App, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let https = app.https();
    let own = |origin: &HeaderValue| {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        let origin = origin.to_str().ok().and_then(|o| o.split_once("://"));
        // Without HTTPS here, another program in front of Teal may still offer it.
        origin.is_some_and(|(kind, from)| (kind == "https" || !https) && Some(from) == host)
    };
    let from_us = headers.get(header::ORIGIN).is_none_or(own) && headers.contains_key("x-teal");
    let changes = request.method() != Method::GET;
    // Before anything that was sent is read, because it can be large.
    let allowed = match request.uri().path() {
        _ if changes && !from_us => {
            Err(Refused(StatusCode::FORBIDDEN, "Not from this page.".into()))
        }
        "/api/login" | "/api/logout" => Ok(()),
        path if !path.starts_with("/api/") => Ok(()),
        _ if changes => app.admin(headers).map(|_| ()),
        _ => app.who(headers).map(|_| ()),
    };
    let mut response = match allowed {
        Ok(()) => next.run(request).await,
        Err(refused) => refused.into_response(),
    };
    let policy = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; \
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

fn token(headers: &HeaderMap, https: bool) -> Option<[u8; 32]> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = cookies
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(name, _)| *name == cookie_name(https))?
        .1;
    // Only a digest is kept, so finding it takes no time that tells something.
    Some(Sha256::digest(value).into())
}

fn cookie_name(https: bool) -> &'static str {
    if https { COOKIE } else { PLAIN_COOKIE }
}

fn cookie(https: bool, secret: &str, seconds: u64) -> String {
    let name = cookie_name(https);
    let secure = if https { "; Secure" } else { "" };
    format!("{name}={secret}; Path=/{secure}; HttpOnly; SameSite=Strict; Max-Age={seconds}")
}

impl Shared {
    fn apply(&self, settings: &Settings) {
        *self.settings.write().unwrap() = settings.clone();
        self.version.fetch_add(1, Ordering::Relaxed);
        self.changed.notify_one();
    }

    fn host(&self) -> Host {
        Host {
            windows: cfg!(windows),
            windowless: self.windowless.load(Ordering::Relaxed),
            adapters: crate::adapters::all(),
        }
    }

    /// The torrent that this person looked at last. It stays until it is added, so that a
    /// mistake in the choices can be corrected.
    fn reviewed(&self, token: &[u8; 32]) -> Result<Review, Refused> {
        let sessions = self.sessions.lock().unwrap();
        let review = sessions.get(token).and_then(|s| s.review.clone());
        review.ok_or_else(|| wrong("Choose the torrent again."))
    }

    /// How far the magnet link of this person is.
    fn lookup(&self, token: &[u8; 32]) -> Option<Lookup> {
        let sessions = self.sessions.lock().unwrap();
        let lookup = sessions.get(token)?.lookup.as_ref()?;
        lookup.borrow().clone()
    }

    fn look(&self, viewer: u64, what: Option<(String, Option<SocketAddr>)>) {
        let mut viewers = self.viewers.lock().unwrap();
        if viewers.len() >= MOST_SESSIONS && !viewers.contains_key(&viewer) {
            return;
        }
        let last = Instant::now();
        let new = Looking {
            what: what.clone(),
            last,
        };
        let old = viewers.insert(viewer, new);
        if old.and_then(|o| o.what) != what {
            self.link.send(Command::Look(viewer, what));
        }
    }

    fn forget_viewers(&self) {
        self.viewers.lock().unwrap().retain(|viewer, v| {
            let here = v.last.elapsed() < Duration::from_secs(20);
            if !here && v.what.is_some() {
                self.link.send(Command::Look(*viewer, None));
            }
            here
        });
    }

    fn https(&self) -> bool {
        self.settings.read().unwrap().web.https
    }

    fn set(&self, status: Status) {
        *self.status.lock().unwrap() = status;
    }

    /// Who this is. Changes in the settings count at once.
    fn who(&self, headers: &HeaderMap) -> Result<([u8; 32], User), Refused> {
        let nobody = || Refused(StatusCode::UNAUTHORIZED, "Sign in first.".into());
        let token = token(headers, self.https()).ok_or_else(nobody)?;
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
            lookup: None,
        },
    );
    let cookie = cookie(app.https(), &secret, SESSION.as_secs());
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response())
}

async fn logout(State(app): App, headers: HeaderMap) -> Response {
    let https = app.https();
    if let Some(token) = token(&headers, https) {
        app.sessions.lock().unwrap().remove(&token);
    }
    let cookie = cookie(https, "", 0);
    ([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response()
}

async fn state(State(app): App, headers: HeaderMap) -> Result<Json<Value>, Refused> {
    let (token, user) = app.who(&headers)?;
    let lookup = app.lookup(&token).map(|l| {
        let verdict = l.verdict().map(|v| v.0.to_owned());
        [Some(l.peers_text()), l.trackers_text(), verdict]
    });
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
        "lookup": lookup,
        "session": [s.session.down, s.session.up],
        "torrents": torrents,
    })))
}

/// Everything that the full interface shows. The browser says what it already has.
async fn full(
    State(app): App,
    headers: HeaderMap,
    Query(ask): Query<Ask>,
) -> Result<Json<Answer>, Refused> {
    let (token, user) = app.who(&headers)?;
    let own = u64::from_le_bytes(token[..8].try_into().unwrap_or_default());
    let viewer = own ^ ask.tab;
    let torrent = ask.torrent.clone().filter(|_| ask.peers);
    app.look(viewer, torrent.map(|t| (t, ask.peer)));

    let mut answer = Answer {
        user: user.name,
        admin: user.admin,
        ..Default::default()
    };
    {
        let mut s = app.snapshot.lock().unwrap();
        let views = std::mem::take(&mut s.views);
        let mut copy = s.clone();
        s.views = views;
        answer.problems = std::mem::take(&mut copy.problems).into();
        // In a new tab, old mistakes would only confuse.
        let seen = ask.problem.unwrap_or(u64::MAX);
        let newest = answer.problems.last().cloned();
        answer.problems.retain(|(n, _)| *n > seen);
        if ask.problem.is_none() {
            answer
                .problems
                .extend(newest.map(|(n, _)| (n, String::new())));
        }
        (copy.watched, copy.peers) = (None, Default::default());
        (copy.me, copy.peer_files) = (Default::default(), None);
        if let Some(view) = s.views.get(&viewer) {
            copy.watched = Some(view.torrent.clone());
            copy.peers = view.peers.clone();
            (copy.me, copy.peer_files) = (view.me.clone(), view.peer_files.clone());
        }
        copy.lookup = None;
        answer.snapshot = copy;
    }
    answer.snapshot.lookup = app.lookup(&token);
    for t in &mut answer.snapshot.torrents {
        if ask.torrent.as_ref() == Some(&t.id) {
            answer.files_mark = mark(&t.files);
            if answer.files_mark == ask.files {
                t.files = Default::default();
            }
        } else {
            (t.files, t.file_have) = Default::default();
            t.history = Default::default();
        }
        if !user.admin {
            // Folders of this computer, and personal keys for trackers.
            (t.folder, t.later, t.temp_choice) = Default::default();
            t.error = t.error.take().map(|_| "Stopped by an error".into());
            if let Some(moving) = &mut t.moving {
                moving.to = "another folder".into();
            }
            for tracker in &mut t.trackers {
                tracker.address = tracker.name.clone();
            }
        }
    }
    if !user.admin {
        answer.problems.clear();
        if let Health::Failed(why) = &mut answer.snapshot.health {
            *why = "An admin has to look at it.".into();
        }
    }
    let version = app.version.load(Ordering::Relaxed);
    if ask.settings != Some(version) {
        let settings = app.settings.read().unwrap();
        answer.settings = Some(if user.admin {
            (version, settings.without_secrets(), app.host())
        } else {
            (version, settings.for_viewer(), Host::default())
        });
    }
    let version = app.blocks.version();
    if ask.blocks != Some(version) {
        let b = &app.blocks;
        let mut view = BlocksView {
            version,
            count: b.count(),
            ..Default::default()
        };
        if user.admin {
            (view.rules, view.lists, view.problem) = (b.rules(), b.lists(), b.problem());
        }
        answer.blocks = Some(view);
    }
    if user.admin {
        answer.status = app.status.lock().unwrap().clone();
    }
    Ok(Json(answer))
}

/// The same for the same files, so that long lists are sent only once.
fn mark(files: &[FileRow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for f in files {
        (&f.path, f.len, f.wanted, f.priority as u8, f.padding).hash(&mut hasher);
    }
    // Browsers can't handle larger numbers.
    hasher.finish() >> 12 | 1
}

/// What only the full interface can do, besides all of the simple page.
#[derive(Deserialize)]
enum Sent {
    Command(Command),
    Blocks(BlockChange),
}

async fn command(
    State(app): App,
    headers: HeaderMap,
    Json(sent): Json<Sent>,
) -> Result<Json<Value>, Refused> {
    let token = app.admin(&headers)?;
    let text = |e: anyhow::Error| wrong(safety::clean(&format!("{e:#}")));
    match sent {
        Sent::Command(Command::Apply(new)) => {
            // Passwords take a moment, and saving too.
            let app = app.clone();
            let work = move || -> Result<()> {
                let old = app.settings.read().unwrap().clone();
                let mut new = old.changed_to(*new)?;
                if app.windowless.load(Ordering::Relaxed) {
                    ensure!(
                        new.web.on,
                        "The web panel has to stay on, because Teal has no window here."
                    );
                    new.close_to_tray = old.close_to_tray;
                }
                settings::save(&app.data.join("settings.json"), &new)?;
                app.apply(&new);
                app.link.send(Command::Apply(Box::new(new)));
                Ok(())
            };
            let done = tokio::task::spawn_blocking(work).await;
            done.map_err(|_| wrong("The settings were not saved."))?
                .map_err(text)?;
        }
        Sent::Command(Command::SetTemp(_, Temp::At(folder))) if !full_path(&folder) => {
            return Err(wrong(format!(
                "Choose a full folder path, such as {EXAMPLE_FOLDER}."
            )));
        }
        // Only the user's own search, not the one in the window.
        Sent::Command(Command::CancelReview) => {
            if let Some(session) = app.sessions.lock().unwrap().get_mut(&token) {
                session.lookup = None;
            }
        }
        Sent::Command(command) => app.link.send(command),
        Sent::Blocks(change) => match change {
            BlockChange::Add(rule) => app.blocks.add(rule),
            BlockChange::Remove(range) => app.blocks.remove(range),
            BlockChange::TurnList(file, on) => app.blocks.turn_list(&file, on),
            BlockChange::RemoveList(file) => app.blocks.remove_list(&file),
        }
        .map_err(text)?,
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Place {
    path: String,
    #[serde(default)]
    nearest: bool,
}

/// Drives can be slow to answer, so this must not hold up the others.
async fn on_disk(
    work: impl FnOnce() -> Result<Folders> + Send + 'static,
) -> Result<Json<Folders>, Refused> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(found)) => Ok(Json(found)),
        Ok(Err(e)) => Err(wrong(safety::clean(&format!("{e:#}")))),
        Err(_) => Err(wrong("The folder could not be opened.")),
    }
}

async fn folders(
    State(app): App,
    headers: HeaderMap,
    Query(place): Query<Place>,
) -> Result<Json<Folders>, Refused> {
    app.admin(&headers)?;
    on_disk(move || folders::list(&place.path, place.nearest)).await
}

#[derive(Deserialize)]
struct NewFolder {
    path: String,
    name: String,
}

async fn create_folder(
    State(app): App,
    headers: HeaderMap,
    Json(new): Json<NewFolder>,
) -> Result<Json<Folders>, Refused> {
    app.admin(&headers)?;
    on_disk(move || folders::create(&new.path, &new.name)).await
}

#[derive(Deserialize)]
struct ListName {
    name: String,
}

async fn import_list(
    State(app): App,
    headers: HeaderMap,
    Query(ListName { name }): Query<ListName>,
    body: Bytes,
) -> Result<Json<Value>, Refused> {
    app.admin(&headers)?;
    let work = move || -> Result<usize> {
        // The name is only shown, but the import takes it from a file.
        safety::check_name(&name)?;
        let folder = app.data.join("import");
        std::fs::create_dir_all(&folder)?;
        let file = folder.join(&name);
        let done = std::fs::write(&file, &body)
            .map_err(anyhow::Error::from)
            .and_then(|()| app.blocks.import(&file));
        let _ = std::fs::remove_dir_all(&folder);
        done
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(count)) => Ok(Json(json!({ "ranges": count }))),
        Ok(Err(e)) => Err(wrong(safety::clean(&format!("{e:#}")))),
        Err(_) => Err(wrong("The list was not imported.")),
    }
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
async fn look_at(app: &Shared, headers: &HeaderMap, body: Bytes) -> Result<Review, Refused> {
    let token = app.admin(headers)?;
    let found = if body.starts_with(b"magnet:") {
        let link = String::from_utf8_lossy(&body).trim().to_owned();
        let (reply, answer) = oneshot::channel();
        let (news, lookup) = watch::channel(None);
        if let Some(session) = app.sessions.lock().unwrap().get_mut(&token) {
            session.lookup = Some(lookup);
        }
        app.link.send(Command::ReviewFor(link, news, reply));
        answer
            .await
            .unwrap_or_else(|_| Err("Teal is offline.".into()))
    } else {
        safety::review_torrent(&body, &[]).map_err(|e| format!("{e:#}"))
    };
    let found = found.map_err(wrong)?;
    if let Some(session) = app.sessions.lock().unwrap().get_mut(&token) {
        session.review = Some(found.clone());
    }
    Ok(found)
}

async fn full_review(
    State(app): App,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Review>, Refused> {
    look_at(&app, &headers, body).await.map(Json)
}

async fn review(State(app): App, headers: HeaderMap, body: Bytes) -> Result<Json<Value>, Refused> {
    let found = look_at(&app, &headers, body).await?;
    let files = found.files.iter().enumerate().filter(|(_, f)| !f.padding);
    let files: Vec<Value> = files
        .map(|(i, f)| json!({ "id": i, "path": f.path, "size": f.len, "risk": f.risk }))
        .collect();
    Ok(Json(
        json!({ "name": found.name, "size": found.total, "files": files }),
    ))
}

/// Adds the torrent of the last review, with the chosen files.
async fn add(
    State(app): App,
    headers: HeaderMap,
    Json(wanted): Json<Vec<usize>>,
) -> Result<Json<Value>, Refused> {
    let token = app.admin(&headers)?;
    let review = app.reviewed(&token)?;
    let download_dir = app.settings.read().unwrap().download_dir.clone();
    let new = NewTorrent {
        download_dir,
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted,
        reuse_files: false,
        review,
    };
    add_now(&app, &token, new).await
}

async fn full_add(
    State(app): App,
    headers: HeaderMap,
    Json(chosen): Json<Chosen>,
) -> Result<Json<Value>, Refused> {
    let token = app.admin(&headers)?;
    if !full_path(&chosen.download_dir) {
        return Err(wrong(format!(
            "Choose a full folder path, such as {EXAMPLE_FOLDER}."
        )));
    }
    // What the torrent contains comes from Teal's own check, not from the browser.
    let new = NewTorrent {
        review: app.reviewed(&token)?,
        download_dir: chosen.download_dir,
        folder: chosen.folder,
        paths: chosen.paths,
        wanted: chosen.wanted,
        reuse_files: chosen.reuse_files,
    };
    add_now(&app, &token, new).await
}

async fn add_now(app: &Shared, token: &[u8; 32], new: NewTorrent) -> Result<Json<Value>, Refused> {
    let (reply, answer) = oneshot::channel();
    app.link.send(Command::AddFor(Box::new(new), reply));
    match answer.await {
        Ok(Ok(name)) => {
            if let Some(session) = app.sessions.lock().unwrap().get_mut(token) {
                session.review = None;
            }
            Ok(Json(json!({ "name": name })))
        }
        Ok(Err(e)) => Err(wrong(e)),
        Err(_) => Err(wrong("Teal is offline.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
