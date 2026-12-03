use crate::browser::{Browser, Ev, Mode};
use crate::config::Config;
use crate::lrclib::{Rec, Ver};
use crate::spotify::{Spotify, Track};
use crate::tags::{self, Field, Tags};
use crate::ytmusic::{self, Item, Progress};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use image::DynamicImage;
use ratatui::widgets::ListState;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(PartialEq, Clone, Copy)]
pub enum Screen { Browser, Search, Compare, Lyrics, LyricsReview, Download }
/// Top-level pages, switched with the number keys. Tagging flows return to the one they started from.
#[derive(PartialEq, Clone, Copy)]
pub enum Tab { Files, Download }
#[derive(PartialEq, Clone, Copy)]
pub enum Focus { Input, Results }

pub enum Msg {
    Search(u64, Result<Vec<Track>, String>),
    Preview(String, Option<DynamicImage>),
    Saved(Result<PathBuf, String>),
    LyricSearch(u64, Result<Vec<Rec>, String>),
    LyricSaved(Result<(), String>),
    LyricsLoaded(PathBuf, Result<(Tags, String, Option<DynamicImage>), String>),
    Peek(PathBuf, Option<(Tags, usize, Option<(DynamicImage, (u32, u32))>)>),
    Best(String, Result<(Vec<u8>, DynamicImage), String>),
    YtSearch(u64, Result<Vec<Item>, String>),
    DlProgress(Progress),
    /// Downloaded file, plus a warning when tagging it failed.
    DlDone(Result<(PathBuf, Option<String>), String>),
}

/// Tab 2: YouTube Music search and download.
pub struct Dl {
    pub query: Input,
    pub focus: Focus,
    pub results: Vec<Item>,
    pub list: ListState,
    pub searching: bool,
    pub searched: bool,
    pub job: Option<Job>,
    /// Result waiting for a y/n before it is downloaded.
    pub confirm: Option<Item>,
    /// What to do with the file that was just downloaded.
    pub menu: Option<DlMenu>,
}

impl Dl {
    pub fn selected(&self) -> Option<&Item> { self.list.selected().and_then(|i| self.results.get(i)) }
}

pub struct Job {
    pub item: Item,
    pub stem: String,
    pub started: std::time::Instant,
    pub progress: Option<f64>,
    pub stage: &'static str,
    handle: ytmusic::Handle,
}

pub const DL_ACTIONS: [&str; 3] = ["Tag from Spotify", "Tag lyrics from LRCLIB", "Cancel"];

pub struct DlMenu {
    pub path: PathBuf,
    pub list: ListState,
    /// Saved from the Spotify / LRCLIB flows, shown as ticks.
    pub tagged: bool,
    pub lyrics: bool,
}

#[derive(Default, Clone)]
pub struct Input { pub text: String, pub cur: usize }

impl Input {
    pub fn new(s: &str) -> Self { Self { text: s.to_string(), cur: s.chars().count() } }
    fn byte(&self, ci: usize) -> usize {
        self.text.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(self.text.len())
    }
    pub fn key(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let len = self.text.chars().count();
        match k.code {
            KeyCode::Char('u') if ctrl => { self.text.drain(..self.byte(self.cur)); self.cur = 0; }
            KeyCode::Char('w') if ctrl => {
                let chars: Vec<char> = self.text.chars().collect();
                let mut i = self.cur;
                while i > 0 && chars[i - 1] == ' ' { i -= 1; }
                while i > 0 && chars[i - 1] != ' ' { i -= 1; }
                let (a, b) = (self.byte(i), self.byte(self.cur));
                self.text.drain(a..b);
                self.cur = i;
            }
            KeyCode::Char('a') if ctrl => self.cur = 0,
            KeyCode::Char('e') if ctrl => self.cur = len,
            KeyCode::Char(c) if !ctrl => { let b = self.byte(self.cur); self.text.insert(b, c); self.cur += 1; }
            KeyCode::Backspace if self.cur > 0 => {
                let (a, b) = (self.byte(self.cur - 1), self.byte(self.cur));
                self.text.drain(a..b);
                self.cur -= 1;
            }
            KeyCode::Delete if self.cur < len => {
                let (a, b) = (self.byte(self.cur), self.byte(self.cur + 1));
                self.text.drain(a..b);
            }
            KeyCode::Left => self.cur = self.cur.saturating_sub(1),
            KeyCode::Right => self.cur = (self.cur + 1).min(len),
            KeyCode::Home => self.cur = 0,
            KeyCode::End => self.cur = len,
            _ => return false,
        }
        true
    }
}

/// Number of selectable rows in the compare view: 9 tag fields + the cover.
pub const COVER_ROW: usize = 9;
/// Rows in the left column of the compare grid; the rest are in the right one.
pub const LEFT_ROWS: usize = 5;
/// Button "rows" below the grid in the review view.
/// Full-width filename row under the grid.
pub const FILE_ROW: usize = 10;
pub const SAVE_BTN: usize = 11;
pub const CANCEL_BTN: usize = 12;
/// "Use ARTIST - TITLE" button at the right end of the filename row.
pub const FORMAT_BTN: usize = 13;

impl Compare {
    /// Filename currently equals the standard "ALBUM ARTIST - TITLE.ext".
    pub fn is_standard(&self) -> bool { self.filename == standard_name(self) }

    /// On: remember the current name and switch to the standard one. Off: restore it.
    pub fn toggle_standard(&mut self) {
        if self.is_standard() {
            self.filename = std::mem::take(&mut self.prev_filename);
        } else {
            self.prev_filename = self.filename.clone();
            self.filename = standard_name(self);
        }
    }
    /// Cover is wanted but hasn't finished downloading yet.
    pub fn cover_pending(&self) -> bool { self.apply_cover && self.cover_bytes.is_none() && self.cover_err.is_none() }
}

