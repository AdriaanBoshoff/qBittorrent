//! Stands in for the engine in a browser: the real one runs in Teal, and this asks it every
//! second. It has the same functions, so the interface is the same code in both places.

pub use crate::model::*;
use crate::{
    blocks::{List, Range, Rule, range_name},
    history::now,
    settings::Settings,
    web::{Answer, Ask, BlockChange, BlocksView, Chosen, Folders, Host, Status as PanelStatus},
};
use anyhow::{Result, ensure};
use eframe::egui::{Context, DroppedFileHandle};
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    net::IpAddr,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
};
use wasm_bindgen::{JsCast, closure::Closure};

thread_local! {
    // A page is one thread. The settings need these without having the engine at hand.
    static HOST: RefCell<Host> = RefCell::default();
}

pub fn adapters() -> BTreeMap<String, Vec<IpAddr>> {
    HOST.with_borrow(|h| h.adapters.clone())
}

/// Sends a request to Teal, and gives its answer or a text that says what went wrong.
fn ask<T: serde::de::DeserializeOwned>(
    path: &str,
    body: Option<Vec<u8>>,
    then: impl FnOnce(Result<T, String>) + Send + 'static,
) {
    let mut request = match body {
        Some(body) => ehttp::Request::post(path, body),
        None => ehttp::Request::get(path),
    };
    request.headers = ehttp::Headers::new(&[("X-Teal", "1"), ("Content-Type", "application/json")]);
    // Without this, the browser leaves out the cookie that says who is signed in.
    request.credentials = ehttp::Credentials::SameOrigin;
    ehttp::fetch(request, move |answer| {
        then(match answer {
            Err(_) => Err("Teal can't be reached. Is it still running?".into()),
            Ok(a) if a.status == 401 => {
                // The page then shows its sign-in form.
                if let Some(window) = web_sys::window() {
                    let _ = window.location().reload();
                }
                Err("Sign in again.".into())
            }
            Ok(a) if a.ok => serde_json::from_slice(&a.bytes)
                .map_err(|_| "Teal gave an answer that this page doesn't understand.".into()),
            Ok(a) => Err(serde_json::from_slice::<serde_json::Value>(&a.bytes)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "That did not work.".into())),
        });
    });
}

type Listing = Receiver<Result<Folders, String>>;

fn listing(ctx: &Context, path: &str, body: Option<Vec<u8>>) -> Listing {
    let (tell, answer) = mpsc::channel();
    let ctx = ctx.clone();
    ask(path, body, move |found| {
        let _ = tell.send(found);
        ctx.request_repaint();
    });
    answer
}

/// The folders of the computer that Teal runs on.
pub fn folders(ctx: &Context, path: &str, nearest: bool) -> Listing {
    let nearest = if nearest { "true" } else { "false" };
    let query = serde_urlencoded::to_string([("path", path), ("nearest", nearest)]);
    listing(
        ctx,
        &format!("api/folders?{}", query.unwrap_or_default()),
        None,
    )
}

pub fn create_folder(ctx: &Context, path: &str, name: &str) -> Listing {
    let body = serde_json::json!({ "path": path, "name": name });
    listing(ctx, "api/folders", Some(body.to_string().into_bytes()))
}

/// Lets the user choose a file on their own device.
fn pick(kinds: &str, then: impl FnOnce(String, Vec<u8>) + 'static) -> Option<()> {
    let document = web_sys::window()?.document()?;
    let input = document.create_element("input").ok()?;
    let input: web_sys::HtmlInputElement = input.dyn_into().ok()?;
    input.set_type("file");
    input.set_accept(kinds);
    let own = input.clone();
    let chosen = Closure::once_into_js(move |_: web_sys::Event| {
        let Some(file) = own.files().and_then(|f| f.get(0)) else {
            return;
        };
        wasm_bindgen_futures::spawn_local(async move {
            let read = wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await;
            if let Ok(bytes) = read {
                then(file.name(), js_sys::Uint8Array::new(&bytes).to_vec());
            }
        });
    });
    input.set_onchange(Some(chosen.unchecked_ref()));
    input.click();
    Some(())
}

