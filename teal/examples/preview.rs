//! Saves a picture of every screen, filled with sample torrents. It uses no network.
//! Run with: cargo run --example preview -- <folder>

use eframe::{
    egui::{self, ViewportCommand},
    egui_wgpu::{RenderState, Renderer, ScreenDescriptor},
    wgpu::{self, TextureFormat},
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use teal::{
    blocks::{Blocks, Rule, parse},
    engine::{
        FileRow, Health, Me, Moving, Peer, Snapshot, Status, Torrent, Tracker, TrackerState, Usage,
    },
    geo::{Details, GeoState, Network},
    history::{History, Period},
    model::Lookup,
    safety::{Review, ReviewFile, risk},
    settings::Settings,
    storage::Priority,
    ui::{
        App, Dialog, FirewallDialog, Page, Tab,
        add::{AddDialog, Draft},
        blocked::BanDialog,
        peer_files::PeerFiles,
        player::{Playback, Volume},
        theme,
    },
};
use teal_player::{Frame, State, Track, View};

fn torrent(
    name: &str,
    gb: f64,
    have: f64,
    status: Status,
    down: f64,
    up: f64,
    ratio: f64,
) -> Torrent {
    let size = (gb * 1e9) as u64;
    let mut history = History::default();
    for i in 0..86_400u64 {
        // Teal was closed for four hours, and once for a minute.
        if (30_000..44_400).contains(&i) || (86_150..86_210).contains(&i) {
            continue;
        }
        let x = i as f64 % 300.0;
        let value = down
            * 1e6
            * (0.35 + x / 460.0 + 0.09 * (x / 9.0).sin() + 0.05 * (x / 3.7).cos()).min(1.0);
        history.add(1_800_000_000 + i, value as u64);
    }
    let file = |path: &str, share: f64, wanted| FileRow {
        path: path.into(),
        len: (size as f64 * share) as u64,
        wanted,
        priority: Default::default(),
        padding: false,
    };
    let files = vec![
        file(&format!("{name}.mkv"), 0.97, true),
        file("Extras\\Wallpapers\\Night.mp4", 0.002, true),
        file("Extras\\Wallpapers\\Day.png", 0.002, false),
        file("Extras\\SHA256SUMS", 0.0, true),
        file("Extras\\setup.exe", 0.03, false),
    ];
    Torrent {
        id: name.into(),
        name: name.into(),
        status,
        error: None,
        size,
        have: (size as f64 * have) as u64,
        down: (down * 1e6) as u64,
        up: (up * 1e6) as u64,
        uploaded: (size as f64 * ratio) as u64,
        peers: 48,
        seeders: 31,
        ratio_rule: Default::default(),
        ratio_limit: None,
        found: 212,
        connecting: 3,
        trackers: trackers(),
        private: false,
        folder: PathBuf::from("C:\\Users\\me\\Downloads\\Torrents"),
        later: None,
        own_folder: Some(name.into()),
        temp_choice: Default::default(),
        priority: Default::default(),
        settled: false,
        moving: None,
        file_have: files.iter().map(|f| (f.len as f64 * have) as u64).collect(),
        files: Arc::new(files),
        history: Arc::new(history),
    }
}

fn blocks(out: &std::path::Path) -> Arc<Blocks> {
    let folder = out.join("data");
    std::fs::create_dir_all(&folder).unwrap();
    let blocks = Blocks::open(&folder);
    let ban = |ip: &str, reason: &str, until: Option<u64>| {
        blocks
            .add(Rule::new(parse(ip).unwrap(), reason, until))
            .unwrap();
    };
    ban("198.51.100.0/24", "", None);
    ban("2001:db8:4f1:22::/64", "Sends broken data", None);
    ban(
        "203.0.113.24",
        "Only takes, never gives",
        Some(teal::history::now() + 80_000),
    );
    let list = out.join("level1.txt");
    std::fs::write(&list, "a:192.0.2.0-192.0.2.9\nb:192.0.2.20-192.0.2.29\n").unwrap();
    blocks.import(&list).unwrap();
    Arc::new(blocks)
}

fn trackers() -> Vec<Tracker> {
    let now = teal::history::now();
    let row = |name: &str, state, numbers: Option<(u32, u32, u32)>, next| Tracker {
        name: name.into(),
        address: name.into(),
        secret: name.ends_with('…'),
        state,
        peers: numbers.map(|n| n.0),
        seeders: numbers.map(|n| n.1),
        leechers: numbers.map(|n| n.2),
        last: Some(now),
        next: Some(now + next),
    };
    let failed = TrackerState::Failed("the server answered with error 503".into());
    vec![
        row(
            "https://torrent.example.com",
            TrackerState::Working,
            Some((50, 812, 34)),
            1740,
        ),
        row(
            "udp://tracker.example.org:1337",
            TrackerState::Asking,
            None,
            0,
        ),
        row("https://private.example.net/…", failed, None, 38),
    ]
}

/// The addresses come from ranges that are reserved for examples.
fn peers() -> Vec<Peer> {
    [
        (
            "203.0.113.24",
            1.0,
            "qBittorrent 5.1.2",
            6.2,
            "Netherlands",
            "KPN B.V.",
            None,
        ),
        (
            "198.51.100.7",
            1.0,
            "Transmission 4.0.6",
            4.9,
            "Germany",
            "Hetzner Online GmbH",
            Some(Network::Datacenter),
        ),
        (
            "192.0.2.81",
            0.43,
            "qBittorrent 5.0.4",
            0.0,
            "Sweden",
            "Example Privacy VPN AB",
            Some(Network::Vpn),
        ),
        (
            "2001:db8:4f1:22::9",
            0.91,
            "Deluge 2.1.1",
            1.3,
            "South Africa",
            "Afrihost (Pty) Ltd",
            None,
        ),
        (
            "203.0.113.180",
            1.0,
            "libtorrent 2.0.11",
            3.1,
            "United States of America",
            "Comcast Cable Communications",
            None,
        ),
        ("192.168.1.14", 0.12, "", 0.0, "", "", Some(Network::Local)),
    ]
    .into_iter()
    .map(
        |(ip, progress, client, down, country, provider, network)| Peer {
            address: (ip.parse::<std::net::IpAddr>().unwrap(), 51413).into(),
            seeding: progress == 1.0,
            progress,
            client: client.into(),
            down: (down * 1e6) as u64,
            up: if progress == 1.0 { 0 } else { 240_000 },
            received: 52_000_000,
            sent: 1_200_000,
            details: Some(Details {
                country: country.into(),
                provider: provider.into(),
                network,
            }),
        },
    )
    .collect()
}

fn sample() -> Snapshot {
    use Status::*;
    Snapshot {
        lookup: None,
        problems: Default::default(),
        views: Default::default(),
        health: Health::Running,
        session: Usage {
            down: 7_400_000_000,
            up: 812_000_000,
        },
        all_time: Usage {
            down: 1_284_000_000_000,
            up: 963_000_000_000,
        },
        geo: GeoState::Ready,
        search: Some(312),
        watched: Some("ubuntu-26.04-desktop-amd64.iso".into()),
        peers: Arc::new(peers()),
        me: Me {
            program: "rqbit".into(),
            progress: 0.64,
            details: peers()[0].details.clone(),
        },
        peer_files: None,
        torrents: vec![
            torrent(
                "ubuntu-26.04-desktop-amd64.iso",
                6.2,
                0.64,
                Downloading,
                18.4,
                1.2,
                0.08,
            ),
            torrent("Sintel (2010) 4K", 5.1, 0.31, Downloading, 6.7, 0.4, 0.02),
            torrent(
                "debian-13.2.0-amd64-DVD-1.iso",
                3.9,
                1.0,
                Seeding,
                0.0,
                2.1,
                1.84,
            ),
            torrent(
                "archlinux-2026.12.01-x86_64.iso",
                1.4,
                1.0,
                Seeding,
                0.0,
                0.6,
                3.2,
            ),
            torrent(
                "Tears of Steel (2012) 4K, director's cut with every bonus feature",
                6.7,
                0.48,
                Paused,
                0.0,
                0.0,
                0.1,
            ),
            torrent(
                "コスモス・ランドロマット (2015) 2K",
                1.1,
                1.0,
                Finished,
                0.0,
                0.0,
                1.02,
            ),
        ],
    }
}

fn draft() -> Draft {
    let files = [
        ("Sintel.2010.4K.mkv", 4_900_000_000u64),
        ("Subtitles\\English.srt", 84_000),
        ("Subtitles\\Nederlands.srt", 86_000),
        ("Extras\\Making of.mp4", 210_000_000),
        ("Extras\\Poster.jpg.exe", 1_900_000),
    ]
    .map(|(path, len)| ReviewFile {
        path: path.into(),
        len,
        padding: false,
        risk: risk(path),
    });
    let review = Review {
        info_hash: "0".repeat(40),
        name: "Sintel.2010.4K.UHD".into(),
        folder: Some("Sintel.2010.4K.UHD".into()),
        total: files.iter().map(|f| f.len).sum(),
        files: files.into(),
        private: false,
        dropped_trackers: 1,
        bytes: Vec::new(),
    };
    let settings = Settings {
        download_dir: "C:\\Users\\me\\Downloads\\Torrents".into(),
        ..Default::default()
    };
    Draft::new(review, &settings)
}

/// A drawn landscape, so no real film is needed.
fn picture() -> Frame {
    let (w, h) = (1280usize, 536usize);
    let (mut y, mut u, mut v) = (vec![0; w * h], Vec::new(), Vec::new());
    let hill = |x: usize, base: f64, wave: f64| {
        let x = x as f64 / w as f64;
        base + 0.06 * (x * wave).sin() + 0.03 * (x * wave * 2.7).cos()
    };
    let color = |x: usize, row: usize| {
        let down = row as f64 / h as f64;
        if down > hill(x, 0.78, 6.0) {
            (38.0, 126.0, 122.0)
        } else if down > hill(x, 0.62, 9.0) {
            (62.0, 136.0, 118.0)
        } else {
            (96.0 + 90.0 * down, 140.0 - 24.0 * down, 116.0 + 36.0 * down)
        }
    };
    for row in 0..h {
        for x in 0..w {
            let c = color(x, row);
            y[row * w + x] = c.0 as u8;
            if row % 2 == 0 && x % 2 == 0 {
                u.push(c.1 as u8);
                v.push(c.2 as u8);
            }
        }
    }
    y.extend(u);
    y.extend(v);
    Frame {
        number: 1,
        width: w as u32,
        height: h as u32,
        aspect: w as f32 / h as f32,
        data: y,
    }
}

fn player(t: &Torrent, scene: &str, format: Option<TextureFormat>) -> Playback {
    let new = |t, percent| {
        let mut volume = Volume::default();
        volume.percent = percent;
        Playback::new(t, 0, volume, None, format)
    };
    let mut p = new(t, 80);
    let track = |id, name: &str| Track {
        id,
        name: name.into(),
    };
    p.view = View {
        state: State::Playing,
        position: Duration::from_secs(1_994),
        length: Duration::from_secs(5_348),
        sounds: vec![track(-1, "Disable"), track(1, "English"), track(2, "Dutch")],
        sound: 1,
        subtitles: vec![track(-1, "Disable"), track(3, "English")],
        subtitle: 3,
        frame: Some(Arc::new(picture())),
        waiting_since: None,
    };
    p.name = "Sintel.2010.4K.mkv".into();
    match scene {
        "player" => {
            p.volume.percent = 135;
            p.volume.changed = Some(Instant::now());
        }
        "player_waiting" => {
            p.view.waiting_since = Instant::now().checked_sub(Duration::from_secs(2));
            p.paused = true;
        }
        _ => {
            let mut music = t.clone();
            let mut files = (*music.files).clone();
            files[0].path = "01 First song.flac".into();
            music.files = Arc::new(files);
            let view = View {
                frame: None,
                subtitles: Vec::new(),
                sounds: Vec::new(),
                state: State::Paused,
                ..p.view
            };
            p = new(&music, 80);
            p.view = view;
        }
    }
    p
}

struct Preview {
    app: App,
    player: Option<Playback>,
    format: Option<TextureFormat>,
    out: PathBuf,
}

const SCENES: [&str; 28] = [
    "player",
    "player_waiting",
    "player_music",
    "main",
    "files",
    "peers",
    "peers_no_details",
    "trackers",
    "settings_speed",
    "settings_sharing",
    "settings_privacy",
    "settings_blocked",
    "settings_web",
    "firewall",
    "add",
    "add_dead",
    "add_alive",
    "choose",
    "rename",
    "settings",
    "remove",
    "ban",
    "rename_file",
    "moving",
    "queued",
    "peer_files",
    "empty",
    "main_tall",
];

impl Preview {
    fn set_scene(&mut self, scene: &str) {
        self.app.blocks = blocks(&self.out);
        let app = &mut self.app;
        app.snapshot = sample();
        app.selected = Some(app.snapshot.torrents[0].id.clone());
        app.tab = match scene {
            "files" => Tab::Files,
            s if s.starts_with("peers") => Tab::Peers,
            "trackers" => Tab::Trackers,
            _ => Tab::Overview,
        };
        app.dialog = None;
        self.player = scene
            .starts_with("player")
            .then(|| player(&app.snapshot.torrents[1], scene, self.format));
        match scene {
            "add" => app.dialog = Some(Dialog::Add(AddDialog::ask())),
            "add_dead" | "add_alive" => {
                let what = "Getting the file list from other peers…";
                app.dialog = Some(Dialog::Add(AddDialog::Busy(what)));
                let alive = scene == "add_alive";
                app.snapshot.lookup = Some(Lookup {
                    seconds: if alive { 9 } else { 74 },
                    found: if alive { 23 } else { 3 },
                    answered: if alive { 6 } else { 0 },
                    connected: if alive { 5 } else { 0 },
                    percent: if alive { 60 } else { 0 },
                    trackers: 4,
                    trackers_working: 3,
                    seeders: Some(if alive { 112 } else { 0 }),
                    ..Default::default()
                });
            }
            "choose" => app.dialog = Some(Dialog::Add(AddDialog::Choose(Box::new(draft())))),
            "rename" => {
                let mut d = draft();
                d.start_rename(0);
                app.dialog = Some(Dialog::Add(AddDialog::Choose(Box::new(d))));
            }
            "peers_no_details" => {
                app.snapshot.geo = GeoState::Off;
                Arc::make_mut(&mut app.snapshot.peers)
                    .iter_mut()
                    .for_each(|p| p.details = None);
            }
            "firewall" => {
                app.dialog = Some(Dialog::Firewall(Box::new(FirewallDialog::sample())));
            }
            "settings_web" => {
                app.open_settings(Page::Web);
                if let Some(Dialog::Settings(dialog)) = &mut app.dialog {
                    dialog.web_status = teal::web::Status::Running {
                        port: 8443,
                        fingerprint: Some(vec!["7A"; 32].join(":")),
                    };
                }
            }
            s if s.starts_with("settings") => app.open_settings(match s {
                "settings_speed" => Page::Speed,
                "settings_sharing" => Page::Sharing,
                "settings_privacy" => Page::Privacy,
                "settings_blocked" => Page::Blocked,
                _ => Page::General,
            }),
            "ban" => {
                let peer = app
                    .snapshot
                    .peers
                    .iter()
                    .find(|p| p.address.is_ipv6())
                    .unwrap();
                app.dialog = Some(Dialog::Ban(Box::new(BanDialog::new(peer, "Sintel"))));
            }
            "rename_file" => {
                app.dialog = Some(Dialog::Rename {
                    id: String::new(),
                    files: vec![0],
                    part: Some(0),
                    name: "Night.mp4".into(),
                    before: "Night.mp4".into(),
                });
            }
            "queued" => {
                app.tab = Tab::Files;
                let t = &mut app.snapshot.torrents[0];
                t.status = Status::Queued;
                Arc::make_mut(&mut t.files)[1].priority = Priority::High;
            }
            "moving" => {
                let t = &mut app.snapshot.torrents[0];
                t.later = Some("D:\\Films".into());
                t.moving = Some(Moving {
                    to: "D:\\Films\\ubuntu".into(),
                    done: 43,
                    total: 100,
                });
            }
            "peer_files" => {
                app.tab = Tab::Peers;
                let peer = app.snapshot.peers[1].clone();
                let t = &app.snapshot.torrents[0];
                let have = t.files.iter().enumerate();
                let have = have.map(|(i, f)| f.len / (i as u64 + 1)).collect();
                app.dialog = Some(Dialog::PeerFiles(Box::new(PeerFiles::new(&peer, &t.id))));
                app.snapshot.peer_files = Some((peer.address, have));
            }
            "remove" => {
                let t = &app.snapshot.torrents[0];
                app.dialog = Some(Dialog::Remove {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    delete_files: true,
                });
            }
            "main_tall" => (app.details_size, app.period) = (500.0, Period::Day),
            "empty" => (app.snapshot.torrents, app.selected) = (Vec::new(), None),
            _ => {}
        }
    }
}

const SIZE: [u32; 2] = [1280, 800];
const FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

/// Draws one picture into memory, because the screen may be small or off.
fn draw(state: &RenderState, mut run: impl FnMut(&mut egui::Ui)) -> Vec<u8> {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let (device, queue) = (&state.device, &state.queue);
    let mut renderer = Renderer::new(device, FORMAT, Default::default());
    let size = egui::vec2(SIZE[0] as f32, SIZE[1] as f32);
    let mut shapes = Vec::new();
    // Panels and dialogs need a few rounds to find their size.
    for i in 0..20 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            time: Some(i as f64 * 0.1),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, &mut run);
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                renderer.update_texture(device, queue, *id, delta);
            }
        }
        out.textures_delta.clear();
        shapes = std::mem::take(&mut out.shapes);
    }
    let jobs = ctx.tessellate(shapes, 1.0);
    let screen = ScreenDescriptor {
        size_in_pixels: SIZE,
        pixels_per_point: 1.0,
    };
    let extent = wgpu::Extent3d {
        width: SIZE[0],
        height: SIZE[1],
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let bytes = SIZE[0] as u64 * SIZE[1] as u64 * 4;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let more = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
    let view = texture.create_view(&Default::default());
    let mut pass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        })
        .forget_lifetime();
    renderer.render(&mut pass, &jobs, &screen);
    drop(pass);
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE[0] * 4),
                rows_per_image: None,
            },
        },
        extent,
    );
    queue.submit(more.into_iter().chain([encoder.finish()]));
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    buffer.slice(..).get_mapped_range().unwrap().to_vec()
}

