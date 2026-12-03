//! YouTube Music: search via the web client's InnerTube API, download with yt-dlp.
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Audio track from an album/single ("Art Track").
    Song,
    /// Official music video.
    MusicVideo,
    /// Any other upload.
    Video,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self { Kind::Song => "Song", Kind::MusicVideo => "Music video", Kind::Video => "Video" }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub video_id: String,
    pub title: String,
    pub artists: Vec<String>,
    /// Artist line as YouTube Music shows it ("A & B", or the channel name).
    pub artist: String,
    pub album: String,
    pub duration: String,
    /// "2.4B plays" for songs, "15M views" for videos.
    pub plays: String,
    pub kind: Kind,
    pub explicit: bool,
    /// Small cover for the results page.
    pub thumb: Option<String>,
    /// Largest cover available, embedded after download.
    pub cover_hi: Option<String>,
}

impl Item {
    pub fn url(&self) -> String { format!("https://music.youtube.com/watch?v={}", self.video_id) }

    /// "ARTIST - TITLE" (video titles that already read "X - Y" are kept as they are),
    /// with characters filesystems dislike replaced.
    pub fn file_stem(&self) -> String {
        let base = if (self.kind != Kind::Song && self.title.contains(" - ")) || self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} - {}", self.artists.join(", "), self.title)
        };
        let s: String = base.chars()
            .map(|ch| if matches!(ch, '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { ch })
            .collect();
        s.trim().trim_start_matches('.').to_string()
    }
}

// Search filters used by the YouTube Music web client.
const SONGS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";
const VIDEOS: &str = "EgWKAQIQAWoMEA4QChADEAQQCRAF";

fn http() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0")
        .timeout(Duration::from_secs(20))
        .build()?)
}

fn search_one(http: &reqwest::blocking::Client, q: &str, params: &str) -> Result<Vec<Item>> {
    let body = json!({
        "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": "1.20241127.01.00", "hl": "en", "gl": "US" } },
        "query": q,
        "params": params,
    });
    let r = http.post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false")
        .header("Origin", "https://music.youtube.com")
        .json(&body)
        .send()?;
    if !r.status().is_success() { return Err(anyhow!("YouTube Music error {}", r.status())); }
    let v: Value = r.json().context("decoding YouTube Music response")?;
    let mut rows = vec![];
    collect(&v, "musicResponsiveListItemRenderer", &mut rows);
    Ok(rows.into_iter().filter_map(parse_item).collect())
}

/// Songs first, then videos; both searched at once.
pub fn search(q: &str) -> Result<Vec<Item>> {
    let http = http()?;
    let (songs, videos) = std::thread::scope(|s| {
        let a = s.spawn(|| search_one(&http, q, SONGS));
        let b = s.spawn(|| search_one(&http, q, VIDEOS));
        (a.join().unwrap_or_else(|_| Err(anyhow!("search thread panicked"))), b.join().unwrap_or_else(|_| Err(anyhow!("search thread panicked"))))
    });
    match (songs, videos) {
        (Err(e), Err(_)) => Err(e),
        (s, v) => {
            let mut out = s.unwrap_or_default();
            for it in v.unwrap_or_default() {
                if !out.iter().any(|o| o.video_id == it.video_id) { out.push(it); }
            }
            Ok(out)
        }
    }
}

fn collect<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(m) => for (k, x) in m {
            if k == key { out.push(x); } else { collect(x, key, out); }
        },
        Value::Array(a) => for x in a { collect(x, key, out); },
        _ => {}
    }
}

fn first<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let mut out = vec![];
    collect(v, key, &mut out);
    out.into_iter().next()
}

fn runs(col: &Value) -> Vec<&Value> {
    col.pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default()
}

fn text(r: &Value) -> &str { r.get("text").and_then(Value::as_str).unwrap_or("") }

fn page_type(r: &Value) -> &str {
    r.pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
        .and_then(Value::as_str).unwrap_or("")
}

fn is_duration(s: &str) -> bool {
    let p: Vec<&str> = s.split(':').collect();
    (2..=3).contains(&p.len()) && p.iter().all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()))
}