/// The player needs Teal's own window.
#[derive(Clone)]
pub struct Link;

#[derive(Default)]
struct Inner {
    want: Ask,
    snapshot: Snapshot,
    files: Arc<Vec<FileRow>>,
    settings: Option<Settings>,
    settings_version: u64,
    user: String,
    admin: bool,
    status: PanelStatus,
    /// When Teal was asked last, in the time of the interface.
    asked: Option<f64>,
    waits: bool,
    /// One after the other, so that they arrive in the right order.
    commands: VecDeque<Vec<u8>>,
    sending: bool,
    /// Goes up with Cancel, so that a late answer is not used.
    review: u64,
}

pub struct Engine {
    pub events: Receiver<Event>,
    pub blocks: Arc<Blocks>,
    tell: Sender<Event>,
    inner: Arc<Mutex<Inner>>,
    ctx: Context,
}

#[derive(Serialize)]
enum Sent {
    Command(Command),
    Blocks(BlockChange),
}

impl Engine {
    pub fn start(ctx: Context) -> Self {
        let (tell, events) = mpsc::channel();
        let mut inner = Inner::default();
        inner.want.tab = (js_sys::Math::random() * 4e9) as u64;
        Self {
            events,
            tell,
            blocks: Arc::new(Blocks::default()),
            inner: Arc::new(Mutex::new(inner)),
            ctx,
        }
    }

    /// Asks Teal for news when a second has passed, and gives what is known now.
    pub fn snapshot(&self) -> Snapshot {
        let changes = std::mem::take(&mut *self.blocks.changes.lock().unwrap());
        for change in changes {
            self.queue(&Sent::Blocks(change));
        }
        let time = self.ctx.input(|i| i.time);
        let mut inner = self.inner.lock().unwrap();
        if !inner.waits && !inner.sending && inner.asked.is_none_or(|t| time - t >= 0.95) {
            (inner.waits, inner.asked) = (true, Some(time));
            inner.want.blocks = self.blocks.known();
            let path = match serde_urlencoded::to_string(&inner.want) {
                Ok(query) => format!("api/full?{query}"),
                Err(_) => return inner.snapshot.clone(),
            };
            let (shared, blocks) = (self.inner.clone(), self.blocks.clone());
            let (ctx, tell) = (self.ctx.clone(), self.tell.clone());
            let torrent = inner.want.torrent.clone();
            drop(inner);
            ask::<Answer>(&path, None, move |answer| {
                let mut inner = shared.lock().unwrap();
                inner.waits = false;
                match answer {
                    Ok(answer) => take(&mut inner, answer, torrent, &blocks, &tell),
                    Err(e) => {
                        inner.snapshot.health = Health::Failed(e);
                        inner.snapshot.torrents.clear();
                    }
                }
                drop(inner);
                ctx.request_repaint();
            });
            return self.inner.lock().unwrap().snapshot.clone();
        }
        inner.snapshot.clone()
    }

    /// Which torrent is on the screen. Only that one comes with all details.
    pub fn show(&self, torrent: Option<String>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.want.torrent != torrent {
            (inner.want.torrent, inner.want.files) = (torrent, 0);
            inner.files = Default::default();
            inner.asked = None;
        }
    }

    pub fn status(&self) -> PanelStatus {
        self.inner.lock().unwrap().status.clone()
    }

    pub fn new_settings(&self, seen: &mut u64) -> Option<Settings> {
        let inner = self.inner.lock().unwrap();
        if inner.settings_version == *seen {
            return None;
        }
        *seen = inner.settings_version;
        inner.settings.clone()
    }

    pub fn host(&self) -> Host {
        HOST.with_borrow(Clone::clone)
    }

    /// The name of the user, and whether they may change something.
    pub fn user(&self) -> (String, bool) {
        let inner = self.inner.lock().unwrap();
        (inner.user.clone(), inner.admin)
    }

    pub fn sign_out(&self) {
        ask::<serde_json::Value>("api/logout", Some(b"{}".to_vec()), |_| {
            if let Some(window) = web_sys::window() {
                let _ = window.location().reload();
            }
        });
    }

