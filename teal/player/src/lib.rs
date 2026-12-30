//! Teal's side of the player. It starts `teal-player.exe` in a sandbox, gives it
//! the bytes it asks for, and checks everything that comes back.
//!
//! A film from a stranger is untrusted, and programs that read films have had
//! security problems. So the part that reads them has no access to the network,
//! to files, or to other programs. It only has two pipes to Teal.

#[cfg(windows)]
#[doc(hidden)]
pub mod sandbox;
pub mod wire;

use anyhow::Result;
#[cfg(windows)]
use anyhow::ensure;
use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

/// Tells Windows that another program opens some files now. Without this, the old icon and
/// program stay in use for a while. It is here because Teal itself has no unsafe code.
pub fn refresh_file_types() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        // SAFETY: this event takes no pointers.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }
}

/// Above 100 VLC makes the sound itself louder.
pub const MAX_VOLUME: u8 = 200;

/// A picture as three planes: brightness, then two of colour at half the size.
#[derive(Default)]
pub struct Frame {
    pub number: u64,
    pub width: u32,
    pub height: u32,
    /// Width divided by height as it should be shown.
    pub aspect: f32,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Opening,
    Playing,
    Paused,
    /// Reached the end of the file.
    Ended,
    /// VLC could not play it.
    Unplayable,
    /// The player closed unexpectedly or broke the rules.
    Crashed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: i32,
    /// Comes from the file, so clean it before showing it.
    pub name: String,
}

#[derive(Clone, Default)]
pub struct View {
    pub state: State,
    pub position: Duration,
    /// Zero while it is not known.
    pub length: Duration,
    pub frame: Option<Arc<Frame>>,
    pub sounds: Vec<Track>,
    pub sound: i32,
    pub subtitles: Vec<Track>,
    pub subtitle: i32,
    /// Since when the player has been waiting for bytes from the file.
    pub waiting_since: Option<Instant>,
}

#[derive(Clone, Copy, Debug)]
pub enum Control {
    Seek(Duration),
    Pause(bool),
    /// From 0 to `MAX_VOLUME`, where 100 is as loud as the file itself.
    Volume(u8),
    Sound(i32),
    Subtitle(i32),
}

enum ToPlayer {
    Data(Vec<u8>),
    Control(Control),
}

/// Gives bytes from a position in the file, at most as many as asked.
/// Nothing means that the file can't be read any further.
pub type Source = Box<dyn FnMut(u64, usize) -> Vec<u8> + Send>;

pub struct Player {
    view: Arc<Mutex<View>>,
    to_player: SyncSender<ToPlayer>,
    /// Closing this ends the program.
    #[cfg(windows)]
    _process: sandbox::Process,
}

impl Player {
    /// `folder` holds `teal-player.exe` and VLC's files. `wake` is called when there
    /// is something new to show.
    #[cfg(windows)]
    pub fn start(
        folder: &Path,
        size: u64,
        at: Duration,
        volume: u8,
        source: Source,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        ensure!(
            folder.join("teal-player.exe").is_file() && folder.join("libvlc.dll").is_file(),
            "The player's files are missing. Unpack the whole Teal folder again."
        );
        let arguments = [size, at.as_millis() as u64, volume.min(MAX_VOLUME) as u64];
        let (process, from, to) = sandbox::start(
            folder,
            "teal-player.exe",
            &arguments.map(|n| n.to_string()).join(" "),
        )?;
        let (view, to_player) = connect(from, to, size, source, wake)?;
        Ok(Self {
            view,
            to_player,
            _process: process,
        })
    }

    #[cfg(not(windows))]
    pub fn start(
        _: &Path,
        _: u64,
        _: Duration,
        _: u8,
        _: Source,
        _: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        anyhow::bail!("The player only works on Windows.")
    }

    pub fn view(&self) -> View {
        self.view.lock().unwrap().clone()
    }