pub struct Compare {
    pub track: Track,
    pub spotify: Tags,
    pub new: Tags,
    pub edited: [bool; 9],
    pub sel: usize,
    pub editing: Option<Input>,
    /// Set while the file is being written (drives the progress overlay).
    pub saving: Option<std::time::Instant>,
    /// y/n popup shown before writing.
    pub confirm: bool,
    /// Last grid row selected, so ↑ from the filename row returns to the same column.
    pub last_grid: usize,
    pub apply_cover: bool,
    pub filename: String,
    pub orig_filename: String,
    /// Name to restore when the standard-name toggle is switched off.
    pub prev_filename: String,
    pub cover_bytes: Option<Vec<u8>>,
    pub cover_dims: Option<(u32, u32)>,
    pub cover_proto: Option<StatefulProtocol>,
    pub cover_err: Option<String>,
}

/// "Tag lyrics from LRCLIB" flow: search page, then a review page.
pub struct Lyr {
    pub query: Input,
    pub focus: Focus,
    pub results: Vec<Rec>,
    pub list: ListState,
    pub searching: bool,
    pub searched: bool,
    /// Lyrics already embedded in the file.
    pub current: String,
    pub local_ms: u64,
    pub review: Option<LyrReview>,
}

/// The single focused element of the lyrics review page.
#[derive(PartialEq, Clone, Copy)]
pub enum RFocus { Current, New, Buttons }

pub struct LyrReview {
    pub rec: Rec,
    /// Which version of the record is shown/saved.
    pub ver: Ver,
    pub focus: RFocus,
    /// Pane to return to when leaving the buttons.
    pub last_pane: RFocus,
    /// 0 = Save, 1 = Cancel.
    pub sel: usize,
    pub confirm: bool,
    pub saving: Option<std::time::Instant>,
    pub scroll_cur: usize,
    pub scroll_new: usize,
    /// Visible text rows per pane (set while drawing) — scrolling stops when everything fits.
    pub view_h: usize,
    pub new_text: String,
}

impl LyrReview {
    pub fn text(&self) -> &str { &self.new_text }
    pub fn set_ver(&mut self, v: Ver) {
        self.ver = v;
        self.new_text = self.rec.text_of(v);
        self.scroll_new = 0;
    }
}

/// What the browser's side panel shows for the song under the cursor.
pub struct Peek {
    pub path: PathBuf,
    pub tags: Tags,
    pub cover_len: usize,
    pub dims: Option<(u32, u32)>,
    pub proto: Option<StatefulProtocol>,
}

pub struct App {
    pub spotify: Arc<Spotify>,
    pub picker: Picker,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub screen: Screen,
    pub br: Browser,

    pub path: Option<PathBuf>,
    pub current: Tags,
    pub current_proto: Option<StatefulProtocol>,
    pub current_dims: Option<(u32, u32)>,

    pub query: Input,
    pub focus: Focus,
    pub results: Vec<Track>,
    pub list: ListState,
    pub searching: bool,
    search_seq: u64,
    pub searched: bool,
    pub previews: HashMap<String, StatefulProtocol>,
    pending: HashSet<String>,

    pub peek: Option<Peek>,
    peek_pending: Option<PathBuf>,
    pub cmp: Option<Compare>,
    pub lyr: Option<Lyr>,
    lyr_seq: u64,
    /// Last lyrics version the user chose; applied to the next review when available.
    pub lyr_ver: Ver,
    /// A background file read in progress (file name, started) — drives the loading overlay.
    pub loading: Option<(String, std::time::Instant)>,
    pub status: Option<(String, bool)>,
    pub tick: usize,
    pub quit: bool,

    pub tab: Tab,
    pub dl: Dl,
    dl_seq: u64,
    pub music_dir: PathBuf,
}

impl App {
    pub fn new(cfg: Config, picker: Picker, start: Option<PathBuf>) -> Self {
        let (tx, rx) = channel();
        Self {
            spotify: Arc::new(Spotify::new(cfg.spotify_client_id.clone(), cfg.spotify_client_secret.clone())),
            picker, tx, rx,
            screen: Screen::Browser, br: Browser::new(start.unwrap_or_else(|| cfg.music_dir()), cfg.music_dir()),
            path: None, current: Tags::default(), current_proto: None, current_dims: None,
            query: Input::default(), focus: Focus::Input, results: vec![], list: ListState::default(),
            searching: false, search_seq: 0, searched: false,
            previews: HashMap::new(), pending: HashSet::new(),
            peek: None, peek_pending: None,
            cmp: None, lyr: None, lyr_seq: 0, lyr_ver: Ver::Synced, loading: None, status: None, tick: 0, quit: false,
            tab: Tab::Files,
            dl: Dl { query: Input::default(), focus: Focus::Input, results: vec![], list: ListState::default(), searching: false, searched: false, job: None, confirm: None, menu: None },
            dl_seq: 0, music_dir: cfg.music_dir(),
        }
    }

    pub fn ok(&mut self, s: impl Into<String>) { self.status = Some((s.into(), false)); }
    pub fn err(&mut self, s: impl Into<String>) { self.status = Some((s.into(), true)); }