    pub fn stop(&mut self) {}

    pub fn send(&self, command: Command) {
        let mut inner = self.inner.lock().unwrap();
        match command {
            Command::Watch(torrent) => {
                inner.want.peers = torrent.is_some();
                inner.asked = None;
            }
            Command::WatchPeer(peer) => {
                inner.want.peer = peer;
                inner.asked = None;
            }
            Command::CancelReview => {
                inner.review += 1;
                drop(inner);
                self.queue(&Sent::Command(Command::CancelReview));
            }
            Command::ReviewMagnet(link) => {
                drop(inner);
                self.review(link.trim().as_bytes().to_vec());
            }
            Command::ReviewBytes(bytes) => {
                drop(inner);
                self.review(bytes);
            }
            Command::Add(new) => {
                let chosen = Chosen {
                    download_dir: new.download_dir,
                    folder: new.folder,
                    paths: new.paths,
                    wanted: new.wanted,
                    reuse_files: new.reuse_files,
                };
                let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
                let body = serde_json::to_vec(&chosen).ok();
                ask::<serde_json::Value>("api/full-add", body, move |answer| {
                    let name = answer.map(|v| v["name"].as_str().unwrap_or_default().to_owned());
                    let _ = tell.send(Event::Added(name));
                    ctx.request_repaint();
                });
            }
            command => {
                drop(inner);
                self.queue(&Sent::Command(command));
            }
        }
    }

    fn review(&self, body: Vec<u8>) {
        let mut inner = self.inner.lock().unwrap();
        inner.review += 1;
        let number = inner.review;
        drop(inner);
        let (shared, tell, ctx) = (self.inner.clone(), self.tell.clone(), self.ctx.clone());
        ask("api/full-review", Some(body), move |answer| {
            if shared.lock().unwrap().review == number {
                let _ = tell.send(Event::Reviewed(answer));
                ctx.request_repaint();
            }
        });
    }

    /// Sends a torrent file from the user's own device.
    pub fn choose_file(&self) {
        let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
        pick(".torrent", move |_, bytes| {
            let _ = tell.send(Event::Checking(bytes));
            ctx.request_repaint();
        });
    }

    /// A file that was dropped on the page.
    pub fn take_file(&self, file: DroppedFileHandle) {
        let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            if let Ok(bytes) = file.bytes_async().await {
                let _ = tell.send(Event::Checking(bytes));
                ctx.request_repaint();
            }
        });
    }

    fn queue(&self, what: &Sent) {
        if let Ok(body) = serde_json::to_vec(what) {
            self.inner.lock().unwrap().commands.push_back(body);
            send_next(self.inner.clone(), self.tell.clone(), self.ctx.clone());
        }
    }
}

fn send_next(shared: Arc<Mutex<Inner>>, tell: Sender<Event>, ctx: Context) {
    let mut inner = shared.lock().unwrap();
    if inner.sending {
        return;
    }
    let Some(body) = inner.commands.pop_front() else {
        return;
    };
    inner.sending = true;
    drop(inner);
    ask::<serde_json::Value>("api/command", Some(body), move |answer| {
        let mut inner = shared.lock().unwrap();
        if let Err(e) = answer {
            let _ = tell.send(Event::Problem(e));
            // The window may show settings that Teal refused, so it gets the real ones again.
            (inner.want.settings, inner.settings_version) = (None, 0);
        }
        // The next news show what the command did.
        (inner.sending, inner.asked) = (false, None);
        drop(inner);
        ctx.request_repaint();
        send_next(shared, tell, ctx);
    });
}

