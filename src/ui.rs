use crate::app::*;
use crate::browser::{ACTIONS, Layout as BrowserLayout, Mode, Popup, Sort};
use crate::spotify::Track;
use crate::tags::{Field, Tags};
use crate::ytmusic::{Item, Kind};
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Position, Rect};
use ratatui::prelude::*;
use ratatui::widgets::*;
use ratatui_image::{Resize, StatefulImage};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ACCENT: Color = Color::Rgb(29, 215, 96);
const TEXT: Color = Color::Rgb(232, 234, 240);
const MUTED: Color = Color::Rgb(125, 130, 145);
const DIM: Color = Color::Rgb(66, 70, 84);
const SEL_BG: Color = Color::Rgb(38, 42, 56);
const CHANGED: Color = Color::Rgb(255, 196, 87);
const BAD: Color = Color::Rgb(242, 105, 115);
const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn panel<'a>(title: impl Into<Line<'a>>, active: bool) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if active { ACCENT } else { DIM }))
        .title(title)
        .padding(Padding::horizontal(1))
}

fn title(s: &str, active: bool) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ", Style::new()),
        Span::styled(s.to_string(), Style::new().fg(if active { ACCENT } else { MUTED }).bold()),
        Span::styled(" ", Style::new()),
    ])
}

/// Scroll so the selected row sits in the middle of the viewport when possible.
fn center_selected(st: &mut ratatui::widgets::ListState, len: usize, height: usize) {
    let Some(sel) = st.selected() else { return };
    let off = sel.saturating_sub(height / 2).min(len.saturating_sub(height));
    *st.offset_mut() = off;
}

fn trunc(s: &str, w: usize) -> String {
    if s.chars().count() <= w { return s.to_string(); }
    let mut o: String = s.chars().take(w.saturating_sub(1)).collect();
    o.push('…');
    o
}

fn key_hint(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut v = vec![];
    for (i, (k, d)) in pairs.iter().enumerate() {
        if i > 0 { v.push(Span::styled("  ·  ", Style::new().fg(DIM))); }
        v.push(Span::styled(k.to_string(), Style::new().fg(ACCENT).bold()));
        v.push(Span::styled(format!(" {d}"), Style::new().fg(MUTED)));
    }
    Line::from(v)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let [head, body, foot] = Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).areas(f.area());

    // breadcrumb
    let mut crumbs = vec![Span::styled(" ♪ songos", Style::new().fg(ACCENT).bold())];
    let mut push = |s: String| {
        crumbs.push(Span::styled("  ›  ", Style::new().fg(DIM)));
        crumbs.push(Span::styled(s, Style::new().fg(MUTED)));
    };
    if app.screen == Screen::Browser {
        push(app.br.cwd.display().to_string());
        if app.br.layout == BrowserLayout::Clean {
            push(format!("{} items", app.br.visible.len()));
            if !app.br.filter.is_empty() { push(format!("find “{}”", app.br.filter)); }
        }
        if let Some(j) = &app.dl.job { push(format!("↓ downloading {}", j.progress.map(|p| format!("{:.0}%", p * 100.0)).unwrap_or_default())); }
        else if app.dl.menu.is_some() { push("↓ download ready — press 2".into()); }
    }
    else if app.screen == Screen::Download { push("Download from YouTube Music".into()); }
    else if matches!(app.screen, Screen::Lyrics | Screen::LyricsReview) { push("Tag lyrics from LRCLIB".into()); }
    else { push("Tag from Spotify".into()); }
    if matches!(app.screen, Screen::Search | Screen::Compare | Screen::Lyrics | Screen::LyricsReview) {
        if let Some(p) = &app.path { push(p.file_name().unwrap_or_default().to_string_lossy().into_owned()); }
    }
    if matches!(app.screen, Screen::Compare | Screen::LyricsReview) { push("Review".into()); }
    f.render_widget(Paragraph::new(Line::from(crumbs)), head);

    if app.loading.is_some() { return loading(f, body, foot, app.tick); }
    match app.screen {
        Screen::Browser => browser(f, body, app),
        Screen::Search => search(f, body, app),
        Screen::Compare => compare(f, body, app),
        Screen::Lyrics => lyrics_search(f, body, app),
        Screen::LyricsReview => lyrics_review(f, body, app),
        Screen::Download => download(f, body, app),
    }

    // footer: status wins over hints
    let line = if let Some((msg, bad)) = &app.status {
        Line::from(Span::styled(format!(" {msg}"), Style::new().fg(if *bad { BAD } else { ACCENT }).bold()))
    } else {
        match app.screen {
            Screen::Browser => match (&app.br.popup, &app.br.mode) {
                (Some(_), _) => key_hint(&[("↑↓", "move"), ("↵", "choose"), ("esc", "close")]),
                (_, Mode::Goto { .. }) => key_hint(&[("type", "jump to match"), ("↵", "stay here"), ("esc", "cancel")]),
                (_, Mode::Find(_)) => key_hint(&[("type", "find in this folder and below"), ("↵", "keep results"), ("esc", "clear")]),
                _ => key_hint(&[("↑↓", "move"), ("↵/l", "open"), ("h", "up"), ("s", "sort"), ("/", "go to"), ("n/N", "next/prev"), ("f", "find"), ("P", "layout"), ("u", "refresh"), (".", "hidden"), ("2", "download"), ("q", "quit")]),
            },
            Screen::Download => {
                let dl = &app.dl;
                if dl.confirm.is_some() { key_hint(&[("y/↵", "download"), ("n/esc", "cancel"), ("2", "search")]) }
                else if dl.menu.is_some() { key_hint(&[("↑↓", "move"), ("↵", "choose"), ("esc", "close"), ("2", "search")]) }
                else if let Some(j) = &dl.job {
                    if j.progress.is_some_and(|p| p >= 1.0) { key_hint(&[("…", "finishing up"), ("1", "files")]) }
                    else { key_hint(&[("x", "cancel download"), ("1", "files")]) }
                }
                else if dl.focus == Focus::Input { key_hint(&[("↵", "search youtube music"), ("↓", "results"), ("esc", "leave query")]) }
                else { key_hint(&[("↑↓", "browse"), ("↵", "download"), ("/ or 2", "edit query"), ("1", "files"), ("q", "quit")]) }
            }
            Screen::Search => match app.focus {
                Focus::Input => key_hint(&[("↵", "search spotify"), ("↓", "results"), ("esc", "back")]),
                Focus::Results => key_hint(&[("↑↓", "browse"), ("↵", "pick track"), ("/", "edit query"), ("esc", "query")]),
            },
            Screen::Lyrics => match app.lyr.as_ref().map(|l| l.focus) {
                Some(Focus::Results) => key_hint(&[("↑↓", "browse"), ("↵", "review lyrics"), ("/", "edit query"), ("esc", "query")]),
                _ => key_hint(&[("↵", "search lrclib"), ("↓", "results"), ("esc", "back")]),
            },
            Screen::LyricsReview => {
                let r = app.lyr.as_ref().and_then(|l| l.review.as_ref()).unwrap();
                if r.confirm { key_hint(&[("y", "save to file"), ("n", "cancel")]) }
                else if r.saving.is_some() { key_hint(&[("…", "writing lyrics, please wait")]) }
                else if r.focus == RFocus::Buttons { key_hint(&[("h/l", "choose"), ("↵", "activate"), ("k", "back to lyrics"), ("tab", "version"), ("esc", "other result")]) }
                else { key_hint(&[("J/K", "scroll"), ("h/l", "switch pane"), ("j", "buttons"), ("tab", "version"), ("s", "save"), ("esc", "other result")]) }
            }
            Screen::Compare => {
                let c = app.cmp.as_ref().unwrap();
                if c.confirm { key_hint(&[("y", "save to file"), ("n", "cancel")]) }
                else if c.saving.is_some() { key_hint(&[("…", "writing tags, please wait")]) }
                else if c.editing.is_some() { key_hint(&[("↵", "accept"), ("esc", "cancel edit")]) }
                else if c.sel == FILE_ROW { key_hint(&[("↵", "edit name"), ("→", "standard name"), ("↓", "buttons"), ("esc", "other track")]) }
                else if c.sel == FORMAT_BTN { key_hint(&[("↵", "toggle ARTIST - TITLE"), ("←", "back to name"), ("↓", "buttons"), ("esc", "other track")]) }
                else if c.sel >= SAVE_BTN { key_hint(&[("←→", "choose"), ("↵", "activate"), ("↑", "back to fields"), ("esc", "other track")]) }
                else { key_hint(&[("↑↓←→", "move"), ("↵", "edit"), ("r", "spotify value"), ("s", "save"), ("↓", "filename"), ("esc", "other track")]) }
            }
        }
    };
    f.render_widget(Paragraph::new(line), foot);

}