fn parse_item(row: &Value) -> Option<Item> {
    let video_id = row.pointer("/playlistItemData/videoId").and_then(Value::as_str)?.to_string();
    let kind = match first(row, "musicVideoType").and_then(Value::as_str).unwrap_or("") {
        "MUSIC_VIDEO_TYPE_ATV" => Kind::Song,
        "MUSIC_VIDEO_TYPE_OMV" => Kind::MusicVideo,
        "MUSIC_VIDEO_TYPE_UGC" => Kind::Video,
        _ => return None, // podcast episodes and the like
    };
    let cols = row.get("flexColumns").and_then(Value::as_array)?;
    let title: String = runs(cols.first()?).iter().map(|r| text(r)).collect();

    // Second column: "artist(s) • album • 3:59" or "channel • 15M views • 4:42",
    // sometimes led by the type ("Song • …").
    let mut segs: Vec<Vec<&Value>> = vec![vec![]];
    for r in cols.get(1).map(runs).unwrap_or_default() {
        if text(r).trim() == "•" { segs.push(vec![]); } else { segs.last_mut().unwrap().push(r); }
    }
    segs.retain(|s| !s.is_empty() && !matches!(s.iter().map(|r| text(r)).collect::<String>().trim(), "Song" | "Video"));
    let seg_text = |s: &Vec<&Value>| s.iter().map(|r| text(r)).collect::<String>().trim().to_string();

    let (mut artist, mut artists, mut album, mut duration, mut plays) = (String::new(), vec![], String::new(), String::new(), String::new());
    for (i, s) in segs.iter().enumerate() {
        let t = seg_text(s);
        if s.iter().any(|r| page_type(r) == "MUSIC_PAGE_TYPE_ALBUM") { album = t; }
        else if is_duration(&t) { duration = t; }
        else if t.ends_with(" views") || t.ends_with(" plays") { plays = t; }
        else if i == 0 {
            artists = s.iter().filter(|r| r.get("navigationEndpoint").is_some()).map(|r| text(r).to_string()).collect();
            if artists.is_empty() { artists = vec![t.clone()]; }
            artist = t;
        }
    }
    // songs carry the play count in a third column
    for c in cols.iter().skip(2) {
        let t: String = runs(c).iter().map(|r| text(r)).collect();
        if t.ends_with(" plays") || t.ends_with(" views") { plays = t; }
    }
    let explicit = row.get("badges").is_some_and(|b| b.to_string().contains("MUSIC_EXPLICIT_BADGE"));

    let thumbs = row.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails").and_then(Value::as_array);
    let url = thumbs.and_then(|t| t.last()).and_then(|t| t.get("url")).and_then(Value::as_str).map(str::to_string);
    let (thumb, cover_hi) = match url {
        // square album art: the size is set by the suffix after '='
        Some(u) if u.contains("googleusercontent.com") => {
            let base = u.split('=').next().unwrap_or(&u).to_string();
            (Some(format!("{base}=w544-h544-l90-rj")), Some(format!("{base}=s0")))
        }
        Some(u) => (Some(u), Some(format!("https://i.ytimg.com/vi/{video_id}/maxresdefault.jpg"))),
        None => (None, None),
    };
    Some(Item { video_id, title, artists, artist, album, duration, plays, kind, explicit, thumb, cover_hi })
}

// ---------------------------------------------------------------- download

/// What yt-dlp reports when it is done.
#[derive(Default, Debug)]
pub struct Done {
    pub path: PathBuf,
    pub album: String,
    pub year: String,
}

pub enum Progress { Fraction(f64), Converting, Tagging }

/// A running download that can be cancelled from the UI thread.
#[derive(Clone, Default)]
pub struct Handle {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
    /// Directory, file stem and start time, to clean up partial files.
    target: Arc<Mutex<Option<(PathBuf, String, SystemTime)>>>,
}

impl Handle {
    /// Kill yt-dlp and remove what it left behind. Safe to call more than once.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some((dir, stem, start)) = self.target.lock().unwrap().take() { cleanup(&dir, &stem, start); }
    }
    pub fn cancelled(&self) -> bool { self.cancelled.load(Ordering::SeqCst) }
}

