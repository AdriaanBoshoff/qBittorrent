//! Gives the player the bytes of one file, also while it is still downloading.

use anyhow::Result;
use librqbit::ManagedTorrent;
use std::{
    io::SeekFrom,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot,
    },
    time::timeout,
};

/// After waiting for a missing part, this much is collected before playback goes
/// on. Otherwise it would stop again right away.
const AHEAD: usize = 8 << 20;
const AHEAD_TIME: Duration = Duration::from_secs(8);

struct Request {
    at: u64,
    len: usize,
    reply: oneshot::Sender<Vec<u8>>,
}

/// The engine's end.
pub struct Requests {
    requests: UnboundedReceiver<Request>,
    closed: oneshot::Receiver<()>,
}

/// Reading stops when this is dropped, also in the middle of waiting for a part.
pub struct Open {
    _closed: oneshot::Sender<()>,
}

/// The player's end. It must not be used on one of the engine's threads.
pub struct Reader(UnboundedSender<Request>);

impl Reader {
    /// Nothing means that the file can't be read any further.
    pub fn read(&self, at: u64, len: usize) -> Vec<u8> {
        let (reply, answer) = oneshot::channel();
        let _ = self.0.send(Request { at, len, reply });
        answer.blocking_recv().unwrap_or_default()
    }
}

pub fn channel() -> (Requests, Reader, Open) {
    let (sender, requests) = unbounded_channel();
    let (open, closed) = oneshot::channel();
    (
        Requests { requests, closed },
        Reader(sender),
        Open { _closed: open },
    )
}

/// Answers requests until the player closes. Only bytes that passed the torrent's
/// checks are given out. Parts that are needed next are downloaded first.
pub async fn serve(torrent: Arc<ManagedTorrent>, file: usize, requests: Requests) {
    let Requests { requests, closed } = requests;
    tokio::select! {
        _ = closed => {}
        _ = answer(torrent, file, requests) => {}
    }
}

async fn answer(
    torrent: Arc<ManagedTorrent>,
    file: usize,
    mut requests: UnboundedReceiver<Request>,
) -> Result<()> {
    let mut stream = torrent.stream(file).await?;
    let mut chunk = vec![0; 256 << 10];
    // The bytes read last, and where they start in the file.
    let (mut start, mut kept) = (0u64, Vec::new());
    while let Some(Request { at, len, reply }) = requests.recv().await {
        if !(start..start + kept.len() as u64).contains(&at) {
            kept.clear();
            start = at;
            stream.seek(SeekFrom::Start(at)).await?;
            let (mut waited, mut first) = (false, None);
            loop {
                // Also asks again now and then, in case the torrent was paused in between.
                match timeout(Duration::from_millis(250), stream.read(&mut chunk)).await {
                    Err(_) => waited = true,
                    Ok(read) => {
                        let read = read?;
                        if read == 0 {
                            break;
                        }
                        kept.extend_from_slice(&chunk[..read]);
                        first.get_or_insert_with(Instant::now);
                    }
                }
                let long = first.is_some_and(|f| f.elapsed() > AHEAD_TIME);
                if !kept.is_empty() && (!waited || long || kept.len() >= AHEAD) {
                    break;
                }
            }
        }
        let from = (at - start) as usize;
        let to = kept.len().min(from + len);
        let _ = reply.send(kept[from..to].to_vec());
    }
    Ok(())
}