fn center_v(area: Rect, h: u16) -> Rect {
    let h = h.min(area.height);
    Rect { y: area.y + (area.height - h) / 2, height: h, ..area }
}

// ---------------------------------------------------------------- browser
/// Truncate to a display width (CJK-aware), adding an ellipsis.
fn fit(s: &str, w: usize) -> String {
    if UnicodeWidthStr::width(s) <= w { return s.to_string(); }
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw + 1 > w { break; }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

fn human(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1024.0 && i < 4 { v /= 1024.0; i += 1; }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", U[i]) }
}

fn browser(f: &mut Frame, area: Rect, app: &mut App) {
    let br = &mut app.br;
    let (list_area, bar) = match &br.mode {
        Mode::Normal => (area, None),
        _ => {
            let [l, b] = Layout::vertical([Constraint::Min(3), Constraint::Length(3)]).areas(area);
            (l, Some(b))
        }
    };

    let empty = br.visible.is_empty();
    match br.layout {
        BrowserLayout::Detailed => {
            let inner_w = list_area.width.saturating_sub(5) as usize;
            let (size_w, date_w) = (10usize, 16usize);
            let name_w = inner_w.saturating_sub(size_w + date_w + 6);
            let items: Vec<ListItem> = br.visible.iter().map(|&i| {
                let e = &br.entries[i];
                let (icon, style) = if e.is_dir { ("▸ ", Style::new().fg(ACCENT).bold()) }
                    else if e.audio { ("♪ ", Style::new().fg(TEXT)) }
                    else { ("· ", Style::new().fg(MUTED)) };
                let name = if e.is_dir { format!("{}/", e.name) } else { e.name.clone() };
                let date = e.modified.map(|m| chrono::DateTime::<chrono::Local>::from(m).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
                ListItem::new(Line::from(vec![
                    Span::styled(icon, if e.audio { Style::new().fg(ACCENT) } else { style }),
                    Span::styled(format!("{:<w$}", trunc(&name, name_w), w = name_w), style),
                    Span::styled(format!("  {:>w$}", if e.is_dir { "—".to_string() } else { human(e.size) }, w = size_w), Style::new().fg(MUTED)),
                    Span::styled(format!("  {date:>w$}", w = date_w), Style::new().fg(MUTED)),
                ]))
            }).collect();

            let mut t = format!("{}", br.cwd.display());
            t.push_str(&format!("  ·  {} items", br.visible.len()));
            if !br.filter.is_empty() { t.push_str(&format!("  ·  find “{}”", br.filter)); }
            let block = panel(title(&t, true), true).title_bottom(Line::from(vec![
                Span::styled(" sorted by ", Style::new().fg(DIM)),
                Span::styled(format!("{} ", br.sort.label().split("  ").next().unwrap_or("")), Style::new().fg(MUTED)),
            ]).right_aligned());
            let list = List::new(items).block(block).highlight_style(Style::new().bg(SEL_BG).bold()).highlight_symbol("▍");
            center_selected(&mut br.list, br.visible.len(), list_area.height.saturating_sub(2) as usize);
            f.render_stateful_widget(list, list_area, &mut br.list);
        }
        BrowserLayout::Clean => {
            // no border, no icons: artist left, title right (file name when untagged)
            let full = Rect { y: list_area.y + 1, height: list_area.height.saturating_sub(1), ..list_area };
            // song info panel on the right, like the Spotify results page (needs some width)
            let (area, side) = if full.width >= 90 {
                let [l, r] = Layout::horizontal([Constraint::Percentage(56), Constraint::Percentage(44)]).areas(full);
                (l, Some(Rect { width: r.width.saturating_sub(1), ..r }))
            } else { (full, None) };
            let w = area.width.saturating_sub(4) as usize;
            let items: Vec<ListItem> = {
                let meta = br.meta.lock().unwrap();
                br.visible.iter().map(|&i| {
                    let e = &br.entries[i];
                    let (left, right, ls, rs) = if e.is_dir {
                        (format!("{}/", e.name), String::new(), Style::new().fg(ACCENT).bold(), Style::new())
                    } else if !e.audio {
                        (String::new(), e.name.clone(), Style::new(), Style::new().fg(DIM))
                    } else {
                        let (a, t) = meta.get(&e.path).cloned().unwrap_or_default();
                        (a, if t.is_empty() { e.name.clone() } else { t }, Style::new().fg(Color::Rgb(190, 194, 206)), Style::new().fg(TEXT))
                    };
                    // the title gets up to 55% of the row, the artist whatever is left
                    let rw = UnicodeWidthStr::width(right.as_str()).min(w * 55 / 100);
                    let right = fit(&right, rw);
                    let rw = UnicodeWidthStr::width(right.as_str());
                    let left = fit(&left, w.saturating_sub(rw + 2));
                    let gap = w.saturating_sub(UnicodeWidthStr::width(left.as_str()) + rw);
                    ListItem::new(Line::from(vec![
                        Span::raw("  "), Span::styled(left, ls), Span::raw(" ".repeat(gap)), Span::styled(right, rs), Span::raw("  "),
                    ]))
                }).collect()
            };
            let list = List::new(items).highlight_style(Style::new().bg(SEL_BG).bold());
            center_selected(&mut br.list, br.visible.len(), area.height as usize);
            f.render_stateful_widget(list, area, &mut br.list);
            if let Some(side) = side {
                let sel = br.selected().map(|e| (e.path.clone(), e.name.clone(), e.is_dir, e.audio, e.size));
                peek_panel(f, side, sel, &mut app.peek, app.tick);
            }
        }
    }
    if empty {
        let msg = br.error.clone().unwrap_or_else(|| if br.filter.is_empty() { "Empty folder".into() } else { "Nothing found".into() });
        f.render_widget(Paragraph::new(msg).style(Style::new().fg(if br.error.is_some() { BAD } else { MUTED })).alignment(Alignment::Center),
            center_v(list_area.inner(Margin::new(1, 1)), 1));
    }

    match (&br.mode, bar) {
        (Mode::Goto { input, .. }, Some(b)) => input_box(f, b, "Go to", input, true, "type part of a name…"),
        (Mode::Find(input), Some(b)) => input_box(f, b, "Find", input, true, "search this folder and everything below…"),
        _ => {}
    }

    // popups
    match &mut br.popup {
        Some(Popup::Sort(st)) => {
            let items: Vec<ListItem> = Sort::ALL.iter().map(|s| {
                let on = *s == br.sort;
                ListItem::new(Line::from(vec![
                    Span::styled(if on { "● " } else { "○ " }, Style::new().fg(if on { ACCENT } else { DIM })),
                    Span::styled(s.label(), Style::new().fg(TEXT)),
                ]))
            }).collect();
            popup(f, area, "Sort by", items, st, 40);
        }
        Some(Popup::Action(st, path)) => {
            let items: Vec<ListItem> = ACTIONS.iter().map(|a| ListItem::new(Line::from(vec![
                Span::styled("♪ ", Style::new().fg(ACCENT)), Span::styled(*a, Style::new().fg(TEXT)),
            ]))).collect();
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            popup(f, area, &trunc(&name, 38), items, st, 44);
        }
        None => {}
    }
}

/// Info about the song under the cursor: cover on top, tags below (mirrors `detail`).
fn peek_panel(f: &mut Frame, area: Rect, sel: Option<(std::path::PathBuf, String, bool, bool, u64)>, peek: &mut Option<Peek>, tick: usize) {
    let block = panel(title("Song info", false), false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let note = |f: &mut Frame, lines: Vec<Line<'static>>| {
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), center_v(inner, 3));
    };
    let Some((path, name, is_dir, audio, size)) = sel else { return };
    if is_dir {
        return note(f, vec![Line::from(Span::styled(name, Style::new().fg(ACCENT).bold())), Line::from(Span::styled("folder", Style::new().fg(MUTED)))]);
    }
    if !audio {
        return note(f, vec![Line::from(Span::styled(name, Style::new().fg(TEXT))), Line::from(Span::styled(format!("not an audio file · {}", human(size)), Style::new().fg(MUTED)))]);
    }
    let Some(p) = peek.as_mut().filter(|p| p.path == path) else {
        return note(f, vec![Line::from(Span::styled(format!("{} reading tags", SPIN[tick / 2 % 10]), Style::new().fg(DIM)))]);
    };

    let meta_h = 10u16.min(inner.height.saturating_sub(4));
    let art_h = inner.height.saturating_sub(meta_h + 1);
    let [art, _, meta] = Layout::vertical([Constraint::Length(art_h), Constraint::Length(1), Constraint::Length(meta_h)]).areas(inner);
    let aw = (art.height * 2).min(art.width);
    let art = Rect { x: art.x + (art.width - aw) / 2, width: aw, ..art };
    thumb(f, art, p.proto.as_mut(), "no cover");

    let t = &p.tags;
    let dash = |s: &str| if s.is_empty() { "—".to_string() } else { s.to_string() };
    let row = |k: &str, v: String| Line::from(vec![
        Span::styled(format!("{k:<11}"), Style::new().fg(MUTED)),
        Span::styled(v, Style::new().fg(TEXT)),
    ]);
    let title_txt = if t.get(Field::Title).is_empty() { name } else { t.get(Field::Title).to_string() };
    let track = match (t.get(Field::Track), t.get(Field::Disc)) {
        ("", _) => "—".to_string(),
        (n, "") => n.to_string(),
        (n, d) => format!("{n}  ·  disc {d}"),
    };
    let lines = vec![
        Line::from(Span::styled(title_txt, Style::new().fg(TEXT).bold())),
        Line::from(Span::styled(t.get(Field::Artist).to_string(), Style::new().fg(ACCENT))),
        Line::raw(""),
        row("Album", dash(t.get(Field::Album))),
        row("Released", dash(t.get(Field::Year))),
        row("Track", track),
        row("Length", if t.duration_ms > 0 { fmt_dur(t.duration_ms) } else { "—".into() }),
        row("Genre", dash(t.get(Field::Genre))),
        row("ISRC", dash(t.get(Field::Isrc))),
        row("Cover", p.dims.map(|(w, h)| format!("{w}×{h}  {}", kb(p.cover_len))).unwrap_or_else(|| "—".into())),
    ];
    f.render_widget(Paragraph::new(lines), meta);
}

