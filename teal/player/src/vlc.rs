use std::{
    collections::VecDeque,
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    io::Read,
    process::exit,
    ptr::null_mut,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicPtr, AtomicU64, Ordering::SeqCst},
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    time::{Duration, Instant},
};
use teal_player::wire;
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};

type Ptr = *mut c_void;

/// The start of libvlc_media_track_t.
#[repr(C)]
struct Track {
    codec: u32,
    original: u32,
    id: c_int,
    kind: c_int,
    profile: c_int,
    level: c_int,
    video: *const VideoTrack,
}

/// The start of libvlc_video_track_t.
#[repr(C)]
struct VideoTrack {
    height: c_uint,
    width: c_uint,
    shape_width: c_uint,
    shape_height: c_uint,
    rate: c_uint,
    rate_base: c_uint,
    orientation: c_int,
}

#[repr(C)]
struct Description {
    id: c_int,
    name: *const c_char,
    next: *const Description,
}

#[link(name = "libvlc", kind = "raw-dylib")]
unsafe extern "C" {
    fn libvlc_new(count: c_int, arguments: *const *const c_char) -> Ptr;
    fn libvlc_media_new_callbacks(
        vlc: Ptr,
        open: extern "C" fn(Ptr, *mut Ptr, *mut u64) -> c_int,
        read: extern "C" fn(Ptr, *mut u8, usize) -> isize,
        seek: extern "C" fn(Ptr, u64) -> c_int,
        close: extern "C" fn(Ptr),
        opaque: Ptr,
    ) -> Ptr;
    fn libvlc_media_add_option(media: Ptr, option: *const c_char);
    fn libvlc_media_tracks_get(media: Ptr, tracks: *mut *mut *mut Track) -> c_uint;
    fn libvlc_media_tracks_release(tracks: *mut *mut Track, count: c_uint);
    fn libvlc_media_player_new_from_media(media: Ptr) -> Ptr;
    fn libvlc_video_set_callbacks(
        player: Ptr,
        lock: extern "C" fn(Ptr, *mut Ptr) -> Ptr,
        unlock: Option<extern "C" fn(Ptr, Ptr, *const Ptr)>,
        display: extern "C" fn(Ptr, Ptr),
        opaque: Ptr,
    );
    fn libvlc_video_set_format_callbacks(
        player: Ptr,
        setup: extern "C" fn(
            *mut Ptr,
            *mut c_char,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
        ) -> c_uint,
        cleanup: Option<extern "C" fn(Ptr)>,
    );
    fn libvlc_media_player_play(player: Ptr) -> c_int;
    fn libvlc_media_player_get_state(player: Ptr) -> c_int;
    fn libvlc_media_player_get_time(player: Ptr) -> i64;
    fn libvlc_media_player_get_length(player: Ptr) -> i64;
    fn libvlc_media_player_set_time(player: Ptr, time: i64);
    fn libvlc_media_player_set_pause(player: Ptr, on: c_int);
    fn libvlc_audio_set_volume(player: Ptr, volume: c_int) -> c_int;
    fn libvlc_audio_get_volume(player: Ptr) -> c_int;
    fn libvlc_audio_get_track_description(player: Ptr) -> *const Description;
    fn libvlc_audio_get_track(player: Ptr) -> c_int;
    fn libvlc_audio_set_track(player: Ptr, id: c_int) -> c_int;
    fn libvlc_video_get_spu_description(player: Ptr) -> *const Description;
    fn libvlc_video_get_spu(player: Ptr) -> c_int;
    fn libvlc_video_set_spu(player: Ptr, id: c_int) -> c_int;
    fn libvlc_track_description_list_release(list: *const Description);
}

const OPTIONS: [&str; 10] = [
    "--ignore-config",
    "--no-lua",
    "--no-sub-autodetect-file",
    "--no-metadata-network-access",
    "--no-interact",
    "--no-video-title-show",
    "--no-osd",
    "--no-plugins-cache",
    "--avcodec-hw=none",
    "--quiet",
];