impl eframe::App for Preview {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.format = Some(FORMAT);
        let state = frame.wgpu_render_state().unwrap().clone();
        // A second argument draws only the scenes that start with it.
        let only = std::env::args().nth(2).unwrap_or_default();
        for scene in SCENES.into_iter().filter(|s| s.starts_with(&only)) {
            self.set_scene(scene);
            let pixels = draw(&state, |ui| match &mut self.player {
                Some(player) => player.show(ui),
                None => self.app.ui(ui, frame),
            });
            let file = self.out.join(format!("{scene}.png"));
            image::save_buffer(file, &pixels, SIZE[0], SIZE[1], image::ColorType::Rgba8).unwrap();
        }
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
}

fn main() -> eframe::Result {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("give a folder for the pictures"),
    );
    std::fs::create_dir_all(&out).unwrap();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Teal preview")
            .with_inner_size([320.0, 200.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Teal preview",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let mut settings = Settings {
                download_dir: "C:\\Users\\me\\Downloads\\Torrents".into(),
                ..Default::default()
            };
            settings.web.on = true;
            teal::web::set_user(&mut settings.web, "Sam", "only for this picture", true)?;
            Ok(Box::new(Preview {
                app: App::new(None, PathBuf::new(), settings),
                player: None,
                format: None,
                out,
            }))
        }),
    )
}
