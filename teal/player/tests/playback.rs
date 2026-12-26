//! Plays small films made here, with the real VLC files in the real sandbox.
//! Needs player\vlc, see get-vlc.ps1. Run with:
//! cargo test -p teal-player --test playback -- --ignored --test-threads=1
#![cfg(windows)]

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use teal_player::{Control, Player, Source, State, View};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;

/// The player next to VLC's files, as in the finished package.
fn folder() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let to = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("player");
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("vlc");
        copy(&from, &to);
        std::fs::copy(
            env!("CARGO_BIN_EXE_teal-player"),
            to.join("teal-player.exe"),
        )
        .unwrap();
        to
    })
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).expect("run get-vlc.ps1 first") {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    let len = (body.len() as u64 | 1 << 56).to_be_bytes();
    [id, &len, body].concat()
}

fn number(id: &[u8], value: u64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

/// A Matroska film without compression: grey that gets lighter every second, wide
/// pixels, two sound tracks and a white subtitle from the second second.
fn film(seconds: u32) -> Vec<u8> {
    film_with_index(seconds, 0)
}

/// The index is at the front and has this many entries, all for the start of the film.
fn film_with_index(seconds: u32, entries: u32) -> Vec<u8> {
    let (w, h) = (WIDTH, HEIGHT);
    let picture_len = w * h * 3 / 2;
    let mut bitmap = Vec::new();
    for n in [40, w, h, 12 << 16 | 1] {
        bitmap.extend(n.to_le_bytes());
    }
    bitmap.extend(b"I420");
    for n in [picture_len, 0, 0, 0, 0] {
        bitmap.extend(n.to_le_bytes());
    }
    let track = |id: u64, kind: u64, codec: &str, more: Vec<Vec<u8>>| {
        let base = [
            number(&[0xD7], id),
            number(&[0x73, 0xC5], id),
            number(&[0x83], kind),
            element(&[0x86], codec.as_bytes()),
        ];
        element(&[0xAE], &[base.concat(), more.concat()].concat())
    };
    let sound = |id, name: &str| {
        let format = [
            element(&[0xB5], &8000f64.to_be_bytes()),
            number(&[0x9F], 1),
            number(&[0x62, 0x64], 16),
        ];
        let name = element(&[0x53, 0x6E], name.as_bytes());
        let more = vec![name, element(&[0xE1], &format.concat())];
        track(id, 2, "A_PCM/INT/LIT", more)
    };
    let video = [
        number(&[0xB0], w as u64),
        number(&[0xBA], h as u64),
        number(&[0x54, 0xB0], w as u64 * 2),
        number(&[0x54, 0xBA], h as u64),
    ];
    let tracks = [
        track(
            1,
            1,
            "V_MS/VFW/FOURCC",
            vec![
                element(&[0x63, 0xA2], &bitmap),
                element(&[0xE0], &video.concat()),
            ],
        ),
        sound(2, "Dutch"),
        sound(3, "Commentary"),
        track(
            4,
            0x11,
            "S_TEXT/UTF8",
            vec![element(&[0x53, 0x6E], b"English")],
        ),
    ];
    let mut segment = [
        element(
            &[0x15, 0x49, 0xA9, 0x66],
            &[
                number(&[0x2A, 0xD7, 0xB1], 1_000_000),
                element(&[0x44, 0x89], &(seconds as f64 * 1000.0).to_be_bytes()),
            ]
            .concat(),
        ),
        element(&[0x16, 0x54, 0xAE, 0x6B], &tracks.concat()),
    ]
    .concat();
    if entries > 0 {
        let place = [number(&[0xF7], 1), number(&[0xF1], 0)].concat();
        let point = [number(&[0xB3], 0), element(&[0xB7], &place)].concat();
        let points = element(&[0xBB], &point).repeat(entries as usize);
        segment.extend(element(&[0x1C, 0x53, 0xBB, 0x6B], &points));
    }
    for second in 0..seconds {
        let mut cluster = number(&[0xE7], second as u64 * 1000);
        if second == 1 {
            let block = [&[0x84, 0, 0, 0][..], b"MMMMMMMM"].concat();
            let block = [element(&[0xA1], &block), number(&[0x9B], 60_000)];
            cluster.extend(element(&[0xA0], &block.concat()));
        }
        for step in 0..10u16 {
            let time = (step * 100).to_be_bytes();
            let mut block = vec![0x81, time[0], time[1], 0x80];
            block.resize(4 + (w * h) as usize, grey(second));
            block.resize(4 + picture_len as usize, 128);
            cluster.extend(element(&[0xA3], &block));
            for track in [0x82, 0x83] {
                let mut block = vec![track, time[0], time[1], 0x80];
                block.resize(4 + 1600, 0);
                cluster.extend(element(&[0xA3], &block));
            }
        }
        segment.extend(element(&[0x1F, 0x43, 0xB6, 0x75], &cluster));
    }
    let head = [
        element(&[0x42, 0x82], b"matroska"),
        number(&[0x42, 0x87], 4),
        number(&[0x42, 0x85], 2),
    ];
    [
        element(&[0x1A, 0x45, 0xDF, 0xA3], &head.concat()),
        element(&[0x18, 0x53, 0x80, 0x67], &segment),
    ]
    .concat()
}

fn grey(second: u32) -> u8 {
    40 + second as u8 * 10
}

/// Which second of the film a picture belongs to, from its top left corner.
fn second(view: &View) -> Option<u32> {
    let shade = view.frame.as_ref()?.data[0];
    Some((shade as u32 + 5).saturating_sub(40) / 10)
}

fn from_memory(bytes: Vec<u8>) -> (u64, Source) {
    let size = bytes.len() as u64;
    let read = move |at: u64, len: usize| bytes[at as usize..].iter().take(len).copied().collect();
    (size, Box::new(read))
}

fn start((size, source): (u64, Source), at: u64) -> Player {
    Player::start(folder(), size, Duration::from_secs(at), 0, source, || ()).unwrap()
}

fn wait(player: &Player, what: &str, test: impl Fn(&View) -> bool) -> View {
    let start = Instant::now();
    loop {
        let view = player.view();
        if test(&view) {
            return view;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "gave up waiting for {what}: {:?} at {:?} of {:?}, second {:?}, {:?} {:?}",
            view.state,
            view.position,
            view.length,
            second(&view),
            view.sounds,
            view.subtitles
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "needs the VLC files"]
fn plays_pauses_seeks_and_ends() {
    let player = start(from_memory(film(12)), 0);
    let view = wait(&player, "the first picture", |v| v.frame.is_some());
    let frame = view.frame.unwrap();
    assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
    assert_eq!(frame.data[0], grey(0));
    assert!(
        (frame.aspect - 640.0 / 180.0).abs() < 0.01,
        "{}",
        frame.aspect
    );
    let view = wait(&player, "the length", |v| v.length.as_secs() == 12);
    assert_eq!(view.state, State::Playing);

    player.send(Control::Pause(true));
    let still = wait(&player, "a pause", |v| v.state == State::Paused).position;
    std::thread::sleep(Duration::from_millis(500));
    assert!(player.view().position - still < Duration::from_millis(200));
    player.send(Control::Pause(false));
    wait(&player, "it to go on", |v| v.state == State::Playing);

    player.send(Control::Seek(Duration::from_secs(8)));
    wait(&player, "a jump", |v| second(v).is_some_and(|s| s >= 8));
    let end = wait(&player, "the end", |v| v.state == State::Ended);
    assert!(end.frame.is_some());
}

#[test]
#[ignore = "needs the VLC files"]
fn opens_a_film_with_a_long_index() {
    // Warms up, because Windows checks new files on their first start.
    wait(&start(from_memory(film(3)), 0), "a picture", |v| {
        v.frame.is_some()
    });
    let begin = Instant::now();
    let player = start(from_memory(film_with_index(12, 30_000)), 0);
    wait(&player, "a picture", |v| v.frame.is_some());
    println!("opened in {:?}", begin.elapsed());
    assert!(begin.elapsed() < Duration::from_secs(3));
}

#[test]
#[ignore = "needs the VLC files"]
fn starts_later_and_offers_tracks() {
    let player = start(from_memory(film(20)), 5);
    wait(&player, "the sixth second", |v| {
        second(v).is_some_and(|s| (5..8).contains(&s))
    });
    let view = wait(&player, "the tracks", |v| {
        v.sounds.len() == 3 && v.subtitles.len() == 2
    });
    assert!(view.sounds[1].name.contains("Dutch"), "{:?}", view.sounds);
    let (other, words) = (view.sounds[2].id, view.subtitles[1].id);
    player.send(Control::Sound(other));
    player.send(Control::Subtitle(words));
    player.send(Control::Seek(Duration::ZERO));
    // White letters at the bottom of the grey picture.
    wait(&player, "a subtitle", |v| {
        v.subtitle == words
            && v.sound == other
            && v.frame.as_ref().is_some_and(|f| {
                let y = &f.data[..(WIDTH * HEIGHT) as usize];
                y[y.len() / 2..].iter().filter(|p| **p > 200).count() > 50
            })
    });
}

#[test]
#[ignore = "needs the VLC files"]
fn waits_for_missing_parts_and_closes_while_waiting() {
    let (size, mut read) = from_memory(film(12));
    let ready = Arc::new(AtomicBool::new(false));
    let gate = ready.clone();
    let source: Source = Box::new(move |at, len| {
        while at > size / 3 && !gate.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        read(at, len)
    });
    let player = start((size, source), 0);
    wait(&player, "a picture", |v| v.frame.is_some());
    let missing = |v: &View| {
        v.waiting_since
            .is_some_and(|t| t.elapsed() > Duration::from_secs(1))
    };
    wait(&player, "a missing part", missing);
    ready.store(true, SeqCst);
    wait(&player, "the end", |v| v.state == State::Ended);

    let stuck: Source = Box::new(|_, _| {
        std::thread::sleep(Duration::from_secs(3));
        Vec::new()
    });
    let player = start((1000, stuck), 0);
    wait(&player, "a request", |v| v.waiting_since.is_some());
    let closing = Instant::now();
    drop(player);
    assert!(closing.elapsed() < Duration::from_millis(500));
}

#[test]
#[ignore = "needs the VLC files"]
fn nonsense_ends_quietly() {
    let mut junk: Vec<u8> = (0..300_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let bad = |v: &View| matches!(v.state, State::Unplayable | State::Ended | State::Crashed);
    assert!(
        wait(&start(from_memory(junk.clone()), 0), "the end", bad)
            .frame
            .is_none()
    );
    // A film with damage in every kilobyte.
    let mut damaged = film(3);
    for i in (500..damaged.len()).step_by(997) {
        damaged[i] = junk.pop().unwrap_or(7);
    }
    wait(&start(from_memory(damaged), 0), "the end", bad);
}

/// A soft tone in a WAV file.
fn tone(seconds: u32) -> Vec<u8> {
    let rate = 48_000u32;
    let samples = (0..rate * seconds).flat_map(|i| {
        let wave = (i as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin();
        ((wave * 120.0) as i16).to_le_bytes()
    });
    let data: Vec<u8> = samples.collect();
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    for n in [16, 1 << 16 | 1, rate, rate * 2, 16 << 16 | 2] {
        out.extend(n.to_le_bytes());
    }
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// How loud the player is and its volume in the Windows mixer, from 0 to 1.
fn mixer() -> windows::core::Result<Option<(f32, f32)>> {
    use windows::{
        Win32::{
            Media::Audio::{
                AudioSessionStateActive, Endpoints::IAudioMeterInformation, IAudioSessionControl2,
                IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
                eMultimedia, eRender,
            },
            System::Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            },
        },
        core::Interface,
    };
    // SAFETY: plain COM calls. The text from Windows is freed after its use.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        let mut found = None;
        for i in 0..sessions.GetCount()? {
            let session = sessions.GetSession(i)?;
            let name = session
                .cast::<IAudioSessionControl2>()?
                .GetSessionIdentifier()?;
            let ours = name
                .to_string()
                .is_ok_and(|n| n.contains("teal-player.exe"));
            CoTaskMemFree(Some(name.0.cast()));
            if ours {
                let peak = session.cast::<IAudioMeterInformation>()?.GetPeakValue()?;
                let volume = session.cast::<ISimpleAudioVolume>()?.GetMasterVolume()?;
                let live = session.GetState()? == AudioSessionStateActive;
                if live {
                    found = Some((peak, volume));
                }
            }
        }
        Ok(found)
    }
}

#[test]
#[ignore = "needs the VLC files and a sound device, and plays a soft tone"]
fn volume_holds_from_the_start_and_goes_above_100_percent() {
    let (size, source) = from_memory(tone(20));
    // The first sound must not be louder than the volume that was chosen.
    let player = Player::start(folder(), size, Duration::ZERO, 20, source, || ()).unwrap();
    let begin = Instant::now();
    let mut heard = None;
    while heard.is_none_or(|h: Instant| h.elapsed() < Duration::from_secs(1)) {
        assert!(begin.elapsed() < Duration::from_secs(20), "no sound");
        if let Some((_, volume)) = mixer().unwrap() {
            let first = heard.get_or_insert_with(Instant::now).elapsed();
            assert!(volume < 0.01, "{volume} after {first:?} of sound");
        }
    }
    drop(player);

    let (size, source) = from_memory(tone(20));
    let player = Player::start(folder(), size, Duration::ZERO, 100, source, || ()).unwrap();
    wait(&player, "sound", |v| v.position > Duration::from_secs(1));
    let measure = |volume| {
        player.send(Control::Volume(volume));
        std::thread::sleep(Duration::from_millis(1500));
        (0..20)
            .map(|_| {
                std::thread::sleep(Duration::from_millis(20));
                mixer().unwrap().map_or(0.0, |m| m.0)
            })
            .fold(0.0, f32::max)
    };
    let (normal, louder, loudest) = (measure(100), measure(130), measure(200));
    println!("100%: {normal:.4}, 130%: {louder:.4}, 200%: {loudest:.4}");
    assert!(normal > 0.0 && louder > normal * 1.2 && loudest > louder * 1.2);
}