fn popup(f: &mut Frame, area: Rect, label: &str, items: Vec<ListItem>, st: &mut ListState, w: u16) {
    let h = items.len() as u16 + 2;
    let w = w.min(area.width);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h.min(area.height) };
    f.render_widget(Clear, r);
    let l = List::new(items)
        .block(panel(title(label, true), true))
        .highlight_style(Style::new().bg(SEL_BG).bold())
        .highlight_symbol("▍");
    f.render_stateful_widget(l, r, st);
}

// ---------------------------------------------------------------- shared bits
fn input_box(f: &mut Frame, area: Rect, label: &str, inp: &Input, active: bool, placeholder: &str) {
    let block = panel(title(label, active), active);
    let inner = block.inner(area);
    let line = if inp.text.is_empty() {
        Line::from(Span::styled(placeholder.to_string(), Style::new().fg(DIM).italic()))
    } else {
        Line::from(vec![Span::styled("❯ ", Style::new().fg(ACCENT)), Span::styled(inp.text.clone(), Style::new().fg(TEXT))])
    };
    f.render_widget(Paragraph::new(line).block(block), area);
    if active {
        let off = if inp.text.is_empty() { 0 } else { 2 + inp.cur as u16 };
        f.set_cursor_position(Position::new((inner.x + off).min(inner.right().saturating_sub(1)), inner.y));
    }
}

fn fmt_dur(ms: u64) -> String { format!("{}:{:02}", ms / 60000, ms / 1000 % 60) }

enum Cell { Plain, Changed, Missing }

struct GridCell {
    label: &'static str,
    value: String,
    kind: Cell,
}

/// Two-column grid of `label  value` rows; selection highlights a row.
fn grid(f: &mut Frame, area: Rect, cells: &[GridCell], sel: Option<usize>, editing: Option<&Input>) {
    let cols = Layout::horizontal([Constraint::Percentage(52), Constraint::Percentage(48)]).spacing(2).split(area);
    for (i, c) in cells.iter().enumerate() {
        let (col, row) = if i < LEFT_ROWS { (0, i) } else { (1, i - LEFT_ROWS) };
        let r = Rect { x: cols[col].x, y: cols[col].y + row as u16, width: cols[col].width, height: 1 };
        if r.y >= area.bottom() { continue; }
        cell_row(f, r, c, sel == Some(i), editing);
    }
}

fn cell_row(f: &mut Frame, r: Rect, c: &GridCell, selected: bool, editing: Option<&Input>) {
    let label_w = 13usize;
    let vw = (r.width as usize).saturating_sub(label_w + 2);
    let mut spans = vec![
        Span::styled(if selected { "▍" } else { " " }, Style::new().fg(ACCENT)),
        Span::styled(format!("{:<w$}", c.label, w = label_w), Style::new().fg(if selected { TEXT } else { MUTED })),
    ];
    match (selected, editing) {
        (true, Some(inp)) => {
            spans.push(Span::styled(trunc(&inp.text, vw), Style::new().fg(TEXT).underlined()));
            f.set_cursor_position(Position::new(r.x + 1 + label_w as u16 + (inp.cur as u16).min(vw as u16), r.y));
        }
        _ => {
            let (txt, st) = match c.kind {
                Cell::Missing => ("—".to_string(), Style::new().fg(DIM)),
                Cell::Changed => (format!("{} ✎", trunc(&c.value, vw.saturating_sub(2))), Style::new().fg(CHANGED).bold()),
                Cell::Plain => (trunc(&c.value, vw), Style::new().fg(TEXT)),
            };
            spans.push(Span::styled(txt, st));
        }
    }
    let mut line = Line::from(spans);
    if selected { line = line.style(Style::new().bg(SEL_BG)); }
    f.render_widget(Paragraph::new(line), r);
}