/// Remove files yt-dlp created for this download (`STEM.*`, newer than `start`).
fn cleanup(dir: &Path, stem: &str, start: SystemTime) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let prefix = format!("{stem}.");
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) { continue; }
        let new = e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m >= start - Duration::from_secs(2));
        if new { let _ = std::fs::remove_file(e.path()); }
    }
}

const AUDIO_EXT: [&str; 7] = ["opus", "m4a", "webm", "mp3", "flac", "ogg", "aac"];

/// An audio file already using this stem in `dir`, if any.
pub fn existing(dir: &Path, stem: &str) -> Option<PathBuf> {
    AUDIO_EXT.iter().map(|e| dir.join(format!("{stem}.{e}"))).find(|p| p.exists())
}

/// Best audio stream, converted to a 320 kbps MP3 and saved as `dir/stem.mp3`.
pub const EXT: &str = "mp3";

pub fn download(item: &Item, dir: &Path, stem: &str, h: &Handle, mut on: impl FnMut(Progress)) -> Result<Done> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let out = dir.join(format!("{}.%(ext)s", stem.replace('%', "%%")));
    *h.target.lock().unwrap() = Some((dir.to_path_buf(), stem.to_string(), SystemTime::now()));
    let mut child = Command::new("yt-dlp")
        .args(["-q", "--no-warnings", "--progress", "--newline", "--no-playlist", "--no-mtime", "-f", "bestaudio", "-x", "--audio-format", EXT, "--audio-quality", "320K"])
        .args(["--progress-template", "download:SONGOS %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s"])
        .args(["--print", "after_move:SONGOSDONE %(.{filepath,album,release_date,release_year})j"])
        .arg("-o").arg(&out)
        .arg(item.url())
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { anyhow!("yt-dlp not found — install it to download") } else { e.into() })?;
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    *h.child.lock().unwrap() = Some(child);
    if h.cancelled() { h.cancel(); return Err(anyhow!("cancelled")); }

    let err_reader = std::thread::spawn(move || { let mut s = String::new(); let _ = stderr.read_to_string(&mut s); s });
    let mut done = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some(rest) = line.strip_prefix("SONGOS ") {
            let n: Vec<f64> = rest.split(' ').map(|x| x.parse().unwrap_or(0.0)).collect();
            let total = if n.get(1).copied().unwrap_or(0.0) > 0.0 { n[1] } else { n.get(2).copied().unwrap_or(0.0) };
            if total > 0.0 {
                let f = (n[0] / total).clamp(0.0, 1.0);
                on(if f >= 1.0 { Progress::Converting } else { Progress::Fraction(f) });
            }
        } else if let Some(j) = line.strip_prefix("SONGOSDONE ") {
            done = serde_json::from_str::<Value>(j).ok();
        }
    }
    let status = h.child.lock().unwrap().take().map(|mut c| c.wait());
    let errs = err_reader.join().unwrap_or_default();
    if h.cancelled() { return Err(anyhow!("cancelled")); }
    let ok = matches!(status, Some(Ok(s)) if s.success());
    let Some(v) = done.filter(|_| ok) else {
        let target = h.target.lock().unwrap().take();
        if let Some((dir, stem, start)) = target { cleanup(&dir, &stem, start); }
        let msg = errs.lines().rev().find(|l| l.starts_with("ERROR")).or_else(|| errs.lines().last()).unwrap_or("yt-dlp failed");
        return Err(anyhow!("{}", msg.trim_start_matches("ERROR: ")));
    };
    *h.target.lock().unwrap() = None;
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| *s != "NA").unwrap_or("").to_string();
    let date = s("release_date");
    let year = if date.len() >= 4 { date[..4].to_string() } else { v.get("release_year").and_then(Value::as_u64).map(|y| y.to_string()).unwrap_or_default() };
    Ok(Done { path: PathBuf::from(s("filepath")), album: s("album"), year })
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "hits the network"]
    fn live_search() {
        let r = super::search("radiohead creep").unwrap();
        let song = r.iter().find(|i| i.kind == super::Kind::Song).unwrap();
        assert!(!song.artist.is_empty() && !song.duration.is_empty() && song.plays.ends_with("plays"), "{song:?}");
        assert!(r.iter().any(|i| i.kind != super::Kind::Song));
    }
}