    pub fn send(&self, control: Control) {
        // Never waits, so a player that hangs can't freeze Teal's window.
        let _ = self.to_player.try_send(ToPlayer::Control(control));
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(work)?;
    Ok(())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn connect(
    from: impl Read + Send + 'static,
    mut to: impl Write + Send + 'static,
    size: u64,
    mut source: Source,
    wake: impl Fn() + Send + 'static,
) -> Result<(Arc<Mutex<View>>, SyncSender<ToPlayer>)> {
    let view = Arc::new(Mutex::new(View::default()));
    // Short queues, so a misbehaving player can't fill the memory.
    let (to_player, messages): (_, Receiver<ToPlayer>) = sync_channel(16);
    let (requests, reads) = sync_channel::<(u64, usize)>(2);

    spawn("teal-player-write", move || {
        for message in messages {
            let (tag, value, body) = match message {
                ToPlayer::Data(bytes) => (wire::DATA, 0, bytes),
                ToPlayer::Control(c) => {
                    let (tag, value) = match c {
                        Control::Seek(at) => (wire::SEEK, at.as_millis() as u64),
                        Control::Pause(on) => (wire::PAUSE, on as u64),
                        Control::Volume(v) => (wire::VOLUME, v.min(MAX_VOLUME) as u64),
                        Control::Sound(id) => (wire::SOUND, id as i64 as u64),
                        Control::Subtitle(id) => (wire::SUBTITLE, id as i64 as u64),
                    };
                    (tag, value, Vec::new())
                }
            };
            if wire::write(&mut to, tag, value, 0, &body).is_err() {
                break;
            }
        }
    })?;

    // Its own thread, because the source waits for parts that are still downloading.
    let (shared, answers) = (view.clone(), to_player.clone());
    spawn("teal-player-read", move || {
        for (at, len) in reads {
            shared.lock().unwrap().waiting_since = Some(Instant::now());
            let mut bytes = source(at, len);
            bytes.truncate(len);
            shared.lock().unwrap().waiting_since = None;
            if answers.send(ToPlayer::Data(bytes)).is_err() {
                break;
            }
        }
    })?;

    let shared = view.clone();
    spawn("teal-player-view", move || {
        // Stops when the pipe closes or the player sends something it shouldn't.
        let _ = listen(from, size, &shared, &requests, &wake);
        let mut v = shared.lock().unwrap();
        if !matches!(v.state, State::Ended | State::Unplayable) {
            v.state = State::Crashed;
        }
        v.waiting_since = None;
        drop(v);
        wake();
    })?;
    Ok((view, to_player))
}

/// `None` when the player broke the rules or closed.
fn listen(
    mut from: impl Read,
    size: u64,
    view: &Mutex<View>,
    requests: &SyncSender<(u64, usize)>,
    wake: &impl Fn(),
) -> Option<()> {
    let mut spare = Vec::new();
    let mut number = 0;
    loop {
        let h = wire::read_header(&mut from).ok()?;
        match h.tag {
            wire::READ if h.len == 0 && h.a <= size && (1..=wire::MAX_READ).contains(&h.b) => {
                requests.try_send((h.a, h.b as usize)).ok()?;
            }
            wire::FRAME => {
                let (width, height) = wire::unpack(h.a);
                let fine = |side: u32| (2..=wire::MAX_SIDE).contains(&side) && side % 2 == 0;
                if !fine(width) || !fine(height) || h.len != (width * height * 3 / 2) as usize {
                    return None;
                }
                let mut data = std::mem::take(&mut spare);
                data.resize(h.len, 0);
                from.read_exact(&mut data).ok()?;
                number += 1;
                let (wide, high) = wire::unpack(h.b);
                let shape = wide as f32 / high as f32;
                let shape = if (0.1..=10.0).contains(&shape) {
                    shape
                } else {
                    1.0
                };
                let frame = Arc::new(Frame {
                    number,
                    width,
                    height,
                    aspect: width as f32 / height as f32 * shape,
                    data,
                });
                let old = view.lock().unwrap().frame.replace(frame);
                if let Some(old) = old.and_then(|f| Arc::try_unwrap(f).ok()) {
                    spare = old.data;
                }
                wake();
            }
            wire::TIME if h.len == 1 => {
                let mut state = [0];
                from.read_exact(&mut state).ok()?;
                let mut v = view.lock().unwrap();
                let before = (v.state, v.position.as_millis() / 250);
                v.state = match state[0] {
                    3 => State::Playing,
                    4 => State::Paused,
                    5 | 6 => State::Ended,
                    7 => State::Unplayable,
                    _ => v.state,
                };
                v.position = Duration::from_millis(h.a.min(u32::MAX as u64));
                v.length = Duration::from_millis(h.b.min(u32::MAX as u64));
                let changed = before != (v.state, v.position.as_millis() / 250);
                #[cfg(windows)]
                sandbox::keep_screen_on(v.state == State::Playing && v.frame.is_some());
                drop(v);
                if changed {
                    wake();
                }
            }
            wire::TRACKS if h.len <= wire::MAX_TRACKS => {
                let mut body = vec![0; h.len];
                from.read_exact(&mut body).ok()?;
                let mut v = view.lock().unwrap();
                (v.sounds, v.subtitles) = tracks(&String::from_utf8_lossy(&body));
                (v.sound, v.subtitle) = (h.a as i32, h.b as i32);
                drop(v);
                wake();
            }
            _ => return None,
        }
    }
}

/// Each line is `A` for sound or `S` for subtitles, a tab, the number, a tab and the name.
fn tracks(text: &str) -> (Vec<Track>, Vec<Track>) {
    let (mut sounds, mut subtitles) = (Vec::new(), Vec::new());
    for line in text.lines().take(200) {
        let mut parts = line.splitn(3, '\t');
        let (Some(kind), Some(Ok(id)), Some(name)) =
            (parts.next(), parts.next().map(str::parse), parts.next())
        else {
            continue;
        };
        let track = Track {
            id,
            name: name.chars().take(80).collect(),
        };
        match kind {
            "A" => sounds.push(track),
            "S" => subtitles.push(track),
            _ => {}
        }
    }
    (sounds, subtitles)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays back what a player could send and returns what Teal made of it.
    fn view_after(bytes: Vec<u8>) -> View {
        let (requests, _reads) = sync_channel(2);
        let view = Mutex::new(View::default());
        assert!(listen(&bytes[..], 1000, &view, &requests, &|| ()).is_none());
        view.into_inner().unwrap()
    }

    fn message(tag: u8, a: u64, b: u64, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        wire::write(&mut out, tag, a, b, body).unwrap();
        out
    }

    #[test]
    fn accepts_a_picture_and_refuses_wrong_sizes() {
        let frame = |w: u32, h: u32, len: usize| {
            view_after(message(
                wire::FRAME,
                wire::pack(w, h),
                wire::pack(2, 1),
                &vec![9; len],
            ))
            .frame
        };
        let good = frame(4, 2, 12).unwrap();
        assert_eq!((good.width, good.height, good.aspect), (4, 2, 4.0));
        for (w, h, len) in [
            (4, 2, 11),
            (0, 0, 0),
            (3, 2, 9),
            (8194, 2, 24582),
            (65536, 65536, 0),
        ] {
            assert!(frame(w, h, len).is_none(), "{w}x{h} with {len} bytes");
        }
    }

    #[test]
    fn stops_at_requests_that_break_the_rules() {
        let time = message(wire::TIME, 5, 9, &[3]);
        let playing = |first: Vec<u8>| view_after([first, time.clone()].concat()).state;
        assert_eq!(playing(message(wire::READ, 1000, 1, &[])), State::Playing);
        for bad in [
            message(wire::READ, 1001, 1, &[]),
            message(wire::READ, 0, wire::MAX_READ + 1, &[]),
            message(wire::READ, 0, 0, &[]),
            message(wire::TIME, 0, 0, &[3, 3]),
            message(b'?', 0, 0, &[]),
            message(wire::READ, 0, 1, &[]).repeat(3),
        ] {
            assert_eq!(playing(bad), State::Opening);
        }
    }

    #[test]
    fn reads_tracks() {
        let (sounds, subtitles) =
            tracks("A\t-1\tOff\nA\t1\tDutch\tstereo\nnonsense\nS\tx\ty\nS\t2\t");
        let track = |id, name: &str| Track {
            id,
            name: name.into(),
        };
        assert_eq!(sounds, [track(-1, "Off"), track(1, "Dutch\tstereo")]);
        assert_eq!(subtitles, [track(2, "")]);
    }
}