fn thumb(f: &mut Frame, area: Rect, proto: Option<&mut ratatui_image::protocol::StatefulProtocol>, placeholder: &str) {
    match proto {
        Some(p) => f.render_stateful_widget(StatefulImage::default().resize(Resize::Fit(None)), area, p),
        None => {
            f.render_widget(Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().fg(DIM)), area);
            f.render_widget(Paragraph::new(placeholder.to_string()).style(Style::new().fg(DIM)).alignment(Alignment::Center),
                center_v(area.inner(Margin::new(1, 1)), 1));
        }
    }
}

fn current_cells(t: &Tags, dims: Option<(u32, u32)>, bytes: Option<usize>, with_len: bool) -> Vec<GridCell> {
    let mut v: Vec<GridCell> = Field::ALL.iter().map(|f| {
        let s = t.get(*f).to_string();
        GridCell { label: f.label(), kind: if s.is_empty() { Cell::Missing } else { Cell::Plain }, value: s }
    }).collect();
    v.push(GridCell {
        label: "Cover",
        kind: if dims.is_some() { Cell::Plain } else { Cell::Missing },
        value: dims.map(|(w, h)| format!("{w}×{h}  {}", kb(bytes.unwrap_or(0)))).unwrap_or_default(),
    });
    if with_len {
        v.push(GridCell {
            label: "Length",
            kind: if t.duration_ms > 0 { Cell::Plain } else { Cell::Missing },
            value: if t.duration_ms > 0 { fmt_dur(t.duration_ms) } else { String::new() },
        });
    }
    v
}

fn kb(n: usize) -> String { if n > 1 << 20 { format!("{:.1} MB", n as f64 / 1048576.0) } else { format!("{} KB", n / 1024) } }

/// Panel with tags on the right and optional cover on the left.
fn tags_panel(f: &mut Frame, area: Rect, label: &str, active: bool, cells: &[GridCell], wide: Option<GridCell>, btn: Option<(&str, bool)>, sel: Option<usize>, editing: Option<&Input>,
              art: Option<(&mut Option<ratatui_image::protocol::StatefulProtocol>, &str)>) {
    let block = panel(title(label, active), active);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let grid_area = if let Some((proto, ph)) = art {
        let aw = (inner.height * 2).min(inner.width / 3);
        let [a, g] = Layout::horizontal([Constraint::Length(aw), Constraint::Min(10)]).spacing(2).areas(inner);
        thumb(f, a, proto.as_mut(), ph);
        g
    } else { inner };
    // vertically centre the rows
    let rows = cells.len().saturating_sub(LEFT_ROWS).max(LEFT_ROWS) + wide.is_some() as usize;
    let g = center_v(grid_area, rows as u16);
    let wide_sel = sel == Some(FILE_ROW);
    grid(f, g, cells, sel.filter(|s| *s < FILE_ROW), if wide_sel { None } else { editing });
    if let Some(w) = wide {
        let r = Rect { y: g.y + rows as u16 - 1, height: 1, ..g };
        if r.y < grid_area.bottom() {
            match btn {
                Some((text, on)) => {
                    let bw = text.chars().count() as u16 + 4;
                    let (left, right) = (Rect { width: r.width.saturating_sub(bw + 1), ..r }, Rect { x: r.right().saturating_sub(bw), width: bw.min(r.width), ..r });
                    cell_row(f, left, &w, wide_sel, editing);
                    let st = if on { Style::new().fg(Color::Black).bg(ACCENT).bold() } else { Style::new().fg(ACCENT).bg(SEL_BG) };
                    f.render_widget(Paragraph::new(Span::styled(format!("  {text}  "), st)), right);
                }
                None => cell_row(f, r, &w, wide_sel, editing),
            }
        }
    }
}

// ---------------------------------------------------------------- search
fn search(f: &mut Frame, area: Rect, app: &mut App) {
    let [cur, inp, body] = Layout::vertical([Constraint::Length(8), Constraint::Length(3), Constraint::Min(4)]).areas(area);
    let cells = current_cells(&app.current, app.current_dims, app.current.cover.as_ref().map(|c| c.len()), true);
    let label = if app.current.is_empty() { "Current tags · none found" } else { "Current tags" };
    tags_panel(f, cur, label, false, &cells, None, None, None, None, Some((&mut app.current_proto, "no cover")));
    input_box(f, inp, "Search Spotify", &app.query, app.focus == Focus::Input, "song title artist…");

    let [left, right] = Layout::horizontal([Constraint::Percentage(44), Constraint::Percentage(56)]).areas(body);
    let active = app.focus == Focus::Results;

    if app.results.is_empty() {
        let msg = if app.searching { format!("{} Searching Spotify…", SPIN[app.tick / 2 % 10]) }
            else if app.searched { "Nothing found".to_string() }
            else { "Press ↵ to search Spotify with the query above".to_string() };
        f.render_widget(panel(title("Results", false), false), body);
        f.render_widget(Paragraph::new(msg).style(Style::new().fg(MUTED)).alignment(Alignment::Center), center_v(body.inner(Margin::new(1, 1)), 1));
        return;
    }

    let w = left.width.saturating_sub(6) as usize;
    let items: Vec<ListItem> = app.results.iter().map(|t| {
        ListItem::new(vec![
            Line::from(vec![
                Span::styled(trunc(&t.name, w.saturating_sub(2)), Style::new().fg(TEXT).bold()),
                Span::styled(if t.explicit { " E" } else { "" }, Style::new().fg(MUTED)),
            ]),
            Line::from(Span::styled(trunc(&format!("{} · {} · {}", t.artists.join(", "), t.album, t.year()), w), Style::new().fg(MUTED))),
        ])
    }).collect();
    let l = List::new(items)
        .block(panel(title(&format!("Results ({})", app.results.len()), active), active))
        .highlight_style(Style::new().bg(SEL_BG))
        .highlight_symbol("▍ ")
        .highlight_spacing(HighlightSpacing::Always);
    f.render_stateful_widget(l, left, &mut app.list);

    if let Some(t) = app.selected_track().cloned() {
        detail(f, right, &t, app);
    }
}

fn detail(f: &mut Frame, area: Rect, t: &Track, app: &mut App) {
    let local_ms = app.current.duration_ms;
    let block = panel(title("Track info", false), false);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let meta_h = 9u16.min(inner.height.saturating_sub(4));
    let art_h = inner.height.saturating_sub(meta_h + 1);
    let [art, _, meta] = Layout::vertical([Constraint::Length(art_h), Constraint::Length(1), Constraint::Length(meta_h)]).areas(inner);
    // square-ish art, centred: cells are about twice as tall as wide
    let aw = (art.height * 2).min(art.width);
    let art = Rect { x: art.x + (art.width - aw) / 2, width: aw, ..art };
    let proto = t.cover_url.as_ref().and_then(|u| app.previews.get_mut(u));
    let loading = format!("{} loading art", SPIN[app.tick / 2 % 10]);
    thumb(f, art, proto, if t.cover_url.is_some() { &loading } else { "no art" });

    let row = |k: &str, v: String| Line::from(vec![
        Span::styled(format!("{k:<11}"), Style::new().fg(MUTED)),
        Span::styled(v, Style::new().fg(TEXT)),
    ]);
    let lines = vec![
        Line::from(Span::styled(t.name.clone(), Style::new().fg(TEXT).bold())),
        Line::from(Span::styled(t.artists.join(", "), Style::new().fg(ACCENT))),
        Line::raw(""),
        row("Album", t.album.clone()),
        row("Released", t.release_date.clone()),
        row("Track", format!("{} / {}  ·  disc {}", t.track_number, t.total_tracks, t.disc_number)),
        length_line(t.duration_ms, local_ms),
        row("ISRC", t.isrc.clone().unwrap_or_else(|| "—".into())),
        row("Cover", if t.cover_px > 0 { format!("{0}×{0} (api) · hi-res on select", t.cover_px) } else { "—".into() }),
    ];
    f.render_widget(Paragraph::new(lines), meta);
}