fn take(
    inner: &mut Inner,
    mut answer: Answer,
    torrent: Option<String>,
    blocks: &Blocks,
    tell: &Sender<Event>,
) {
    if inner.want.torrent == torrent {
        let shown = answer.snapshot.torrents.iter_mut();
        if let Some(t) = shown.into_iter().find(|t| Some(&t.id) == torrent.as_ref()) {
            if answer.files_mark == inner.want.files {
                t.files = inner.files.clone();
            } else {
                (inner.files, inner.want.files) = (t.files.clone(), answer.files_mark);
            }
        }
    }
    (inner.user, inner.admin, inner.status) = (answer.user, answer.admin, answer.status);
    if let Some((version, settings, host)) = answer.settings {
        (inner.want.settings, inner.settings_version) = (Some(version), version);
        inner.settings = Some(settings);
        HOST.set(host);
    }
    if let Some(view) = answer.blocks {
        blocks.set(view);
    }
    if inner.want.problem.is_none() {
        inner.want.problem = Some(0);
    }
    for (number, text) in answer.problems {
        inner.want.problem = Some(number);
        if !text.is_empty() {
            let _ = tell.send(Event::Problem(text));
        }
    }
    inner.snapshot = answer.snapshot;
}

/// The block lists, as Teal described them. Changes show at once and are sent to Teal.
#[derive(Default)]
pub struct Blocks {
    view: Mutex<Option<BlocksView>>,
    changes: Mutex<Vec<BlockChange>>,
}

impl Blocks {
    fn view<T>(&self, get: impl FnOnce(&mut BlocksView) -> T) -> T {
        get(self.view.lock().unwrap().get_or_insert_default())
    }

    fn known(&self) -> Option<u64> {
        self.view.lock().unwrap().as_ref().map(|v| v.version)
    }

    /// Not while changes wait: they would disappear for a moment.
    fn set(&self, view: BlocksView) {
        if self.changes.lock().unwrap().is_empty() {
            *self.view.lock().unwrap() = Some(view);
        }
    }

    fn change(&self, change: BlockChange) {
        self.changes.lock().unwrap().push(change);
    }

    pub fn problem(&self) -> Option<String> {
        self.view(|v| v.problem.clone())
    }

    pub fn version(&self) -> u64 {
        self.view(|v| v.version)
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.view(|v| v.rules.clone())
    }

    pub fn lists(&self) -> Vec<List> {
        self.view(|v| v.lists.clone())
    }

    pub fn count(&self) -> (usize, usize) {
        self.view(|v| v.count)
    }

    pub fn add(&self, rule: Rule) -> Result<()> {
        ensure!(
            rule.until.is_none_or(|u| u > now()),
            "{} would end at once.",
            range_name((rule.first, rule.last))
        );
        self.view(|v| {
            v.rules
                .retain(|r| (r.first, r.last) != (rule.first, rule.last));
            v.rules.push(rule.clone());
        });
        self.change(BlockChange::Add(rule));
        Ok(())
    }

    pub fn remove(&self, range: Range) -> Result<()> {
        self.view(|v| v.rules.retain(|r| (r.first, r.last) != range));
        self.change(BlockChange::Remove(range));
        Ok(())
    }

    pub fn turn_list(&self, file: &str, on: bool) -> Result<()> {
        self.view(|v| {
            let lists = v.lists.iter_mut().filter(|l| l.file == file);
            lists.for_each(|l| l.on = on);
        });
        self.change(BlockChange::TurnList(file.to_owned(), on));
        Ok(())
    }

    pub fn remove_list(&self, file: &str) -> Result<()> {
        self.view(|v| v.lists.retain(|l| l.file != file));
        self.change(BlockChange::RemoveList(file.to_owned()));
        Ok(())
    }

    /// Sends a list from the user's own device. The result comes back as a text.
    pub fn choose_list(&self, ctx: &Context) -> Receiver<Result<String, String>> {
        let (tell, result) = mpsc::channel();
        let ctx = ctx.clone();
        pick(".p2p,.txt,.gz,.dat,.list", move |name, bytes| {
            let query = serde_urlencoded::to_string([("name", name)]).unwrap_or_default();
            let path = format!("api/blocklist?{query}");
            ask::<serde_json::Value>(&path, Some(bytes), move |answer| {
                let _ = tell.send(answer.map(|v| format!("Imported {} ranges.", v["ranges"])));
                ctx.request_repaint();
            });
        });
        result
    }
}