static SIZE: AtomicU64 = AtomicU64::new(0);
static POSITION: AtomicU64 = AtomicU64::new(0);
static MEDIA: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static RECENT: Mutex<Recent> = Mutex::new(Recent(VecDeque::new()));
static OUTPUT: Mutex<()> = Mutex::new(());
static DATA: OnceLock<Mutex<Receiver<Vec<u8>>>> = OnceLock::new();
static PICTURE: Mutex<Picture> = Mutex::new(Picture {
    memory: Vec::new(),
    packed: Vec::new(),
    width: 0,
    height: 0,
    pitch: 0,
    lines: 0,
    shape: (1, 1),
});

/// VLC often reads one byte at a time, such as in the index of a long film. Asking
/// Teal for each would take minutes, so larger parts are fetched and kept for a while.
const FETCH: u64 = 256 << 10;
const KEEP: usize = 16;

/// Parts of the film with their place in it, the newest first.
struct Recent(VecDeque<(u64, Vec<u8>)>);

impl Recent {
    fn from(&mut self, at: u64) -> Option<&[u8]> {
        let has =
            |(start, bytes): &(u64, Vec<u8>)| (*start..*start + bytes.len() as u64).contains(&at);
        let i = self.0.iter().position(has)?;
        if i > 0 {
            let part = self.0.remove(i)?;
            self.0.push_front(part);
        }
        let (start, bytes) = self.0.front()?;
        Some(&bytes[(at - start) as usize..])
    }

    fn keep(&mut self, at: u64, bytes: Vec<u8>) {
        self.0.truncate(KEEP - 1);
        self.0.push_front((at, bytes));
    }
}

struct Picture {
    memory: Vec<u8>,
    packed: Vec<u8>,
    width: usize,
    height: usize,
    /// VLC writes padded rows, so its buffer is larger than the picture.
    pitch: usize,
    lines: usize,
    shape: (u32, u32),
}

impl Picture {
    /// Where each plane starts, on a multiple of 64 bytes as VLC asks.
    fn planes(&self) -> [usize; 3] {
        let start = self.memory.as_ptr().align_offset(64);
        let full = self.pitch * self.lines;
        [start, start + full, start + full + full / 4]
    }
}

fn send(tag: u8, a: u64, b: u64, body: &[u8]) {
    let _one_at_a_time = OUTPUT.lock().unwrap();
    if wire::write(&mut std::io::stdout(), tag, a, b, body).is_err() {
        exit(0); // Teal closed.
    }
}

extern "C" fn open(_: Ptr, _: *mut Ptr, size: *mut u64) -> c_int {
    // SAFETY: VLC gives a valid place for the size.
    unsafe { *size = SIZE.load(SeqCst) };
    POSITION.store(0, SeqCst);
    0
}

extern "C" fn read(_: Ptr, buffer: *mut u8, room: usize) -> isize {
    let at = POSITION.load(SeqCst);
    let left = SIZE.load(SeqCst).saturating_sub(at);
    if left == 0 || room == 0 {
        return 0;
    }
    let mut recent = RECENT.lock().unwrap();
    if recent.from(at).is_none() {
        let data = DATA.get().unwrap().lock().unwrap();
        let len = left.min(FETCH);
        send(wire::READ, at, len, &[]);
        match data.recv() {
            Ok(bytes) if !bytes.is_empty() && bytes.len() as u64 <= len => recent.keep(at, bytes),
            _ => return -1,
        }
    }
    let Some(bytes) = recent.from(at) else {
        return -1;
    };
    let len = bytes.len().min(room);
    // SAFETY: VLC's buffer has the room it says, and `len` is not more than that.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, len) };
    POSITION.store(at + len as u64, SeqCst);
    len as isize
}

extern "C" fn seek(_: Ptr, to: u64) -> c_int {
    POSITION.store(to, SeqCst);
    0
}

extern "C" fn close(_: Ptr) {}

