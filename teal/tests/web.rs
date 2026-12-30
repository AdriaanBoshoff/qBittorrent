//! The web panel over HTTPS, on this PC only.

use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{Value, json};
use std::{
    net::{Ipv4Addr, TcpListener},
    path::Path,
    time::{Duration, Instant},
};
use teal::{
    engine::{Command, Engine, Health},
    settings::Settings,
    web::{Status, WebPanel, set_user},
};

const PASSWORD: &str = "correct horse 1";

struct Panel {
    engine: Engine,
    settings: Settings,
    client: Client,
    base: String,
}

fn settings(dir: &Path) -> Settings {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut web = WebPanel {
        on: true,
        port: port.local_addr().unwrap().port(),
        ..Default::default()
    };
    set_user(&mut web, "sam", PASSWORD, true).unwrap();
    set_user(&mut web, "guest", PASSWORD, false).unwrap();
    Settings {
        download_dir: dir.join("downloads"),
        discovery: false,
        local_discovery: false,
        web,
        ..Default::default()
    }
}

async fn until(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(20), "waiting: {what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

impl Panel {
    async fn start(dir: &Path) -> Self {
        Self::start_with(dir, settings(dir)).await
    }

    async fn start_with(dir: &Path, settings: Settings) -> Self {
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let engine = Engine::start(data, settings.clone(), || {}).unwrap();
        until("start", || {
            engine.snapshot().health == Health::Running
                && matches!(engine.web.status(), Status::Running { .. })
        })
        .await;
        Self {
            base: format!("https://127.0.0.1:{}", settings.web.port),
            client: Client::builder()
                .tls_danger_accept_invalid_certs(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(0)
                .build()
                .unwrap(),
            engine,
            settings,
        }
    }

    async fn send(&self, path: &str, cookie: &str, body: Option<Vec<u8>>) -> Response {
        let method = if body.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        self.client
            .request(method, format!("{}{path}", self.base))
            .header("x-teal", "1")
            .header("content-type", "application/json")
            .header("cookie", cookie)
            .body(body.unwrap_or_default())
            .send()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, cookie: &str, body: Value) -> Response {
        self.send(path, cookie, Some(body.to_string().into_bytes()))
            .await
    }

    async fn sign_in(&self, name: &str, password: &str) -> Result<String, StatusCode> {
        let body = json!({ "name": name, "password": password });
        let answer = self.post("/api/login", "", body).await;
        if answer.status() != StatusCode::OK {
            return Err(answer.status());
        }
        let cookie = answer.headers()["set-cookie"].to_str().unwrap().to_owned();
        for part in ["__Host-teal=", "Secure", "HttpOnly", "SameSite=Strict"] {
            assert!(cookie.contains(part), "{cookie}");
        }
        Ok(cookie.split(';').next().unwrap().to_owned())
    }

    async fn torrents(&self, cookie: &str) -> Vec<Value> {
        let state: Value = self
            .send("/api/state", cookie, None)
            .await
            .json()
            .await
            .unwrap();
        state["torrents"].as_array().unwrap().clone()
    }

    fn apply(&mut self, change: impl FnOnce(&mut WebPanel)) {
        change(&mut self.settings.web);
        self.engine
            .send(Command::Apply(Box::new(self.settings.clone())));
    }
}

async fn torrent(dir: &Path) -> Vec<u8> {
    std::fs::create_dir_all(dir.join("Holiday")).unwrap();
    std::fs::write(dir.join("Holiday/beach.txt"), vec![1; 40_000]).unwrap();
    std::fs::write(
        dir.join("Holiday/<b>.txt".replace(['<', '>'], "_")),
        vec![2; 40_000],
    )
    .unwrap();
    librqbit::create_torrent(
        &dir.join("Holiday"),
        Default::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await
    .unwrap()
    .as_bytes()
    .unwrap()
    .to_vec()
}

#[tokio::test(flavor = "multi_thread")]
async fn adds_and_controls_a_torrent() {
    let dir = tempfile::tempdir().unwrap();
    let panel = Panel::start(dir.path()).await;
    let sam = panel.sign_in("sam", PASSWORD).await.unwrap();
    let guest = panel.sign_in("guest", PASSWORD).await.unwrap();
    let file = torrent(dir.path()).await;

    let refused = panel.send("/api/review", &guest, Some(file.clone())).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let nonsense = panel
        .send("/api/review", &sam, Some(b"hello".to_vec()))
        .await;
    assert_eq!(nonsense.status(), StatusCode::BAD_REQUEST);
    let found = panel.send("/api/review", &sam, Some(file)).await;
    let found: Value = found.json().await.unwrap();
    assert_eq!(
        (
            found["name"].as_str(),
            found["files"].as_array().unwrap().len()
        ),
        (Some("Holiday"), 2)
    );
    assert!(panel.torrents(&sam).await.is_empty());
    let added = panel.post("/api/add", &sam, json!([0])).await;
    assert_eq!(
        added.status(),
        StatusCode::OK,
        "{}",
        added.text().await.unwrap()
    );
    // One review can be used once.
    assert_eq!(
        panel.post("/api/add", &sam, json!([0])).await.status(),
        StatusCode::BAD_REQUEST
    );

    until("torrent", || !panel.engine.snapshot().torrents.is_empty()).await;
    let list = panel.torrents(&guest).await;
    let id = list[0]["id"].as_str().unwrap().to_owned();
    let files = panel
        .send(&format!("/api/torrents/{id}/files"), &guest, None)
        .await;
    let files: Vec<Value> = files.json().await.unwrap();
    assert!(files[0]["wanted"] == true && files[1]["wanted"] == false);
    let select = json!({ "files": [1], "on": true });
    let path = format!("/api/torrents/{id}/files");
    assert_eq!(
        panel.post(&path, &guest, select.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        panel.post(&path, &sam, select).await.status(),
        StatusCode::OK
    );
    until("file", || {
        panel.engine.snapshot().torrents[0].files[1].wanted
    })
    .await;

    for (action, who, status) in [
        ("pause", &guest, StatusCode::FORBIDDEN),
        ("delete", &guest, StatusCode::FORBIDDEN),
        ("explode", &sam, StatusCode::BAD_REQUEST),
        ("pause", &sam, StatusCode::OK),
    ] {
        let answer = panel
            .post(&format!("/api/torrents/{id}/{action}"), who, json!({}))
            .await;
        assert_eq!(answer.status(), status, "{action}");
    }
    until("pause", || {
        panel.engine.snapshot().torrents[0].status == teal::engine::Status::Paused
    })
    .await;
    panel
        .post(&format!("/api/torrents/{id}/remove"), &sam, json!({}))
        .await;
    until("removal", || panel.engine.snapshot().torrents.is_empty()).await;
    let gone = panel
        .post(&format!("/api/torrents/{id}/pause"), &sam, json!({}))
        .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

/// The full interface in a browser uses these.
#[tokio::test(flavor = "multi_thread")]
async fn gives_a_browser_the_full_interface() {
    let dir = tempfile::tempdir().unwrap();
    // A peer that takes connections but never says anything.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut settings = settings(dir.path());
    settings.first_peers = vec![silent.local_addr().unwrap()];
    let panel = Panel::start_with(dir.path(), settings).await;
    let sam = panel.sign_in("sam", PASSWORD).await.unwrap();
    let guest = panel.sign_in("guest", PASSWORD).await.unwrap();
    let full = async |who: &str, query: &str| -> Value {
        let path = format!("/api/full?tab=1&peers=true&files=0&{query}");
        let answer = panel.send(&path, who, None).await;
        assert_eq!(answer.status(), StatusCode::OK);
        answer.json().await.unwrap()
    };

    // Adding, with a new name for a file.
    let file = torrent(dir.path()).await;
    let review = panel.send("/api/full-review", &sam, Some(file)).await;
    let review: Value = review.json().await.unwrap();
    assert_eq!(review["files"].as_array().unwrap().len(), 2);
    let chosen = |folder: &Path, first: &str| {
        json!({
            "download_dir": folder, "folder": "Trip", "wanted": [0, 1], "reuse_files": false,
            "paths": [first, "b.txt"],
        })
    };
    let downloads = dir.path().join("elsewhere");
    for (folder, name) in [(Path::new("short"), "a.txt"), (&downloads, "../a.txt")] {
        let answer = panel
            .post("/api/full-add", &sam, chosen(folder, name))
            .await;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{name}");
    }
    let good = chosen(&downloads, "a.txt");
    let refused = panel.post("/api/full-add", &guest, good.clone()).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let answer = panel.post("/api/full-add", &sam, good).await;
    assert_eq!(answer.status(), StatusCode::OK);
    until("torrent", || !panel.engine.snapshot().torrents.is_empty()).await;

    // The browser asks to remember the folder. Torrents keep going meanwhile.
    let mut new = full(&sam, "").await["settings"][1].clone();
    assert_eq!(new["remember_folder"], false);
    new["remember_folder"] = json!(true);
    new["last_folder"] = json!("short");
    let apply = |new: &Value| json!({ "Command": { "Apply": new } });
    let refused = panel.post("/api/command", &sam, apply(&new)).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    new["last_folder"] = json!(downloads);
    let answer = panel.post("/api/command", &sam, apply(&new)).await;
    assert_eq!(answer.status(), StatusCode::OK);
    for _ in 0..100 {
        let health = panel.engine.snapshot().health;
        assert!(matches!(health, Health::Running), "Teal started again");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        full(&sam, "").await["settings"][1]["last_folder"],
        json!(downloads)
    );
    assert!(full(&guest, "").await["settings"][1]["last_folder"].is_null());

    // A magnet link that nobody answers. Only the one who asked sees how it goes.
    let link = format!("magnet:?xt=urn:btih:{}", "ab".repeat(20));
    let search = panel.send("/api/full-review", &sam, Some(link.into_bytes()));
    let watch = async {
        loop {
            let seen = full(&sam, "").await["snapshot"]["lookup"].clone();
            if seen["found"] == 1 {
                assert_eq!(seen["answered"], 0);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(full(&guest, "").await["snapshot"]["lookup"].is_null());
        assert!(panel.engine.snapshot().lookup.is_none());
        let state: Value = panel
            .send("/api/state", &sam, None)
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(state["lookup"][0], "1 peer, none answered yet");
        let stop = json!({ "Command": "CancelReview" });
        assert_eq!(
            panel.post("/api/command", &sam, stop).await.status(),
            StatusCode::OK
        );
        assert!(full(&sam, "").await["snapshot"]["lookup"].is_null());
    };
    let both = async { tokio::join!(search, watch) };
    let (stopped, ()) = tokio::time::timeout(Duration::from_secs(8), both)
        .await
        .unwrap();
    assert_eq!(stopped.status(), StatusCode::BAD_REQUEST);

    // Everything for the selected torrent, and the files only once.
    let id = panel.engine.snapshot().torrents[0].id.clone();
    let all = full(&sam, &format!("torrent={id}")).await;
    let shown = &all["snapshot"]["torrents"][0];
    assert_eq!(shown["files"][0]["path"], "a.txt");
    assert!(shown["folder"].as_str().unwrap().contains("elsewhere"));
    let again = format!("torrent={id}&files={}", all["files_mark"]);
    let path = format!("/api/full?tab=1&peers=true&{again}");
    let again: Value = panel.send(&path, &sam, None).await.json().await.unwrap();
    assert_eq!(again["snapshot"]["torrents"][0]["files"], json!([]));
    let mut watched = Value::Null;
    for _ in 0..100 {
        watched = full(&sam, &format!("torrent={id}")).await["snapshot"]["watched"].clone();
        if !watched.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(watched, json!(id));

    // Nobody gets a secret, and somebody who may only look gets no folders either.
    let hash = &panel.settings.web.users[0].hash;
    let folder = dir.path().file_name().unwrap().to_str().unwrap();
    let (admin, viewer) = (
        full(&sam, "").await.to_string(),
        full(&guest, &format!("torrent={id}")).await.to_string(),
    );
    assert!(!admin.contains(hash.as_str()) && admin.contains(folder));
    assert!(
        !viewer.contains(hash.as_str()) && !viewer.contains(folder),
        "{viewer}"
    );

    // Commands and settings. The other user keeps the password that nobody sent.
    let mut new = all["settings"][1].clone();
    new["web"]["users"][0]["password"] = json!("a new password");
    let apply = json!({ "Command": { "Apply": new } });
    let refused = panel.post("/api/command", &guest, apply.clone()).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let answer = panel.post("/api/command", &sam, apply).await;
    assert_eq!(
        answer.status(),
        StatusCode::OK,
        "{}",
        answer.text().await.unwrap()
    );
    assert!(panel.sign_in("sam", "a new password").await.is_ok());
    assert!(panel.sign_in("guest", PASSWORD).await.is_ok());
    let sam = panel.sign_in("sam", "a new password").await.unwrap();
    let mut seen = 1;
    assert!(panel.engine.new_settings(&mut seen).is_some());
    let pause = json!({ "Command": { "Pause": id } });
    assert_eq!(
        panel.post("/api/command", &sam, pause).await.status(),
        StatusCode::OK
    );
    until("pause", || {
        panel.engine.snapshot().torrents[0].status == teal::engine::Status::Paused
    })
    .await;

    // Folders of this computer, only for admins.
    let place = |path: &Path| {
        let query = [("path", path.to_str().unwrap()), ("nearest", "true")];
        let url = reqwest::Url::parse_with_params("http://x/api/folders", query).unwrap();
        format!("/api/folders?{}", url.query().unwrap())
    };
    let refused = panel.send(&place(dir.path()), &guest, None).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let found = panel
        .send(&place(&downloads.join("later")), &sam, None)
        .await;
    let found: Value = found.json().await.unwrap();
    assert_eq!(found["path"], json!(downloads));
    assert_eq!(found["folders"][0]["name"], "Trip");
    let new = json!({ "path": downloads, "name": "Films" });
    for (who, status) in [
        (&guest, StatusCode::FORBIDDEN),
        (&sam, StatusCode::OK),
        (&sam, StatusCode::BAD_REQUEST),
    ] {
        let answer = panel.post("/api/folders", who, new.clone()).await;
        assert_eq!(answer.status(), status);
    }
    assert!(downloads.join("Films").is_dir());

    // A block list from the user's own device. Its name can't lead anywhere.
    let list = b"Somebody:192.0.2.1-192.0.2.9\n".to_vec();
    for (name, who, status) in [
        ("..%2Fsettings.json", &sam, StatusCode::BAD_REQUEST),
        ("mine.p2p", &guest, StatusCode::FORBIDDEN),
        ("mine.p2p", &sam, StatusCode::OK),
    ] {
        let path = format!("/api/blocklist?name={name}");
        let answer = panel.send(&path, who, Some(list.clone())).await;
        assert_eq!(answer.status(), status, "{name}");
    }
    let lists = full(&sam, "").await["blocks"]["lists"].clone();
    assert_eq!(lists[0]["name"], "mine.p2p");
    assert!(!dir.path().join("data/import").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_strangers_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut panel = Panel::start(dir.path()).await;

    // Nothing without signing in, and safe headers on the page.
    let page = panel.send("/", "", None).await;
    assert!(
        page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("default-src 'none'")
    );
    assert!(page.text().await.unwrap().contains("<title>Teal</title>"));
    for cookie in ["", "__Host-teal=", "__Host-teal=0000"] {
        let answer = panel.send("/api/state", cookie, None).await;
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    }
    let answer = panel.send("/api/full?tab=1", "", None).await;
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    for path in [
        "/api/review",
        "/api/add",
        "/api/torrents/1/delete",
        "/api/command",
        "/api/folders",
        "/api/full-review",
        "/api/full-add",
        "/api/blocklist?name=a",
    ] {
        let status = panel.post(path, "", json!([])).await.status();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // Plain HTTP leads to HTTPS and shows nothing else.
    let plain = panel.base.replace("https", "http");
    let answer = panel
        .client
        .get(format!("{plain}/api/state?a=b"))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        answer.headers()["location"],
        format!("{}/api/state?a=b", panel.base).as_str()
    );
    assert!(answer.text().await.unwrap().is_empty());
    let odd = panel
        .client
        .get(&plain)
        .header("host", "evil.example/x?")
        .send()
        .await
        .unwrap();
    assert_eq!(odd.status(), StatusCode::BAD_REQUEST);

    // Another website can't use the session.
    let sam = panel.sign_in("sam", PASSWORD).await.unwrap();
    for (name, value) in [("x-other", "1"), ("origin", "https://evil.example")] {
        let mut request = panel.client.post(format!("{}/api/logout", panel.base));
        if name == "origin" {
            request = request.header("x-teal", "1");
        }
        let answer = request
            .header(name, value)
            .header("cookie", &sam)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(
        panel.send("/api/state", &sam, None).await.status(),
        StatusCode::OK
    );

    // Signing out and a new password both end the session.
    panel.post("/api/logout", &sam, json!({})).await;
    assert_eq!(
        panel.send("/api/state", &sam, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let sam = panel.sign_in("sam", PASSWORD).await.unwrap();
    panel.apply(|web| set_user(web, "sam", "another password", true).unwrap());
    assert_eq!(
        panel.send("/api/state", &sam, None).await.status(),
        StatusCode::UNAUTHORIZED
    );

    // Five wrong passwords, also at the same time, and even the right one has to wait.
    let tries = (0..8).map(|_| panel.sign_in("sam", PASSWORD));
    let mut slow = 0;
    for answer in futures(tries.collect()).await {
        match answer {
            Err(StatusCode::UNAUTHORIZED) => {}
            Err(StatusCode::TOO_MANY_REQUESTS) => slow += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(slow, 3);
    let right = panel.sign_in("sam", "another password").await;
    assert_eq!(right, Err(StatusCode::TOO_MANY_REQUESTS));

    // A blocked address gets no answer at all, and off means off.
    panel.apply(|web| web.block = "127.0.0.0/8".into());
    assert!(panel.client.get(&panel.base).send().await.is_err());
    panel.apply(|web| (web.on, web.block) = (false, String::new()));
    until("off", || panel.engine.web.status() == Status::Off).await;
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, panel.settings.web.port)).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn works_without_https_when_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let mut panel = Panel::start(dir.path()).await;
    let old = panel.sign_in("sam", PASSWORD).await.unwrap();
    panel.apply(|web| web.https = false);
    let plain = |s: &Status| {
        matches!(
            s,
            Status::Running {
                fingerprint: None,
                ..
            }
        )
    };
    until("http", || plain(&panel.engine.web.status())).await;
    panel.base = panel.base.replace("https", "http");

    let body = json!({ "name": "sam", "password": PASSWORD });
    let answer = panel.post("/api/login", "", body).await;
    let cookie = answer.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(
        cookie.starts_with("teal=") && !cookie.contains("Secure") && cookie.contains("HttpOnly")
    );
    let sam = cookie.split(';').next().unwrap().to_owned();
    assert_eq!(
        panel.send("/api/state", &sam, None).await.status(),
        StatusCode::OK
    );
    let old = old.replace("__Host-teal", "teal");
    assert_eq!(
        panel.send("/api/state", &old, None).await.status(),
        StatusCode::UNAUTHORIZED
    );

    // What was sent without HTTPS is worth nothing after it is back.
    panel.apply(|web| web.https = true);
    until("https", || {
        let status = panel.engine.web.status();
        matches!(status, Status::Running { .. }) && !plain(&status)
    })
    .await;
    panel.base = panel.base.replace("http", "https");
    let sam = sam.replace("teal=", "__Host-teal=");
    assert_eq!(
        panel.send("/api/state", &sam, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

async fn futures<F: Future>(all: Vec<F>) -> Vec<F::Output> {
    let mut all: Vec<_> = all.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = all.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (f, out) in all.iter_mut().zip(&mut done) {
            if out.is_none()
                && let std::task::Poll::Ready(v) = f.as_mut().poll(cx)
            {
                *out = Some(v);
            }
        }
        match done.iter().all(Option::is_some) {
            true => std::task::Poll::Ready(()),
            false => std::task::Poll::Pending,
        }
    })
    .await;
    done.into_iter().flatten().collect()
}