/// Spotify runtime, plus how far it is from the local file (a quick sanity check
/// that the match is the same recording).
fn length_line(spotify_ms: u64, local_ms: u64) -> Line<'static> {
    let mut v = vec![
        Span::styled(format!("{:<11}", "Length"), Style::new().fg(MUTED)),
        Span::styled(fmt_dur(spotify_ms), Style::new().fg(TEXT)),
    ];
    if local_ms > 0 {
        let d = (spotify_ms as i64 - local_ms as i64) / 1000;
        let (txt, col) = if d.abs() <= 2 { ("≈ same".to_string(), ACCENT) } else { (format!("{}{}s", if d > 0 { "+" } else { "−" }, d.abs()), CHANGED) };
        v.push(Span::styled(format!("   file {}  ", fmt_dur(local_ms)), Style::new().fg(MUTED)));
        v.push(Span::styled(txt, Style::new().fg(col).bold()));
    }
    Line::from(v)
}

// ---------------------------------------------------------------- compare
fn orig_name(app: &App) -> String {
    app.cmp.as_ref().map(|c| c.orig_filename.clone()).unwrap_or_default()
}

fn compare(f: &mut Frame, area: Rect, app: &mut App) {
    let n = app.change_count();
    let [cur, new, note] = Layout::vertical([Constraint::Length(10), Constraint::Length(10), Constraint::Min(0)]).areas(area);

    let cells = current_cells(&app.current, app.current_dims, app.current.cover.as_ref().map(|c| c.len()), true);
    let file = GridCell { label: "Filename", value: orig_name(app), kind: Cell::Plain };
    tags_panel(f, cur, "Current tags", false, &cells, Some(file), None, None, None, Some((&mut app.current_proto, "no cover")));

    let c = app.cmp.as_mut().unwrap();
    let mut cells: Vec<GridCell> = Field::ALL.iter().map(|fl| {
        let v = c.new.get(*fl).to_string();
        let kind = if v.is_empty() && app.current.get(*fl).is_empty() { Cell::Missing }
            else if v != app.current.get(*fl) { Cell::Changed } else { Cell::Plain };
        GridCell { label: fl.label(), kind, value: v }
    }).collect();
    let (cv, ck) = match (&c.cover_dims, &c.cover_err) {
        (Some((w, h)), _) => (format!("{} {w}×{h}  {}", if c.apply_cover { "☑" } else { "☐" }, kb(c.cover_bytes.as_ref().map_or(0, |b| b.len()))),
            if c.apply_cover { Cell::Changed } else { Cell::Plain }),
        (None, Some(e)) => (trunc(e, 30), Cell::Missing),
        (None, None) if c.track.cover_url.is_some() => (format!("{} fetching best quality", SPIN[app.tick / 2 % 10]), Cell::Plain),
        _ => (String::new(), Cell::Missing),
    };
    cells.push(GridCell { label: "Cover", value: cv, kind: ck });
    // read-only: Spotify's runtime next to the file's
    let local = app.current.duration_ms;
    let sp_len = fmt_dur(c.track.duration_ms);
    let d = (c.track.duration_ms as i64 - local as i64) / 1000;
    cells.push(GridCell {
        label: "Length",
        kind: Cell::Plain,
        value: if local == 0 { sp_len } else if d.abs() <= 2 { format!("{sp_len}  ≈ same as file") } else { format!("{sp_len}  ({d:+}s vs file)") },
    });

    let label = format!("New tags · {}", if n == 0 { "no changes".to_string() } else { format!("{n} change{}", if n == 1 { "" } else { "s" }) });
    let sel = Some(c.sel);
    let editing = c.editing.as_ref();
    let orig = c.orig_filename.clone();
    let file = GridCell { label: "Filename", kind: if c.filename != orig { Cell::Changed } else { Cell::Plain }, value: c.filename.clone() };
    tags_panel(f, new, &label, true, &cells, Some(file), Some((if c.is_standard() { "☑ ARTIST - TITLE" } else { "☐ ARTIST - TITLE" }, c.sel == FORMAT_BTN)), sel, editing, Some((&mut c.cover_proto, "fetching…")));

    let [matched, _, buttons] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1)]).areas(note);
    f.render_widget(Paragraph::new(Line::from(Span::styled(
        format!(" Matched: {} — {}  ({})", c.track.name, c.track.artists.join(", "), c.track.album),
        Style::new().fg(MUTED),
    ))), matched);

    let btn = |label: &str, idx: usize, color: Color| {
        let on = c.sel == idx;
        Span::styled(format!("  {label}  "), if on { Style::new().fg(Color::Black).bg(color).bold() } else { Style::new().fg(color).bg(SEL_BG) })
    };
    f.render_widget(Paragraph::new(Line::from(vec![
        Span::raw(" "), btn("✔ Save", SAVE_BTN, ACCENT), Span::raw("   "), btn("✕ Cancel", CANCEL_BTN, BAD),
    ])), buttons);

    if c.confirm {
        let tag_changes = Field::ALL.iter().filter(|f| c.new.get(**f) != app.current.get(**f)).count();
        let mut lines = vec![
            Line::from(Span::styled(format!("Write changes to {}?", trunc(&c.orig_filename, 40)), Style::new().fg(TEXT).bold())),
            Line::raw(""),
        ];
        if tag_changes > 0 { lines.push(Line::from(Span::styled(format!("  • {tag_changes} tag field{}", if tag_changes == 1 { "" } else { "s" }), Style::new().fg(CHANGED)))); }
        if c.apply_cover && c.cover_bytes.is_some() { lines.push(Line::from(Span::styled("  • cover art (hi-res)", Style::new().fg(CHANGED)))); }
        if c.filename != c.orig_filename { lines.push(Line::from(Span::styled(format!("  • rename → {}", trunc(&c.filename, 40)), Style::new().fg(CHANGED)))); }
        lines.push(Line::raw(""));
        lines.push(Line::from(vec![
            Span::styled(" y ", Style::new().fg(Color::Black).bg(ACCENT).bold()), Span::styled(" Save   ", Style::new().fg(TEXT)),
            Span::styled(" n ", Style::new().fg(Color::Black).bg(BAD).bold()), Span::styled(" Cancel", Style::new().fg(TEXT)),
        ]));
        let h = lines.len() as u16 + 2;
        let w = 60.min(area.width);
        let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h.min(area.height) };
        f.render_widget(Clear, r);
        let block = panel(title("Confirm", true), true);
        let inner = block.inner(r);
        f.render_widget(block, r);
        f.render_widget(Paragraph::new(lines), inner);
    }

    if let Some(start) = c.saving {
        saving_overlay(f, area, app.tick, start.elapsed(), app.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "Writing tags & cover art…", "Saving");
    }
}