/// The size and pixel shape written in the film. VLC only offers the padded size.
fn true_size() -> Option<(u32, u32, u32, u32)> {
    let mut list = null_mut();
    // SAFETY: VLC owns the list until it is released.
    unsafe {
        let count = libvlc_media_tracks_get(MEDIA.load(SeqCst), &mut list);
        let found = (0..count as usize)
            .map(|i| &**list.add(i))
            .find(|t| t.kind == 1 && !t.video.is_null())
            .map(|t| {
                let v = &*t.video;
                let shape = (v.shape_width.max(1), v.shape_height.max(1));
                if v.orientation >= 4 {
                    // Turned a quarter, as in films from a phone.
                    (v.height, v.width, shape.1, shape.0)
                } else {
                    (v.width, v.height, shape.0, shape.1)
                }
            });
        if count > 0 {
            libvlc_media_tracks_release(list, count);
        }
        found
    }
}

extern "C" fn setup(
    _: *mut Ptr,
    format: *mut c_char,
    width: *mut c_uint,
    height: *mut c_uint,
    pitches: *mut c_uint,
    lines: *mut c_uint,
) -> c_uint {
    // SAFETY: VLC gives four bytes for the format and room for three planes.
    unsafe {
        let (offered_width, offered_height) = (*width, *height);
        let fits = |s: &(u32, u32, u32, u32)| {
            (1..=offered_width).contains(&s.0) && (1..=offered_height).contains(&s.1)
        };
        let (w, h, shape_w, shape_h) =
            true_size()
                .filter(fits)
                .unwrap_or((offered_width, offered_height, 1, 1));
        let (w, h) = (w.next_multiple_of(2), h.next_multiple_of(2));
        if w < 2 || h < 2 || offered_width > wire::MAX_SIDE || offered_height > wire::MAX_SIDE {
            return 0;
        }
        let padded = |side: u32| (side as usize).next_multiple_of(128) + 128;
        let mut p = PICTURE.lock().unwrap();
        (p.width, p.height, p.shape) = (w as usize, h as usize, (shape_w, shape_h));
        (p.pitch, p.lines) = (padded(offered_width), padded(offered_height));
        p.memory = vec![0; p.pitch * p.lines * 3 / 2 + 64];
        std::ptr::copy_nonoverlapping(c"I420".as_ptr(), format, 4);
        (*width, *height) = (w, h);
        for plane in 0..3 {
            let half = if plane == 0 { 1 } else { 2 };
            *pitches.add(plane) = (p.pitch / half) as c_uint;
            *lines.add(plane) = (p.lines / half) as c_uint;
        }
        1
    }
}

/// VLC fills one picture, shows it, and only then starts on the next.
extern "C" fn lock(_: Ptr, planes: *mut Ptr) -> Ptr {
    let mut p = PICTURE.lock().unwrap();
    let starts = p.planes();
    let memory = p.memory.as_mut_ptr();
    for (i, start) in starts.into_iter().enumerate() {
        // SAFETY: the starts lie inside the memory, and VLC gives room for three planes.
        unsafe { *planes.add(i) = memory.add(start).cast() };
    }
    null_mut()
}

extern "C" fn display(_: Ptr, _: Ptr) {
    let mut guard = PICTURE.lock().unwrap();
    let p = &mut *guard;
    let starts = p.planes();
    p.packed.clear();
    for (plane, start) in starts.into_iter().enumerate() {
        let half = if plane == 0 { 1 } else { 2 };
        for row in 0..p.height / half {
            let at = start + row * (p.pitch / half);
            p.packed
                .extend_from_slice(&p.memory[at..at + p.width / half]);
        }
    }
    send(
        wire::FRAME,
        wire::pack(p.width as u32, p.height as u32),
        wire::pack(p.shape.0, p.shape.1),
        &p.packed,
    );
}

/// Controls come through the returned channel. Bytes of the film go to `read`.
fn listen() -> Receiver<(u8, u64)> {
    let (data, received) = channel();
    let _ = DATA.set(Mutex::new(received));
    let (controls, receiver) = channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        loop {
            let Ok(h) = wire::read_header(&mut input) else {
                exit(0); // Teal closed.
            };
            if h.tag == wire::DATA {
                let mut bytes = vec![0; h.len];
                if input.read_exact(&mut bytes).is_err() {
                    exit(0);
                }
                let _ = data.send(bytes);
            } else {
                let _ = controls.send((h.tag, h.a));
            }
        }
    });
    receiver
}