    // ---------- background messages ----------
    pub fn pump(&mut self) {
        self.br.poll_meta();
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Search(seq, r) if seq == self.search_seq => {
                    self.searching = false;
                    self.searched = true;
                    match r {
                        Ok(t) => {
                            self.list.select(if t.is_empty() { None } else { Some(0) });
                            if t.is_empty() { self.err("No results — try a simpler query"); } else { self.status = None; }
                            self.results = t;
                            if !self.results.is_empty() { self.focus = Focus::Results; }
                            self.ensure_preview();
                        }
                        Err(e) => self.err(e),
                    }
                }
                Msg::Saved(r) => match r {
                    Ok(new_path) => {
                        let name = file_name(Some(&new_path));
                        self.path = Some(new_path);
                        self.cmp = None;
                        if let Some(m) = self.dl.menu.as_mut().filter(|_| self.tab == Tab::Download) { m.tagged = true; }
                        self.return_home(Some(name.clone()));
                        self.ok(format!("Saved ✓  {name}"));
                    }
                    Err(e) => {
                        if let Some(c) = self.cmp.as_mut() { c.saving = None; }
                        self.err(format!("Write failed: {e}"));
                    }
                },
                Msg::LyricSearch(seq, r) if seq == self.lyr_seq => {
                    let mut msg = None;
                    if let Some(l) = self.lyr.as_mut() {
                        l.searching = false;
                        l.searched = true;
                        match r {
                            Ok(t) => {
                                l.list.select(if t.is_empty() { None } else { Some(0) });
                                if t.is_empty() { msg = Some("No results — try a simpler query".to_string()); }
                                l.results = t;
                                if !l.results.is_empty() { l.focus = Focus::Results; }
                            }
                            Err(e) => msg = Some(e),
                        }
                    }
                    match msg { Some(m) => self.err(m), None => self.status = None }
                }
                Msg::LyricSearch(..) => {}
                Msg::LyricsLoaded(path, r) => {
                    self.loading = None;
                    match r {
                        Ok((t, current, img)) => self.open_lyrics(path, t, current, img),
                        Err(e) => { self.screen = self.home_screen(); self.err(format!("Couldn't read tags: {e}")); }
                    }
                }
                Msg::LyricSaved(r) => match r {
                    Ok(()) => {
                        let name = file_name(self.path.as_deref());
                        self.lyr = None;
                        if let Some(m) = self.dl.menu.as_mut().filter(|_| self.tab == Tab::Download) { m.lyrics = true; }
                        self.return_home(Some(name.clone()));
                        self.ok(format!("Lyrics saved ✓  {name}"));
                    }
                    Err(e) => {
                        if let Some(rv) = self.lyr.as_mut().and_then(|l| l.review.as_mut()) { rv.saving = None; }
                        self.err(format!("Write failed: {e}"));
                    }
                },
                Msg::Peek(path, r) => {
                    self.peek_pending = None;
                    let (tags, cover_len, img) = r.unwrap_or_default();
                    let dims = img.as_ref().map(|(_, d)| *d);
                    let proto = img.map(|(i, _)| self.picker.new_resize_protocol(i));
                    self.peek = Some(Peek { path, tags, cover_len, dims, proto });
                }
                Msg::Search(..) => {}
                Msg::Preview(url, img) => {
                    self.pending.remove(&url);
                    if let Some(img) = img { self.previews.insert(url, self.picker.new_resize_protocol(img)); }
                }
                Msg::YtSearch(seq, r) if seq == self.dl_seq => {
                    self.dl.searching = false;
                    self.dl.searched = true;
                    match r {
                        Ok(t) => {
                            self.dl.list.select(if t.is_empty() { None } else { Some(0) });
                            if t.is_empty() { self.err("No results — try a simpler query"); } else { self.status = None; }
                            if !t.is_empty() { self.dl.focus = Focus::Results; }
                            self.dl.results = t;
                            self.ensure_dl_thumb();
                        }
                        Err(e) => self.err(e),
                    }
                }
                Msg::YtSearch(..) => {}
                Msg::DlProgress(p) => if let Some(j) = self.dl.job.as_mut() {
                    match p {
                        Progress::Fraction(f) => { j.progress = Some(f); j.stage = "Downloading best audio…"; }
                        Progress::Converting => { j.progress = Some(1.0); j.stage = "Converting to MP3 (320 kbps)…"; }
                        Progress::Tagging => { j.progress = Some(1.0); j.stage = "Writing tags & cover art…"; }
                    }
                },
                Msg::DlDone(r) => {
                    self.dl.job = None;
                    let top = matches!(self.screen, Screen::Browser | Screen::Download);
                    match r {
                        Ok((path, warn)) => {
                            let name = file_name(Some(&path));
                            let mut list = ListState::default();
                            list.select(Some(0));
                            self.dl.menu = Some(DlMenu { path, list, tagged: false, lyrics: false });
                            self.peek = None;
                            self.br.reload(None);
                            if let Some(w) = warn { self.err(w); }
                            else if self.screen == Screen::Download { self.ok(format!("Downloaded ✓  {name}")); }
                            else if top { self.ok(format!("Downloaded ✓  {name} — press 2 to tag it")); }
                        }
                        Err(e) if e == "cancelled" => if top { self.ok("Download cancelled") },
                        Err(e) => if top { self.err(format!("Download failed: {e}")) },
                    }
                }
                Msg::Best(url, r) => {
                    let picker = &self.picker;
                    if let Some(c) = self.cmp.as_mut().filter(|c| c.track.cover_url.as_deref() == Some(&url)) {
                        match r {
                            Ok((bytes, img)) => {
                                c.cover_dims = Some((img.width(), img.height()));
                                c.cover_proto = Some(picker.new_resize_protocol(img));
                                c.cover_bytes = Some(bytes);
                            }
                            Err(e) => { c.cover_err = Some(e); c.apply_cover = false; }
                        }
                    }
                }
            }
        }
    }

    /// Keep the clean layout's side panel on the song under the cursor.
    /// One read in flight at a time, always for the latest selection.
    pub fn update_peek(&mut self) {
        if self.screen != Screen::Browser || self.br.layout != crate::browser::Layout::Clean || self.peek_pending.is_some() { return; }
        let Some(e) = self.br.selected().filter(|e| e.audio) else { return };
        if self.peek.as_ref().is_some_and(|p| p.path == e.path) { return; }
        let path = e.path.clone();
        self.peek_pending = Some(path.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = tags::read(&path).ok().map(|mut t| {
                let len = t.cover.as_ref().map_or(0, |c| c.len());
                let img = t.cover.take().and_then(|b| image::load_from_memory(&b).ok())
                    .map(|i| { let d = (i.width(), i.height()); (i.thumbnail(800, 800), d) });
                (t, len, img)
            });
            let _ = tx.send(Msg::Peek(path, r));
        });
    }

    pub fn selected_track(&self) -> Option<&Track> {
        self.list.selected().and_then(|i| self.results.get(i))
    }

    fn ensure_preview(&mut self) {
        if let Some(url) = self.selected_track().and_then(|t| t.cover_url.clone()) { self.fetch_thumb(url); }
    }

    fn ensure_dl_thumb(&mut self) {
        if let Some(url) = self.dl.selected().and_then(|t| t.thumb.clone()) { self.fetch_thumb(url); }
    }

    /// Download and decode a small cover into `previews`, once per URL.
    fn fetch_thumb(&mut self, url: String) {
        if self.previews.contains_key(&url) || !self.pending.insert(url.clone()) { return; }
        let (sp, tx) = (self.spotify.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let img = sp.download(&url).ok().and_then(|b| image::load_from_memory(&b).ok());
            let _ = tx.send(Msg::Preview(url, img));
        });
    }

    // ---------- keys ----------
    pub fn key(&mut self, k: KeyEvent) {
        if self.loading.is_some() {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') { self.quit = true; }
            return;
        }
        // Don't let anything interrupt a write in progress.
        if self.cmp.as_ref().is_some_and(|c| c.saving.is_some()) { return; }
        if self.lyr.as_ref().and_then(|l| l.review.as_ref()).is_some_and(|r| r.saving.is_some()) { return; }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match self.screen {
            Screen::Browser => self.key_browser(k),
            Screen::Search => self.key_search(k),
            Screen::Compare => self.key_compare(k),
            Screen::Lyrics => self.key_lyrics(k),
            Screen::LyricsReview => self.key_lyric_review(k),
            Screen::Download => self.key_download(k),
        }
    }

    /// Kill a running download (and remove its partial files) before exiting.
    pub fn shutdown(&mut self) {
        if let Some(j) = self.dl.job.take() { j.handle.cancel(); }
    }

    fn home_screen(&self) -> Screen {
        match self.tab { Tab::Files => Screen::Browser, Tab::Download => Screen::Download }
    }

    fn switch_tab(&mut self, t: Tab) {
        self.tab = t;
        self.status = None;
        self.screen = self.home_screen();
        if t == Tab::Download && self.dl.results.is_empty() { self.dl.focus = Focus::Input; }
    }

    /// Leave a tagging flow for the tab it started from. Coming back to tab 2 shows the
    /// post-download menu again (for the possibly renamed file) so the other option can be used.
    fn return_home(&mut self, select: Option<String>) {
        self.peek = None;
        self.screen = self.home_screen();
        self.br.reload(select);
        if let (Tab::Download, Some(m), Some(p)) = (self.tab, self.dl.menu.as_mut(), self.path.clone()) {
            m.path = p;
            m.list.select(Some(if !m.tagged { 0 } else if !m.lyrics { 1 } else { 2 }));
        }
    }

    // ---------- tab 2: YouTube Music ----------
    fn key_download(&mut self, k: KeyEvent) {
        let dl = &mut self.dl;
        // 2 again: back to the search box (closing the confirm prompt or post-download menu).
        // Typing in the box keeps the digit; a running download keeps its overlay.
        if k.code == KeyCode::Char('2') && dl.job.is_none() && (dl.focus != Focus::Input || dl.menu.is_some() || dl.confirm.is_some()) {
            dl.menu = None;
            dl.confirm = None;
            dl.focus = Focus::Input;
            self.status = None;
            return;
        }
        if dl.confirm.is_some() {
            match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    if let Some(item) = dl.confirm.take() { self.start_download(item); }
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => dl.confirm = None,
                _ => {}
            }
            return;
        }
        if let Some(m) = dl.menu.as_mut() {
            let cur = m.list.selected().unwrap_or(0);
            match k.code {
                KeyCode::Down | KeyCode::Char('j') => m.list.select(Some((cur + 1).min(DL_ACTIONS.len() - 1))),
                KeyCode::Up | KeyCode::Char('k') => m.list.select(Some(cur.saturating_sub(1))),
                KeyCode::Esc | KeyCode::Char('q') => { dl.menu = None; self.status = None; }
                KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                    let path = m.path.clone();
                    match cur {
                        0 => self.load_song(path),
                        1 => self.load_lyrics(path),
                        _ => { dl.menu = None; self.status = None; }
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(j) = dl.job.as_ref() {
            match k.code {
                KeyCode::Char('x') if j.progress.is_none_or(|p| p < 1.0) => { j.handle.cancel(); }
                KeyCode::Char('1') => self.switch_tab(Tab::Files),
                _ => {}
            }
            return;
        }
        match dl.focus {
            Focus::Input => match k.code {
                KeyCode::Enter => self.dl_search(),
                KeyCode::Esc => { dl.focus = Focus::Results; self.status = None; }
                KeyCode::Down | KeyCode::Tab if !dl.results.is_empty() => dl.focus = Focus::Results,
                _ => { dl.query.key(&k); }
            },
            Focus::Results => {
                self.status = None;
                let (cur, n) = (dl.list.selected().unwrap_or(0), dl.results.len());
                match k.code {
                    KeyCode::Char('1') => self.switch_tab(Tab::Files),
                    KeyCode::Char('q') => self.quit = true,
                    KeyCode::Esc | KeyCode::Tab | KeyCode::Char('/') | KeyCode::Char('i') => dl.focus = Focus::Input,
                    KeyCode::Up | KeyCode::Char('k') if n > 0 => dl.list.select(Some(cur.saturating_sub(1))),
                    KeyCode::Down | KeyCode::Char('j') if n > 0 => dl.list.select(Some((cur + 1).min(n - 1))),
                    KeyCode::PageUp if n > 0 => dl.list.select(Some(cur.saturating_sub(10))),
                    KeyCode::PageDown if n > 0 => dl.list.select(Some((cur + 10).min(n - 1))),
                    KeyCode::Home | KeyCode::Char('g') if n > 0 => dl.list.select(Some(0)),
                    KeyCode::End | KeyCode::Char('G') if n > 0 => dl.list.select(Some(n - 1)),
                    KeyCode::Enter => self.ask_download(),
                    _ => {}
                }
                self.ensure_dl_thumb();
            }
        }
    }

    fn dl_search(&mut self) {
        let q = self.dl.query.text.trim().to_string();
        if q.is_empty() { return; }
        self.dl_seq += 1;
        let seq = self.dl_seq;
        self.dl.searching = true;
        self.status = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = ytmusic::search(&q).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::YtSearch(seq, r));
        });
    }

    /// yt-dlp on a worker thread, then basic tags + cover so the file looks right in the browser.
    /// Check the selected result can be saved, then ask before downloading it.
    fn ask_download(&mut self) {
        let Some(item) = self.dl.selected().cloned() else { return };
        let stem = item.file_stem();
        if stem.is_empty() { return self.err("Can't make a file name from this title"); }
        if let Some(p) = ytmusic::existing(&self.music_dir, &stem) {
            return self.err(format!("Already in your music folder: {}", file_name(Some(&p))));
        }
        self.dl.confirm = Some(item);
    }

    fn start_download(&mut self, item: Item) {
        let dir = self.music_dir.clone();
        let stem = item.file_stem();
        let handle = ytmusic::Handle::default();
        self.dl.job = Some(Job { item: item.clone(), stem: stem.clone(), started: std::time::Instant::now(), progress: None, stage: "Starting yt-dlp…", handle: handle.clone() });
        self.status = None;
        let (sp, tx) = (self.spotify.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let ptx = tx.clone();
            let r = ytmusic::download(&item, &dir, &stem, &handle, |p| { let _ = ptx.send(Msg::DlProgress(p)); })
                .map_err(|e| format!("{e:#}"))
                .and_then(|d| {
                    if d.path.as_os_str().is_empty() || !d.path.exists() { return Err("yt-dlp didn't report the saved file".to_string()); }
                    let _ = tx.send(Msg::DlProgress(Progress::Tagging));
                    let mut t = Tags::default();
                    t.set(Field::Title, item.title.clone());
                    t.set(Field::Artist, item.artists.join(", "));
                    t.set(Field::Album, if d.album.is_empty() { item.album.clone() } else { d.album.clone() });
                    if item.kind == ytmusic::Kind::Song { t.set(Field::Year, d.year.clone()); }
                    let ok_img = |b: Vec<u8>| image::guess_format(&b).is_ok().then_some(b);
                    let cover = item.cover_hi.as_deref().and_then(|u| sp.download(u).ok()).and_then(ok_img)
                        .or_else(|| item.thumb.as_deref().and_then(|u| sp.download(u).ok()).and_then(ok_img));
                    let warn = tags::write(&d.path, &t, cover.as_deref()).err().map(|e| format!("Downloaded, but writing tags failed: {e:#}"));
                    Ok((d.path, warn))
                });
            let _ = tx.send(Msg::DlDone(r));
        });
    }

    fn key_browser(&mut self, k: KeyEvent) {
        self.status = None;
        if k.code == KeyCode::Char('2') && self.br.popup.is_none() && matches!(self.br.mode, Mode::Normal) {
            return self.switch_tab(Tab::Download);
        }
        // a refresh means tags may have changed on disk
        if matches!(k.code, KeyCode::Char('u') | KeyCode::Char('r')) { self.peek = None; }
        match self.br.key(k) {
            Ev::None => {}
            Ev::Quit => self.quit = true,
            Ev::Tag(p) => self.load_song(p),
            Ev::Lyrics(p) => self.load_lyrics(p),
            Ev::Status(m) => self.err(m),
            Ev::Info(m) => self.ok(m),
        }
    }

    fn back_to_browser(&mut self) {
        self.status = None;
        self.return_home(None);
    }

    /// Read the file on a worker thread (tags, embedded lyrics, cover decode can be slow
    /// on big files), then open the LRCLIB page from `Msg::LyricsLoaded`.
    fn load_lyrics(&mut self, path: PathBuf) {
        self.loading = Some((file_name(Some(&path)), std::time::Instant::now()));
        self.lyr = None;
        self.status = None;
        // leave the browser at once so its cover image isn't drawn over
        self.screen = Screen::Lyrics;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = tags::read(&path).map_err(|e| format!("{e:#}")).map(|t| {
                let img = t.cover.as_ref().and_then(|b| image::load_from_memory(b).ok());
                (t, tags::read_lyrics(&path).unwrap_or_default(), img)
            });
            let _ = tx.send(Msg::LyricsLoaded(path, r));
        });
    }

    fn open_lyrics(&mut self, path: PathBuf, t: Tags, current: String, img: Option<DynamicImage>) {
        let q = if t.get(Field::Title).is_empty() {
            path.file_stem().map(|s| s.to_string_lossy().replace(" - ", " ").replace('_', " ")).unwrap_or_default()
        } else {
            format!("{} {}", t.get(Field::Title), t.get(Field::Artist)).trim().to_string()
        };
        self.current_dims = img.as_ref().map(|i| (i.width(), i.height()));
        self.current_proto = img.map(|i| self.picker.new_resize_protocol(i));
        let local_ms = t.duration_ms;
        self.current = t;
        self.lyr = Some(Lyr {
            query: Input::new(&q), focus: Focus::Input, results: vec![], list: ListState::default(),
            searching: false, searched: false, current, local_ms, review: None,
        });
        self.path = Some(path);
        self.status = None;
        self.screen = Screen::Lyrics;
        self.lyric_search();
    }

    fn lyric_search(&mut self) {
        let Some(l) = self.lyr.as_mut() else { return };
        let q = l.query.text.trim().to_string();
        if q.is_empty() { return; }
        self.lyr_seq += 1;
        let (seq, local_ms) = (self.lyr_seq, l.local_ms);
        l.searching = true;
        self.status = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = crate::lrclib::search(&q, local_ms).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::LyricSearch(seq, r));
        });
    }

    fn key_lyrics(&mut self, k: KeyEvent) {
        enum Act { None, Back, Search, Pick }
        let mut act = Act::None;
        {
            let Some(l) = self.lyr.as_mut() else { return };
            match l.focus {
                Focus::Input => match k.code {
                    KeyCode::Esc => act = Act::Back,
                    KeyCode::Enter => act = Act::Search,
                    KeyCode::Down | KeyCode::Tab if !l.results.is_empty() => l.focus = Focus::Results,
                    _ => { l.query.key(&k); }
                },
                Focus::Results => {
                    let cur = l.list.selected().unwrap_or(0);
                    match k.code {
                        KeyCode::Esc | KeyCode::Tab | KeyCode::Char('/') => l.focus = Focus::Input,
                        KeyCode::Up | KeyCode::Char('k') => l.list.select(Some(cur.saturating_sub(1))),
                        KeyCode::Down | KeyCode::Char('j') => l.list.select(Some((cur + 1).min(l.results.len() - 1))),
                        KeyCode::Enter => act = Act::Pick,
                        _ => {}
                    }
                }
            }
        }
        match act {
            Act::Back => { self.lyr = None; self.back_to_browser(); }
            Act::Search => self.lyric_search(),
            Act::Pick => self.open_lyric_review(),
            Act::None => {}
        }
    }

    fn open_lyric_review(&mut self) {
        let Some(l) = self.lyr.as_mut() else { return };
        let Some(rec) = l.list.selected().and_then(|i| l.results.get(i)).cloned() else { return };
        if !rec.has_any() {
            self.err(if rec.instrumental { "That track is instrumental — no lyrics" } else { "No lyrics for this result" });
            return;
        }
        let ver = rec.pick(self.lyr_ver);
        let new_text = rec.text_of(ver);
        l.review = Some(LyrReview {
            rec, ver, focus: RFocus::New, last_pane: RFocus::New, sel: 0, confirm: false, saving: None,
            scroll_cur: 0, scroll_new: 0, view_h: 0, new_text,
        });
        self.status = None;
        self.screen = Screen::LyricsReview;
    }

    fn key_lyric_review(&mut self, k: KeyEvent) {
        enum Act { None, Save, Cancel, Back }
        let mut act = Act::None;
        let mut warn = None;
        {
            let Some(l) = self.lyr.as_mut() else { return };
            let Some(r) = l.review.as_mut() else { return };
            let n_lines = |s: &str| s.lines().count();
            let same = r.text().trim() == l.current.trim();
            if r.confirm {
                match k.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => { r.confirm = false; act = Act::Save; }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => r.confirm = false,
                    _ => {}
                }
            } else if k.code == KeyCode::Esc {
                act = Act::Back;
            } else if matches!(k.code, KeyCode::Tab | KeyCode::Char('t')) {
                if r.rec.versions().len() > 1 {
                    let v = r.rec.next_ver(r.ver);
                    r.set_ver(v);
                    self.lyr_ver = v;
                } else { warn = Some("Only one version of these lyrics is available"); }
            } else if r.focus == RFocus::Buttons {
                match k.code {
                    KeyCode::Left | KeyCode::Right | KeyCode::Char('h') | KeyCode::Char('l') => r.sel = 1 - r.sel,
                    KeyCode::Up | KeyCode::Char('k') => r.focus = r.last_pane,
                    KeyCode::Enter | KeyCode::Char(' ') if r.sel == 1 => act = Act::Cancel,
                    KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('s') => {
                        if same { warn = Some("Nothing to save — file already has these lyrics"); } else { r.confirm = true; }
                    }
                    _ => {}
                }
            } else {
                {
                    let (total, scroll) = if r.focus == RFocus::Current { (n_lines(&l.current), &mut r.scroll_cur) } else { (n_lines(&r.new_text), &mut r.scroll_new) };
                    let max = total.saturating_sub(r.view_h.max(1));
                    match k.code {
                        KeyCode::Char('K') => *scroll = scroll.saturating_sub(1),
                        KeyCode::Char('J') => *scroll = (*scroll + 1).min(max),
                        KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                        KeyCode::PageDown => *scroll = (*scroll + 10).min(max),
                        KeyCode::Home | KeyCode::Char('g') => *scroll = 0,
                        KeyCode::End | KeyCode::Char('G') => *scroll = max,
                        KeyCode::Left | KeyCode::Char('h') => { r.focus = RFocus::Current; r.last_pane = r.focus; }
                        KeyCode::Right | KeyCode::Char('l') => { r.focus = RFocus::New; r.last_pane = r.focus; }
                        KeyCode::Down | KeyCode::Char('j') => { r.last_pane = r.focus; r.focus = RFocus::Buttons; }
                        KeyCode::Char('s') => {
                            if same { warn = Some("Nothing to save — file already has these lyrics"); } else { r.confirm = true; }
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(w) = warn { self.err(w); }
        match act {
            Act::Save => self.save_lyrics(),
            Act::Back => { if let Some(l) = self.lyr.as_mut() { l.review = None; } self.status = None; self.screen = Screen::Lyrics; }
            Act::Cancel => { self.lyr = None; self.back_to_browser(); }
            Act::None => {}
        }
    }

    /// Write on a worker thread (big files are rewritten in full).
    fn save_lyrics(&mut self) {
        let (Some(r), Some(path)) = (self.lyr.as_mut().and_then(|l| l.review.as_mut()), self.path.clone()) else { return };
        let (main, plain) = match r.ver {
            Ver::Both => (r.rec.synced.trim_end().to_string(), Some(r.rec.plain.trim().to_string())),
            v => (r.rec.text_of(v), None),
        };
        r.saving = Some(std::time::Instant::now());
        self.status = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = tags::write_lyrics(&path, &main, plain.as_deref()).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::LyricSaved(res));
        });
    }

    pub fn load_song(&mut self, path: PathBuf) {
        match tags::read(&path) {
            Ok(t) => {
                self.current_dims = None;
                self.current_proto = t.cover.as_ref().and_then(|b| image::load_from_memory(b).ok()).map(|img| {
                    self.current_dims = Some((img.width(), img.height()));
                    self.picker.new_resize_protocol(img)
                });
                let q = if t.get(Field::Title).is_empty() {
                    path.file_stem().map(|s| s.to_string_lossy().replace(" - ", " ").replace('_', " ")).unwrap_or_default()
                } else {
                    format!("{} {}", t.get(Field::Title), t.get(Field::Artist)).trim().to_string()
                };
                self.query = Input::new(&q);
                self.current = t;
                self.path = Some(path);
                self.results.clear();
                self.list.select(None);
                self.searched = false;
                self.focus = Focus::Input;
                self.status = None;
                self.screen = Screen::Search;
            }
            Err(e) => {
                self.screen = self.home_screen();
                self.err(format!("Couldn't read tags: {e}"));
            }
        }
    }

    fn key_search(&mut self, k: KeyEvent) {
        match self.focus {
            Focus::Input => match k.code {
                KeyCode::Esc => self.back_to_browser(),
                KeyCode::Enter => self.search(),
                KeyCode::Down | KeyCode::Tab if !self.results.is_empty() => { self.focus = Focus::Results; }
                _ => { self.query.key(&k); }
            },
            Focus::Results => {
                let cur = self.list.selected().unwrap_or(0);
                match k.code {
                    KeyCode::Esc | KeyCode::Tab | KeyCode::Char('/') => self.focus = Focus::Input,
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.list.select(Some(cur.saturating_sub(1)));
                    }
                    KeyCode::Down | KeyCode::Char('j') => self.list.select(Some((cur + 1).min(self.results.len() - 1))),
                    KeyCode::Enter => self.open_compare(),
                    _ => {}
                }
                self.ensure_preview();
            }
        }
    }

    fn search(&mut self) {
        let q = self.query.text.trim().to_string();
        if q.is_empty() { return; }
        self.search_seq += 1;
        let seq = self.search_seq;
        self.searching = true;
        self.status = None;
        let (sp, tx) = (self.spotify.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let r = sp.search(&q).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Search(seq, r));
        });
    }

    fn open_compare(&mut self) {
        let Some(track) = self.selected_track().cloned() else { return };
        let cur = &self.current;
        let mut sp = Tags::default();
        sp.set(Field::Title, track.name.clone());
        sp.set(Field::Artist, track.artists.join(", "));
        sp.set(Field::Album, track.album.clone());
        let aa = if track.album_artists.is_empty() { &track.artists } else { &track.album_artists };
        sp.set(Field::AlbumArtist, aa.join(", "));
        sp.set(Field::Year, track.year().to_string());
        sp.set(Field::Track, track.track_number.to_string());
        sp.set(Field::Disc, track.disc_number.to_string());
        sp.set(Field::Isrc, track.isrc.clone().unwrap_or_default());
        // Spotify no longer exposes genres; keep whatever the file has.
        sp.set(Field::Genre, cur.get(Field::Genre).to_string());
        let mut new = sp.clone();
        for f in Field::ALL {
            if new.get(f).is_empty() || new.get(f) == "0" { new.set(f, cur.get(f).to_string()); }
        }

        if let Some(url) = track.cover_url.clone() {
            let (s, tx) = (self.spotify.clone(), self.tx.clone());
            std::thread::spawn(move || {
                let r = s.download_best_cover(&url).map_err(|e| format!("{e:#}")).and_then(|b| {
                    image::load_from_memory(&b).map(|i| (b, i)).map_err(|e| e.to_string())
                });
                let _ = tx.send(Msg::Best(url, r));
            });
        }
        self.cmp = Some(Compare {
            apply_cover: track.cover_url.is_some(),
            filename: file_name(self.path.as_deref()), orig_filename: file_name(self.path.as_deref()), prev_filename: file_name(self.path.as_deref()),
            track, spotify: sp, new, edited: [false; 9], sel: 0, editing: None, saving: None, confirm: false, last_grid: 0,
            cover_bytes: None, cover_dims: None, cover_proto: None, cover_err: None,
        });
        self.status = None;
        self.screen = Screen::Compare;
    }

    fn key_compare(&mut self, k: KeyEvent) {
        enum Act { None, Save, Cancel }
        let mut act = Act::None;
        let changes = self.change_count();
        let mut warn = None;
        {
            let Some(c) = self.cmp.as_mut() else { return };
            if c.confirm {
                match k.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => { c.confirm = false; act = Act::Save; }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => c.confirm = false,
                    _ => {}
                }
            } else if let Some(inp) = c.editing.as_mut() {
                match k.code {
                    KeyCode::Enter if c.sel == FILE_ROW => {
                        let stem = inp.text.trim();
                        if stem.is_empty() || stem == "." || stem == ".." || stem.contains(['/', '\0']) {
                            self.status = Some(("Filename can't be empty or contain “/”".into(), true));
                        } else {
                            c.filename = format!("{stem}{}", ext_of(&c.orig_filename));
                            c.editing = None;
                            self.status = None;
                        }
                    }
                    KeyCode::Enter => {
                        let f = Field::ALL[c.sel];
                        c.new.set(f, inp.text.trim().to_string());
                        c.edited[c.sel] = true;
                        c.editing = None;
                    }
                    KeyCode::Esc => { c.editing = None; self.status = None; }
                    _ => { inp.key(&k); }
                }
            } else {
                match k.code {
                    // back to the search results to pick a different track
                    KeyCode::Esc => { self.screen = Screen::Search; self.cmp = None; return; }
                    // Columns are independent: ↓ past the last row of either one goes to the filename row.
                    KeyCode::Down | KeyCode::Char('j') => c.sel = match c.sel {
                        SAVE_BTN | CANCEL_BTN => c.sel,
                        FILE_ROW | FORMAT_BTN => SAVE_BTN,
                        s if s == LEFT_ROWS - 1 || s == COVER_ROW => { c.last_grid = s; FILE_ROW }
                        s => s + 1,
                    },
                    KeyCode::Up | KeyCode::Char('k') => c.sel = match c.sel {
                        SAVE_BTN | CANCEL_BTN => FILE_ROW,
                        FILE_ROW | FORMAT_BTN => c.last_grid,
                        s if s == 0 || s == LEFT_ROWS => s,
                        s => s - 1,
                    },
                    KeyCode::Left | KeyCode::Right | KeyCode::Char('h') | KeyCode::Char('l') | KeyCode::Tab => {
                        let right = matches!(k.code, KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab);
                        c.sel = match c.sel {
                            FILE_ROW => if right { FORMAT_BTN } else { FILE_ROW },
                            FORMAT_BTN => if right { FORMAT_BTN } else { FILE_ROW },
                            SAVE_BTN => CANCEL_BTN,
                            CANCEL_BTN => SAVE_BTN,
                            s if s < LEFT_ROWS => s + LEFT_ROWS,
                            s => s - LEFT_ROWS,
                        };
                    }
                    KeyCode::Enter | KeyCode::Char('e') | KeyCode::Char(' ') => match c.sel {
                        SAVE_BTN => if changes == 0 { warn = Some("Nothing to save — no changes") } else if c.cover_pending() { warn = Some("Cover art is still downloading — try again in a moment") } else { c.confirm = true },
                        CANCEL_BTN => act = Act::Cancel,
                        COVER_ROW => c.apply_cover = !c.apply_cover && c.cover_bytes.is_some(),
                        FILE_ROW => c.editing = Some(Input::new(stem_of(&c.filename))),
                        FORMAT_BTN => c.toggle_standard(),
                        _ => c.editing = Some(Input::new(c.new.get(Field::ALL[c.sel]))),
                    },
                    KeyCode::Char('r') if c.sel == FILE_ROW => c.toggle_standard(),
                    // reset to the Spotify value
                    KeyCode::Char('r') if c.sel < COVER_ROW => {
                        let f = Field::ALL[c.sel];
                        c.new.set(f, c.spotify.get(f).to_string());
                        c.edited[c.sel] = false;
                    }
                    KeyCode::Char('s') => if changes == 0 { warn = Some("Nothing to save — no changes") } else if c.cover_pending() { warn = Some("Cover art is still downloading — try again in a moment") } else { c.confirm = true },
                    _ => {}
                }
            }
        }
        if let Some(w) = warn { self.err(w); }
        match act {
            Act::Save => self.save(),
            Act::Cancel => {
                self.cmp = None;
                self.back_to_browser();
            }
            Act::None => {}
        }
    }

    pub fn change_count(&self) -> usize {
        let Some(c) = &self.cmp else { return 0 };
        Field::ALL.iter().filter(|f| c.new.get(**f) != self.current.get(**f)).count() + (c.apply_cover && c.cover_bytes.is_some()) as usize + (c.filename != c.orig_filename) as usize
    }

    /// Write on a worker thread so the UI can show progress (big FLACs are rewritten in full).
    fn save(&mut self) {
        if self.change_count() == 0 {
            self.err("Nothing to save — no changes");
            return;
        }
        let (Some(c), Some(path)) = (self.cmp.as_mut(), self.path.clone()) else { return };
        let cover = if c.apply_cover { c.cover_bytes.clone() } else { None };
        let new = c.new.clone();
        let new_path = path.with_file_name(&c.filename);
        if c.filename != c.orig_filename && new_path.exists() {
            let msg = format!("“{}” already exists in this folder", c.filename);
            self.status = Some((msg, true));
            return;
        }
        c.saving = Some(std::time::Instant::now());
        self.status = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = tags::write(&path, &new, cover.as_deref()).map_err(|e| format!("{e:#}")).and_then(|()| {
                if new_path != path {
                    std::fs::rename(&path, &new_path).map_err(|e| format!("tags saved, but renaming failed: {e}"))?;
                }
                Ok(new_path)
            });
            let _ = tx.send(Msg::Saved(r));
        });
    }
}

fn file_name(p: Option<&std::path::Path>) -> String {
    p.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// ".flac" (with the dot), or "" when there is none.
fn ext_of(name: &str) -> String {
    std::path::Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default()
}

fn stem_of(name: &str) -> &str {
    std::path::Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name)
}

/// "ALBUM ARTIST - TITLE.ext" from the new tags (falls back to the track artist),
/// with characters filesystems dislike replaced.
pub fn standard_name(c: &Compare) -> String {
    let who = match c.new.get(Field::AlbumArtist) { "" => c.new.get(Field::Artist), a => a };
    let base = format!("{who} - {}", c.new.get(Field::Title));
    let base: String = base.chars()
        .map(|ch| if matches!(ch, '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { ch })
        .collect();
    format!("{}{}", base.trim(), ext_of(&c.orig_filename))
}
