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
        let settings = settings(dir);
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
    for path in ["/api/review", "/api/add", "/api/torrents/1/delete"] {
        let status = panel.post(path, "", json!([])).await.status();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let plain = panel.base.replace("https", "http");
    assert!(panel.client.get(plain).send().await.is_err());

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