/// Bare "Loading" text and a moving bar, centred in the page.
fn loading(f: &mut Frame, area: Rect, foot: Rect, tick: usize) {
    f.render_widget(Paragraph::new(Line::raw("")), foot);
    let w = 40.min(area.width);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(3) / 2, width: w, height: 3.min(area.height) };
    let seg = (w as usize / 4).max(3);
    let span = (w as usize).saturating_sub(seg).max(1);
    let t = tick % (span * 2);
    let pos = if t < span { t } else { span * 2 - t };
    let bar: String = (0..w as usize).map(|i| if i >= pos && i < pos + seg { '█' } else { '░' }).collect();
    f.render_widget(Paragraph::new(vec![
        Line::from(vec![Span::styled(format!("{} ", SPIN[tick / 2 % 10]), Style::new().fg(ACCENT).bold()), Span::styled("Loading", Style::new().fg(TEXT).bold())]),
        Line::raw(""),
        Line::from(Span::styled(bar, Style::new().fg(ACCENT))),
    ]), r);
}

/// Indeterminate progress: lofty gives no byte progress, so show activity + elapsed time.
fn saving_overlay(f: &mut Frame, area: Rect, tick: usize, elapsed: std::time::Duration, file: String, what: &str, heading: &str) {
    let w = 54.min(area.width);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(7) / 2, width: w, height: 7.min(area.height) };
    f.render_widget(Clear, r);
    let block = panel(title(heading, true), true);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let bar_w = inner.width.saturating_sub(2) as usize;
    let seg = (bar_w / 4).max(3);
    let span = bar_w.saturating_sub(seg).max(1);
    let t = tick % (span * 2);
    let pos = if t < span { t } else { span * 2 - t };
    let bar: String = (0..bar_w).map(|i| if i >= pos && i < pos + seg { '█' } else { '░' }).collect();
    let lines = vec![
        Line::from(vec![Span::styled(format!("{} ", SPIN[tick / 2 % 10]), Style::new().fg(ACCENT).bold()), Span::styled(what.to_string(), Style::new().fg(TEXT).bold())]),
        Line::from(Span::styled(trunc(&file, inner.width as usize), Style::new().fg(MUTED))),
        Line::raw(""),
        Line::from(Span::styled(bar, Style::new().fg(ACCENT))),
        Line::from(Span::styled(format!("{:.1}s{}", elapsed.as_secs_f32(), if heading == "Saving" { " — don't close the terminal" } else { "" }), Style::new().fg(DIM))),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

// ---------------------------------------------------------------- lyrics (LRCLIB)
fn lyric_badge(r: &crate::lrclib::Rec) -> Span<'static> {
    if r.instrumental { Span::styled(" instrumental", Style::new().fg(BAD)) }
    else if r.has_synced() && r.has_plain() { Span::styled(" synced + plain", Style::new().fg(ACCENT)) }
    else if r.has_synced() { Span::styled(" synced", Style::new().fg(ACCENT)) }
    else if r.has_plain() { Span::styled(" plain", Style::new().fg(CHANGED)) }
    else { Span::styled(" no lyrics", Style::new().fg(BAD)) }
}

fn lyric_kind(s: &str) -> String {
    if s.trim().is_empty() { return "none".into(); }
    let synced = s.lines().next().is_some_and(|l| l.trim_start().starts_with('['));
    let kind = if s.contains(crate::lrclib::SEP.trim()) { "synced + plain" } else if synced { "synced" } else { "plain" };
    format!("{kind} · {} lines", s.lines().count())
}

fn lyrics_search(f: &mut Frame, area: Rect, app: &mut App) {
    let tick = app.tick;
    let Some(l) = app.lyr.as_mut() else { return };
    let [cur, inp, body] = Layout::vertical([Constraint::Length(8), Constraint::Length(3), Constraint::Min(4)]).areas(area);
    let cells = current_cells(&app.current, app.current_dims, app.current.cover.as_ref().map(|c| c.len()), true);
    let label = if app.current.is_empty() { "Current tags · none found".to_string() }
        else { format!("Current tags · lyrics: {}", lyric_kind(&l.current)) };
    tags_panel(f, cur, &label, false, &cells, None, None, None, None, Some((&mut app.current_proto, "no cover")));
    input_box(f, inp, "Search LRCLIB", &l.query, l.focus == Focus::Input, "song title artist…");

    let [left, right] = Layout::horizontal([Constraint::Percentage(44), Constraint::Percentage(56)]).areas(body);
    let active = l.focus == Focus::Results;
    if l.results.is_empty() {
        let msg = if l.searching { format!("{} Searching LRCLIB…", SPIN[tick / 2 % 10]) }
            else if l.searched { "Nothing found".to_string() }
            else { "Press ↵ to search LRCLIB with the query above".to_string() };
        f.render_widget(panel(title("Results", false), false), body);
        f.render_widget(Paragraph::new(msg).style(Style::new().fg(MUTED)).alignment(Alignment::Center), center_v(body.inner(Margin::new(1, 1)), 1));
        return;
    }
    let w = left.width.saturating_sub(6) as usize;
    let local = l.local_ms;
    let items: Vec<ListItem> = l.results.iter().map(|r| {
        let delta = if r.duration.is_some() && local > 0 {
            let d = (r.duration_ms() as i64 - local as i64) / 1000;
            if d == 0 { String::new() } else { format!(" ({d:+}s)") }
        } else { String::new() };
        ListItem::new(vec![
            Line::from(vec![Span::styled(trunc(&r.name, w.saturating_sub(16)), Style::new().fg(TEXT).bold()), lyric_badge(r)]),
            Line::from(Span::styled(trunc(&format!("{} · {} · {}{delta}", r.artist, r.album, fmt_dur(r.duration_ms())), w), Style::new().fg(MUTED))),
        ])
    }).collect();
    let list = List::new(items)
        .block(panel(title(&format!("Results ({})", l.results.len()), active), active))
        .highlight_style(Style::new().bg(SEL_BG))
        .highlight_symbol("▍ ")
        .highlight_spacing(HighlightSpacing::Always);
    f.render_stateful_widget(list, left, &mut l.list);

    let block = panel(title("Lyrics preview", false), false);
    let inner = block.inner(right);
    f.render_widget(block, right);
    if let Some(r) = l.list.selected().and_then(|i| l.results.get(i)) {
        let text = if r.has_synced() { &r.synced } else { &r.plain };
        let lines: Vec<Line> = if text.trim().is_empty() {
            vec![Line::from(Span::styled(if r.instrumental { "instrumental" } else { "no lyrics" }, Style::new().fg(DIM)))]
        } else {
            text.lines().take(inner.height as usize).map(|s| Line::from(Span::styled(fit(s, inner.width as usize), Style::new().fg(TEXT)))).collect()
        };
        f.render_widget(Paragraph::new(lines), inner);
    }
}