unsafe fn describe(kind: char, list: *const Description, out: &mut String) {
    let mut item = list;
    // SAFETY: a list from VLC ends in null, and is released once after its last use.
    unsafe {
        while let Some(track) = item.as_ref() {
            let name = if track.name.is_null() {
                Default::default()
            } else {
                CStr::from_ptr(track.name).to_string_lossy()
            };
            let name = name.replace(['\r', '\n'], " ");
            let name: String = name.chars().take(80).collect();
            if out.len() + name.len() + 32 < wire::MAX_TRACKS {
                out.push_str(&format!("{kind}\t{}\t{name}\n", track.id));
            }
            item = track.next;
        }
        if !list.is_null() {
            libvlc_track_description_list_release(list);
        }
    }
}

pub fn main() {
    // No Windows error box when a broken film crashes VLC. Teal shows its own message.
    // SAFETY: takes only flags.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    let numbers: Vec<u64> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let [size, start, mut volume] = numbers[..] else {
        return;
    };
    SIZE.store(size, SeqCst);
    let controls = listen();
    let options = OPTIONS.map(|o| CString::new(o).unwrap());
    let options = options.each_ref().map(|o| o.as_ptr());

    // SAFETY: the pointers come from VLC and live until this program ends.
    unsafe {
        let vlc = libvlc_new(options.len() as c_int, options.as_ptr());
        if vlc.is_null() {
            return;
        }
        let media = libvlc_media_new_callbacks(vlc, open, read, seek, close, null_mut());
        if media.is_null() {
            return;
        }
        MEDIA.store(media, SeqCst);
        if start > 0 {
            let option = format!(":start-time={}.{:03}", start / 1000, start % 1000);
            libvlc_media_add_option(media, CString::new(option).unwrap().as_ptr());
        }
        let player = libvlc_media_player_new_from_media(media);
        if player.is_null() {
            return;
        }
        libvlc_video_set_callbacks(player, lock, None, display, null_mut());
        libvlc_video_set_format_callbacks(player, setup, None);
        libvlc_audio_set_volume(player, volume as c_int);
        libvlc_media_player_play(player);

        let mut last_tracks = (0, 0, String::new());
        let mut look_again = Instant::now();
        loop {
            match controls.recv_timeout(Duration::from_millis(50)) {
                Ok((wire::SEEK, to)) => libvlc_media_player_set_time(player, to as i64),
                Ok((wire::PAUSE, on)) => libvlc_media_player_set_pause(player, on as c_int),
                Ok((wire::VOLUME, new)) => volume = new,
                Ok((wire::SOUND, id)) => _ = libvlc_audio_set_track(player, id as c_int),
                Ok((wire::SUBTITLE, id)) => _ = libvlc_video_set_spu(player, id as c_int),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // Only works once the sound has started, so it is repeated until it holds.
            if libvlc_audio_get_volume(player) != volume as c_int {
                libvlc_audio_set_volume(player, volume as c_int);
            }
            let state = libvlc_media_player_get_state(player);
            send(
                wire::TIME,
                libvlc_media_player_get_time(player).max(0) as u64,
                libvlc_media_player_get_length(player).max(0) as u64,
                &[state as u8],
            );
            if state == 6 || state == 7 {
                break;
            }
            if look_again.elapsed() > Duration::from_millis(400) {
                look_again = Instant::now();
                let mut names = String::new();
                describe('A', libvlc_audio_get_track_description(player), &mut names);
                describe('S', libvlc_video_get_spu_description(player), &mut names);
                let tracks = (
                    libvlc_audio_get_track(player),
                    libvlc_video_get_spu(player),
                    names,
                );
                if tracks != last_tracks {
                    let numbers = (tracks.0 as i64 as u64, tracks.1 as i64 as u64);
                    send(wire::TRACKS, numbers.0, numbers.1, tracks.2.as_bytes());
                    last_tracks = tracks;
                }
            }
        }
    }
    exit(0);
}