fn lyrics_review(f: &mut Frame, area: Rect, app: &mut App) {
    let tick = app.tick;
    let file = app.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(l) = app.lyr.as_mut() else { return };
    let Some(r) = l.review.as_mut() else { return };
    let head_h = if area.height >= 20 { 8 } else { 4 };
    let [head, panes, buttons] = Layout::vertical([Constraint::Length(head_h), Constraint::Min(4), Constraint::Length(1)]).areas(area);

    let rec = &r.rec;
    let d = (rec.duration_ms() as i64 - l.local_ms as i64) / 1000;
    let both = rec.versions().len() > 1;
    let hb = panel(title("LRCLIB match", false), false);
    let hi = hb.inner(head);
    f.render_widget(hb, head);
    // album art of the file, left of the match info
    let info = if head_h > 4 {
        let aw = (hi.height * 2).min(hi.width / 3);
        let [a, i] = Layout::horizontal([Constraint::Length(aw), Constraint::Min(10)]).spacing(2).areas(hi);
        thumb(f, a, app.current_proto.as_mut(), "no cover");
        i
    } else { hi };
    let row = |k: &str, v: Span<'static>| Line::from(vec![Span::styled(format!("{k:<9}"), Style::new().fg(MUTED)), v]);
    let mut lines = vec![
        Line::from(Span::styled(trunc(&rec.name, info.width as usize), Style::new().fg(TEXT).bold())),
        Line::from(Span::styled(trunc(&rec.artist, info.width as usize), Style::new().fg(ACCENT))),
    ];
    if head_h > 4 { lines.push(row("Album", Span::styled(trunc(&rec.album, (info.width as usize).saturating_sub(9)), Style::new().fg(TEXT)))); lines.push(Line::raw("")); }
    lines.push(row("Version", Span::styled(format!("{}{}", r.ver.label(), if both { "  (tab to switch)" } else { "" }), Style::new().fg(CHANGED).bold())));
    lines.push(row("Length", Span::styled(format!("{} ({d:+}s vs file)", fmt_dur(rec.duration_ms())), Style::new().fg(if d.abs() > 5 { BAD } else { MUTED }))));
    f.render_widget(Paragraph::new(lines), info);

    let [lp, rp] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(panes);
    r.view_h = Block::bordered().padding(Padding::horizontal(1)).inner(lp).height as usize;
    let vh = r.view_h;
    // clamp in case the pane got taller or the text shorter
    let show = |f: &mut Frame, a: Rect, label: &str, text: &str, color: Color, active: bool, scroll: &mut usize| {
        let b = panel(title(label, active), active);
        let inner = b.inner(a);
        f.render_widget(b, a);
        let total = text.lines().count();
        *scroll = (*scroll).min(total.saturating_sub(vh));
        let lines: Vec<Line> = if text.trim().is_empty() {
            vec![Line::from(Span::styled("— none —", Style::new().fg(DIM).italic()))]
        } else {
            text.lines().skip(*scroll).take(inner.height as usize)
                .map(|s| Line::from(Span::styled(fit(s, inner.width.saturating_sub(1) as usize), Style::new().fg(color)))).collect()
        };
        f.render_widget(Paragraph::new(lines), inner);
        if total > vh && inner.width > 0 {
            let mut st = ScrollbarState::new(total - vh + 1).position(*scroll);
            f.render_stateful_widget(Scrollbar::new(ScrollbarOrientation::VerticalRight).begin_symbol(None).end_symbol(None).style(Style::new().fg(DIM)),
                Rect { x: a.right().saturating_sub(2), y: inner.y, width: 1, height: inner.height }, &mut st);
        }
    };
    show(f, lp, &format!("Current lyrics · {}", lyric_kind(&l.current)), &l.current, MUTED, r.focus == RFocus::Current, &mut r.scroll_cur);
    show(f, rp, &format!("New lyrics · {}", lyric_kind(&r.new_text)), &r.new_text, CHANGED, r.focus == RFocus::New, &mut r.scroll_new);
    let r = &*r;

    let btn = |label: &str, i: usize, color: Color| {
        let on = r.focus == RFocus::Buttons && r.sel == i;
        Span::styled(format!("  {label}  "), if on { Style::new().fg(Color::Black).bg(color).bold() } else { Style::new().fg(color).bg(SEL_BG) })
    };
    f.render_widget(Paragraph::new(Line::from(vec![
        Span::raw(" "), btn("✔ Save lyrics", 0, ACCENT), Span::raw("   "), btn("✕ Cancel", 1, BAD),
    ])), buttons);

    if r.confirm {
        let lines = vec![
            Line::from(Span::styled(format!("Write lyrics to {}?", trunc(&file, 40)), Style::new().fg(TEXT).bold())),
            Line::raw(""),
            Line::from(Span::styled(
                format!("  • {} lyrics{}", r.ver.label(), if l.current.trim().is_empty() { "" } else { " (replaces existing)" }),
                Style::new().fg(CHANGED))),
            Line::raw(""),
            Line::from(vec![
                Span::styled(" y ", Style::new().fg(Color::Black).bg(ACCENT).bold()), Span::styled(" Save   ", Style::new().fg(TEXT)),
                Span::styled(" n ", Style::new().fg(Color::Black).bg(BAD).bold()), Span::styled(" Cancel", Style::new().fg(TEXT)),
            ]),
        ];
        let h = lines.len() as u16 + 2;
        let w = 60.min(area.width);
        let rc = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h.min(area.height) };
        f.render_widget(Clear, rc);
        let block = panel(title("Confirm", true), true);
        let inner = block.inner(rc);
        f.render_widget(block, rc);
        f.render_widget(Paragraph::new(lines), inner);
    }
    if let Some(start) = r.saving {
        saving_overlay(f, area, tick, start.elapsed(), file, "Writing lyrics…", "Saving");
    }
}

// ---------------------------------------------------------------- download (YouTube Music)
fn kind_badge(k: Kind) -> Span<'static> {
    match k {
        Kind::Song => Span::styled(" song", Style::new().fg(ACCENT)),
        Kind::MusicVideo => Span::styled(" music video", Style::new().fg(CHANGED)),
        Kind::Video => Span::styled(" video", Style::new().fg(MUTED)),
    }
}

/// `~/Music` instead of `/home/me/Music`.
fn tilde(p: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(r) => format!("~/{}", r.display()),
        None => p.display().to_string(),
    }
}

fn download(f: &mut Frame, area: Rect, app: &mut App) {
    let tick = app.tick;
    let [inp, body] = Layout::vertical([Constraint::Length(3), Constraint::Min(4)]).areas(area);
    let dl = &mut app.dl;
    let idle = dl.menu.is_none() && dl.job.is_none();
    input_box(f, inp, &format!("Search YouTube Music  ·  saves to {}", tilde(&app.music_dir)), &dl.query, idle && dl.focus == Focus::Input, "song title artist…");

    if dl.results.is_empty() {
        let msg = if dl.searching { format!("{} Searching YouTube Music…", SPIN[tick / 2 % 10]) }
            else if dl.searched { "Nothing found".to_string() }
            else { "Press ↵ to search YouTube Music".to_string() };
        f.render_widget(panel(title("Results", false), false), body);
        f.render_widget(Paragraph::new(msg).style(Style::new().fg(MUTED)).alignment(Alignment::Center), center_v(body.inner(Margin::new(1, 1)), 1));
    } else {
        let [left, right] = Layout::horizontal([Constraint::Percentage(44), Constraint::Percentage(56)]).areas(body);
        let active = dl.focus == Focus::Results;
        let w = left.width.saturating_sub(6) as usize;
        let items: Vec<ListItem> = dl.results.iter().map(|t| {
            let badge = kind_badge(t.kind);
            let bw = badge.content.chars().count() + if t.explicit { 2 } else { 0 };
            let sub: Vec<&str> = [t.artist.as_str(), t.album.as_str(), t.duration.as_str(), t.plays.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(trunc(&t.title, w.saturating_sub(bw)), Style::new().fg(TEXT).bold()),
                    Span::styled(if t.explicit { " E" } else { "" }, Style::new().fg(MUTED)),
                    badge,
                ]),
                Line::from(Span::styled(trunc(&sub.join(" · "), w), Style::new().fg(MUTED))),
            ])
        }).collect();
        let list = List::new(items)
            .block(panel(title(&format!("Results ({})", dl.results.len()), active), active))
            .highlight_style(Style::new().bg(SEL_BG))
            .highlight_symbol("▍ ")
            .highlight_spacing(HighlightSpacing::Always);
        f.render_stateful_widget(list, left, &mut dl.list);
        if let Some(t) = dl.selected().cloned() {
            yt_detail(f, right, &t, &mut app.previews, tick);
        }
    }

    let dl = &mut app.dl;
    if let Some(j) = &dl.job {
        progress_overlay(f, area, tick, j);
    }
    if let Some(t) = &dl.confirm {
        let w = 64.min(area.width);
        let iw = w.saturating_sub(4) as usize;
        let sub: Vec<&str> = [t.kind.label(), t.album.as_str(), t.duration.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
        let lines = vec![
            Line::from(Span::styled("Download this?", Style::new().fg(TEXT).bold())),
            Line::raw(""),
            Line::from(vec![
                Span::styled(trunc(&t.title, iw.saturating_sub(t.artist.chars().count().min(iw / 2) + 5)), Style::new().fg(TEXT).bold()),
                Span::styled(format!("  {}", trunc(&t.artist, iw / 2)), Style::new().fg(ACCENT)),
            ]),
            Line::from(Span::styled(trunc(&sub.join(" · "), iw), Style::new().fg(MUTED))),
            Line::raw(""),
            Line::from(Span::styled(trunc(&format!("→ {}.{}", t.file_stem(), crate::ytmusic::EXT), iw), Style::new().fg(CHANGED))),
            Line::from(Span::styled(trunc(&format!("  in {}  ·  MP3 320 kbps", tilde(&app.music_dir)), iw), Style::new().fg(MUTED))),
            Line::raw(""),
            Line::from(vec![
                Span::styled(" y ", Style::new().fg(Color::Black).bg(ACCENT).bold()), Span::styled(" Download   ", Style::new().fg(TEXT)),
                Span::styled(" n ", Style::new().fg(Color::Black).bg(BAD).bold()), Span::styled(" Cancel", Style::new().fg(TEXT)),
            ]),
        ];
        let h = lines.len() as u16 + 2;
        let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h.min(area.height) };
        f.render_widget(Clear, r);
        let block = panel(title("Confirm", true), true);
        let inner = block.inner(r);
        f.render_widget(block, r);
        f.render_widget(Paragraph::new(lines), inner);
    }
    if let Some(m) = dl.menu.as_mut() {
        let done = [m.tagged, m.lyrics, false];
        let items: Vec<ListItem> = DL_ACTIONS.iter().enumerate().map(|(i, a)| {
            let cancel = i == DL_ACTIONS.len() - 1;
            ListItem::new(Line::from(vec![
                Span::styled(if cancel { "✕ " } else { "♪ " }, Style::new().fg(if cancel { BAD } else { ACCENT })),
                Span::styled(*a, Style::new().fg(TEXT)),
                Span::styled(if done[i] { "  ✓ saved" } else { "" }, Style::new().fg(ACCENT)),
            ]))
        }).collect();
        let name = m.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        popup(f, area, &format!("Downloaded ✓ {}", trunc(&name, 34)), items, &mut m.list, 52);
    }
}

/// Cover on top, everything YouTube Music told us below (mirrors `detail`).
fn yt_detail(f: &mut Frame, area: Rect, t: &Item, previews: &mut std::collections::HashMap<String, ratatui_image::protocol::StatefulProtocol>, tick: usize) {
    let block = panel(title(&format!("{} info", t.kind.label()), false), false);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let meta_h = 10u16.min(inner.height.saturating_sub(4));
    let art_h = inner.height.saturating_sub(meta_h + 1);
    let [art, _, meta] = Layout::vertical([Constraint::Length(art_h), Constraint::Length(1), Constraint::Length(meta_h)]).areas(inner);
    // album art is square; video thumbnails are 4:3
    let ratio = if t.kind == Kind::Song { 2 } else { 3 };
    let aw = (art.height * ratio).min(art.width);
    let art = Rect { x: art.x + (art.width - aw) / 2, width: aw, ..art };
    let loading = format!("{} loading art", SPIN[tick / 2 % 10]);
    let proto = t.thumb.as_ref().and_then(|u| previews.get_mut(u));
    thumb(f, art, proto, if t.thumb.is_some() { &loading } else { "no art" });

    let dash = |s: &str| if s.is_empty() { "—".to_string() } else { s.to_string() };
    let vw = (meta.width as usize).saturating_sub(11);
    let row = |k: &str, v: String| Line::from(vec![
        Span::styled(format!("{k:<11}"), Style::new().fg(MUTED)),
        Span::styled(fit(&v, vw), Style::new().fg(TEXT)),
    ]);
    let (count_label, count) = match t.plays.rsplit_once(' ') {
        Some((n, "views")) => ("Views", n.to_string()),
        Some((n, _)) => ("Plays", n.to_string()),
        None => ("Plays", String::new()),
    };
    let lines = vec![
        Line::from(vec![
            Span::styled(fit(&t.title, (meta.width as usize).saturating_sub(3)), Style::new().fg(TEXT).bold()),
            Span::styled(if t.explicit { "  E" } else { "" }, Style::new().fg(MUTED)),
        ]),
        Line::from(Span::styled(fit(&t.artist, meta.width as usize), Style::new().fg(ACCENT))),
        Line::raw(""),
        Line::from(vec![Span::styled(format!("{:<11}", "Type"), Style::new().fg(MUTED)), t.kind.label().fg(match t.kind { Kind::Song => ACCENT, Kind::MusicVideo => CHANGED, Kind::Video => TEXT })]),
        row("Album", dash(&t.album)),
        row("Length", dash(&t.duration)),
        row(count_label, dash(&count)),
        row("Explicit", if t.explicit { "yes".into() } else { "no".into() }),
        row("Video ID", t.video_id.clone()),
        row("Saves as", format!("{}.{}", t.file_stem(), crate::ytmusic::EXT)),
    ];
    f.render_widget(Paragraph::new(lines), meta);
}

/// Download progress: a real percentage while yt-dlp reports one, a moving bar otherwise.
fn progress_overlay(f: &mut Frame, area: Rect, tick: usize, j: &Job) {
    let w = 60.min(area.width);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(8) / 2, width: w, height: 8.min(area.height) };
    f.render_widget(Clear, r);
    let block = panel(title("Downloading", true), true);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let bar_w = inner.width.saturating_sub(7) as usize;
    let (bar, pct) = match j.progress {
        Some(p) if p < 1.0 => {
            let n = (p * bar_w as f64).round() as usize;
            (format!("{}{}", "█".repeat(n), "░".repeat(bar_w - n.min(bar_w))), format!(" {:>4.0}%", p * 100.0))
        }
        _ => {
            let seg = (bar_w / 4).max(3);
            let span = bar_w.saturating_sub(seg).max(1);
            let t = tick % (span * 2);
            let pos = if t < span { t } else { span * 2 - t };
            ((0..bar_w).map(|i| if i >= pos && i < pos + seg { '█' } else { '░' }).collect(), String::new())
        }
    };
    let iw = inner.width as usize;
    let lines = vec![
        Line::from(vec![Span::styled(format!("{} ", SPIN[tick / 2 % 10]), Style::new().fg(ACCENT).bold()), Span::styled(j.stage, Style::new().fg(TEXT).bold())]),
        Line::from(Span::styled(trunc(&format!("{} — {}", j.item.title, j.item.artist), iw), Style::new().fg(MUTED))),
        Line::from(Span::styled(trunc(&format!("→ {}.{}", j.stem, crate::ytmusic::EXT), iw), Style::new().fg(DIM))),
        Line::raw(""),
        Line::from(vec![Span::styled(bar, Style::new().fg(ACCENT)), Span::styled(pct, Style::new().fg(TEXT).bold())]),
        Line::from(Span::styled(format!("{:.1}s", j.started.elapsed().as_secs_f32()), Style::new().fg(DIM))),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}
