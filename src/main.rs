#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![allow(dead_code)]

use chrono::TimeZone;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, ColorImage, Context, FontId, Id, Key, Layout, Margin,
    Painter, Rect, RichText, Rounding, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ACCENT: Color32 = Color32::from_rgb(0x00, 0x5C, 0x80);
const SLIDER: Color32 = Color32::from_rgb(0x00, 0x9E, 0xE0);
const ACCENT_TEXT: Color32 = Color32::from_rgb(0x5A, 0xAA, 0xFF);
const PIN_BG: Color32 = Color32::from_rgb(0x03, 0x1B, 0x26);
const PIN_TITLE: Color32 = Color32::from_rgb(0xB8, 0xE2, 0xF5);
const PIN_META: Color32 = Color32::from_rgb(0x7F, 0xB4, 0xCC);
const PIN_COMMENT: Color32 = Color32::from_rgb(0x6C, 0x9E, 0xB5);
const TEXT2: Color32 = Color32::from_gray(150);
const ERR: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);
const GREEN_TEXT: Color32 = Color32::from_rgb(0x8F, 0xB3, 0x3A);
const UV_FULL: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn ago(t: i64, now: i64) -> String {
    let d = (now - t).max(0);
    if d < 60 {
        format!("{}s ago", d)
    } else if d < 3600 {
        format!("{}m ago", d / 60)
    } else if d < 86_400 {
        format!("{}h ago", d / 3600)
    } else if d < 86_400 * 30 {
        format!("{}d ago", d / 86_400)
    } else if d < 86_400 * 365 {
        format!("{}mo ago", d / (86_400 * 30))
    } else {
        format!("{}y ago", d / (86_400 * 365))
    }
}

fn abs_time(t: i64) -> String {
    chrono::Local
        .timestamp_opt(t, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn fmt_size(b: u64) -> String {
    if b < 1024 {
        format!("{} B", b)
    } else if b < 1024 * 1024 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{:.2} MB", b as f64 / 1_048_576.0)
    }
}

fn fnv(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        if let Some(e) = tail.find(';').filter(|&e| e <= 10) {
            let ent = &tail[1..e];
            let rep: Option<String> = match ent {
                "amp" => Some("&".into()),
                "lt" => Some("<".into()),
                "gt" => Some(">".into()),
                "quot" => Some("\"".into()),
                "apos" => Some("'".into()),
                "nbsp" => Some(" ".into()),
                _ => ent.strip_prefix('#').and_then(|n| {
                    let code = if let Some(h) = n.strip_prefix('x').or_else(|| n.strip_prefix('X')) {
                        u32::from_str_radix(h, 16).ok()
                    } else {
                        n.parse::<u32>().ok()
                    };
                    code.and_then(char::from_u32).map(|c| c.to_string())
                }),
            };
            if let Some(r) = rep {
                out.push_str(&r);
                rest = &tail[e + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

fn html_to_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut tag = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        if in_tag {
            if c == '>' {
                in_tag = false;
                if tag.to_ascii_lowercase().starts_with("br") {
                    out.push('\n');
                }
                tag.clear();
            } else {
                tag.push(c);
            }
        } else if c == '<' {
            in_tag = true;
            tag.clear();
        } else {
            out.push(c);
        }
    }
    decode_entities(&out)
}

fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn sanitize_filename(s: &str) -> String {
    s.chars().map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() { '_' } else { c }).collect()
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

fn find_ffmpeg() -> Option<PathBuf> {
    let mut cands = vec![exe_dir().join("ffmpeg.exe"), exe_dir().join("ffmpeg"), exe_dir().join("ffmpeg").join("bin").join("ffmpeg.exe")];
    cands.push(PathBuf::from("ffmpeg"));
    for c in cands {
        let mut cmd = Command::new(&c);
        cmd.arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).stdin(Stdio::null());
        hide_console(&mut cmd);
        if cmd.status().map(|s| s.success()).unwrap_or(false) {
            return Some(c);
        }
    }
    None
}

fn settings_file() -> PathBuf {
    exe_dir().join("rustchan_settings.json")
}

fn history_file() -> PathBuf {
    exe_dir().join("rustchan_history.json")
}

fn tmp_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

fn write_atomic(path: &Path, data: &str) -> bool {
    let tmp = tmp_path(path);
    if std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return true;
    }
    std::fs::write(path, data).is_ok()
}

fn load_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    let tmp = tmp_path(path);
    for p in [path, tmp.as_path()] {
        if let Ok(s) = std::fs::read_to_string(p) {
            if let Ok(v) = serde_json::from_str::<T>(&s) {
                return v;
            }
        }
    }
    if path.exists() {
        let _ = std::fs::copy(path, path.with_extension("bad"));
    }
    T::default()
}

const ICON_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon.bin"));

fn make_icon() -> Arc<egui::IconData> {
    if let Ok(im) = image::load_from_memory(ICON_BYTES) {
        let im = im.to_rgba8();
        let (w, h) = im.dimensions();
        return Arc::new(egui::IconData { rgba: im.into_raw(), width: w, height: h });
    }
    const N: usize = 64;
    const SS: usize = 3;
    fn seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let (cx, cy) = (ax + dx * t, ay + dy * t);
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    }
    fn in_bg(x: f32, y: f32) -> bool {
        let (qx, qy) = ((x - 32.0).abs() - 18.0, (y - 32.0).abs() - 18.0);
        let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0);
        d <= 14.0
    }
    fn in_r(x: f32, y: f32) -> bool {
        let stem = (16.0..24.0).contains(&x) && (13.0..51.0).contains(&y);
        let top = (16.0..30.0).contains(&x) && (13.0..19.5).contains(&y);
        let mid = (16.0..30.0).contains(&x) && (31.5..38.0).contains(&y);
        let d = ((x - 30.0).powi(2) + (y - 25.5).powi(2)).sqrt();
        let bowl = x >= 30.0 && (6.0..=12.5).contains(&d);
        let leg = y >= 36.0 && y <= 52.0 && seg(x, y, 31.0, 38.0, 45.0, 51.0) <= 3.6;
        stem || top || mid || bowl || leg
    }
    let mut rgba = vec![0u8; N * N * 4];
    for py in 0..N {
        for px in 0..N {
            let (mut bg, mut fg) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = px as f32 + (sx as f32 + 0.5) / SS as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SS as f32;
                    if in_bg(x, y) {
                        bg += 1;
                        if in_r(x, y) {
                            fg += 1;
                        }
                    }
                }
            }
            let total = (SS * SS) as f32;
            let l = if bg > 0 { fg as f32 / bg as f32 } else { 0.0 };
            let mix = |a: f32, b: f32| (a + (b - a) * l).round() as u8;
            let i = (py * N + px) * 4;
            rgba[i] = mix(10.0, 255.0);
            rgba[i + 1] = mix(10.0, 255.0);
            rgba[i + 2] = mix(10.0, 255.0);
            rgba[i + 3] = (bg as f32 / total * 255.0).round() as u8;
        }
    }
    Arc::new(egui::IconData { rgba, width: N as u32, height: N as u32 })
}


struct SeekHold {
    url: String,
    target: f32,
    at: Instant,
    applied: bool,
}

fn title_bar(ctx: &Context, id: &str, title: &str, full: bool) -> bool {
    let mut close = false;
    let maxi = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    egui::TopBottomPanel::top(Id::new(("titlebar", id))).exact_height(22.0).frame(egui::Frame::none().fill(Color32::from_gray(0x15))).show(ctx, |ui| {
        let rect = ui.max_rect();
        let drag = ui.interact(rect, Id::new(("tb_drag", id)), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if full && drag.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maxi));
        }
        let bw = 30.0;
        let n = if full { 3 } else { 1 };
        {
            let p = ui.painter();
            let avail = (rect.width() - bw * n as f32 - 20.0).max(20.0);
            let mut job = egui::text::LayoutJob::simple(title.to_owned(), FontId::proportional(12.0), Color32::from_gray(0xC4), avail);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            job.wrap.overflow_character = Some('…');
            let gal = p.layout_job(job);
            let pos = pos2(rect.min.x + 10.0, rect.center().y - gal.size().y / 2.0);
            p.galley(pos, gal, Color32::from_gray(0xC4));
        }
        for k in 0..n {
            let r = Rect::from_min_size(pos2(rect.max.x - bw * (k as f32 + 1.0), rect.min.y), vec2(bw, rect.height()));
            let resp = ui.interact(r, Id::new(("tb_btn", id, k)), Sense::click());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(r, Rounding::ZERO, if k == 0 { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { Color32::from_white_alpha(22) });
            }
            let c = r.center();
            let st = Stroke::new(1.1_f32, Color32::from_gray(0xD0));
            match k {
                0 => {
                    p.line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], st);
                    p.line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], st);
                }
                1 => {
                    if maxi {
                        p.rect_stroke(Rect::from_center_size(c + vec2(-0.8, 0.8), vec2(6.5, 6.5)), Rounding::ZERO, st);
                        p.line_segment([c + vec2(-0.8, -2.5), c + vec2(3.5, -2.5)], st);
                        p.line_segment([c + vec2(3.5, -2.5), c + vec2(3.5, 1.8)], st);
                    } else {
                        p.rect_stroke(Rect::from_center_size(c, vec2(7.0, 7.0)), Rounding::ZERO, st);
                    }
                }
                _ => {
                    p.line_segment([c + vec2(-4.0, 0.0), c + vec2(4.0, 0.0)], st);
                }
            }
            if resp.clicked() {
                match k {
                    0 => {
                        close = true;
                        if full {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maxi)),
                    _ => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                }
            }
        }
    });
    close
}

fn resize_handles(ctx: &Context) {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    let r = ctx.screen_rect();
    const G: f32 = 15.0;
    {
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("size_grip")));
        let br = r.max;
        p.add(egui::Shape::convex_polygon(vec![pos2(br.x - G, br.y), br, pos2(br.x, br.y - G)], ctx.style().visuals.panel_fill, Stroke::new(1.0_f32, Color32::from_gray(0x70))));
    }
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !r.contains(p) {
        return;
    }
    let m = 6.0;
    let c = 12.0;
    let (left, right, top, bottom) = (p.x < r.min.x + m, p.x > r.max.x - m, p.y < r.min.y + m, p.y > r.max.y - m);
    let (cl, cr, ct, cb) = (p.x < r.min.x + c, p.x > r.max.x - c, p.y < r.min.y + c, p.y > r.max.y - c);
    let grip = (r.max.x - p.x) + (r.max.y - p.y) < G + 3.0;
    use egui::ResizeDirection as D;
    let (dir, cur) = if grip {
        (D::SouthEast, egui::CursorIcon::ResizeNwSe)
    } else if (left || top) && cl && ct {
        (D::NorthWest, egui::CursorIcon::ResizeNwSe)
    } else if (right || bottom) && cr && cb {
        (D::SouthEast, egui::CursorIcon::ResizeNwSe)
    } else if (right || top) && cr && ct {
        (D::NorthEast, egui::CursorIcon::ResizeNeSw)
    } else if (left || bottom) && cl && cb {
        (D::SouthWest, egui::CursorIcon::ResizeNeSw)
    } else if left {
        (D::West, egui::CursorIcon::ResizeHorizontal)
    } else if right {
        (D::East, egui::CursorIcon::ResizeHorizontal)
    } else if top {
        (D::North, egui::CursorIcon::ResizeVertical)
    } else if bottom {
        (D::South, egui::CursorIcon::ResizeVertical)
    } else {
        return;
    };
    ctx.set_cursor_icon(cur);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
    }
}

fn window_border(ctx: &Context) {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("win_border")));
    p.rect_stroke(ctx.screen_rect().shrink(0.5), Rounding::ZERO, Stroke::new(1.0, Color32::from_gray(0x44)));
}


#[derive(Deserialize, Clone, Default, Debug)]
#[serde(default)]
struct Post {
    no: u64,
    time: i64,
    name: String,
    trip: String,
    id: String,
    country_name: String,
    sub: String,
    com: String,
    filename: String,
    ext: String,
    w: u32,
    h: u32,
    tim: u64,
    fsize: u64,
    replies: u32,
    images: u32,
    filedeleted: u8,
}

impl Post {
    fn has_file(&self) -> bool {
        self.tim > 0 && !self.ext.is_empty() && self.filedeleted == 0
    }
    fn file_url(&self, b: &str) -> String {
        format!("https://i.4cdn.org/{}/{}{}", b, self.tim, self.ext)
    }
    fn thumb_url(&self, b: &str) -> String {
        format!("https://i.4cdn.org/{}/{}s.jpg", b, self.tim)
    }
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct BoardInfo {
    board: String,
    title: String,
    ws_board: u8,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BoardsResp {
    boards: Vec<BoardInfo>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct CatalogPage {
    threads: Vec<Post>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct ThreadResp {
    posts: Vec<Post>,
}

#[derive(Clone, Copy, PartialEq)]
enum MediaKind {
    Image,
    Video,
    Other,
}

#[derive(Clone)]
struct MediaItem {
    post_idx: usize,
    no: u64,
    url: String,
    thumb: String,
    ext: String,
    w: u32,
    h: u32,
    fsize: u64,
}

impl MediaItem {
    fn kind(&self, ffmpeg: bool) -> MediaKind {
        match self.ext.to_lowercase().as_str() {
            ".jpg" | ".jpeg" | ".png" | ".webp" | ".bmp" => MediaKind::Image,
            ".gif" => {
                if ffmpeg {
                    MediaKind::Video
                } else {
                    MediaKind::Image
                }
            }
            ".webm" | ".mp4" => {
                if ffmpeg {
                    MediaKind::Video
                } else {
                    MediaKind::Other
                }
            }
            _ => MediaKind::Other,
        }
    }
}

fn build_media(board: &str, posts: &[Post]) -> Vec<MediaItem> {
    posts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.has_file())
        .map(|(i, p)| MediaItem {
            post_idx: i,
            no: p.no,
            url: p.file_url(board),
            thumb: p.thumb_url(board),
            ext: p.ext.clone(),
            w: p.w,
            h: p.h,
            fsize: p.fsize,
        })
        .collect()
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Default)]
enum SortMode {
    Newest,
    #[default]
    #[serde(alias = "Bump", alias = "Replies", alias = "Oldest")]
    Images,
}

impl SortMode {
    const ALL: [SortMode; 2] = [SortMode::Images, SortMode::Newest];
    fn label(self) -> &'static str {
        match self {
            SortMode::Images => "Most images",
            SortMode::Newest => "Newest",
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct GridSettings {
    columns: u32,
    card_width: f32,
    thumb_height: f32,
    gap: f32,
    comment_lines: u8,
    title_size: f32,
    comment_size: f32,
    rounding: f32,
    pin_border: f32,
    crop_thumbs: bool,
    show_title: bool,
    show_meta: bool,
    show_images: bool,
    show_time: bool,
    show_tags: bool,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            columns: 0,
            card_width: 170.0,
            thumb_height: 110.0,
            gap: 6.0,
            comment_lines: 1,
            title_size: 12.5,
            comment_size: 11.0,
            rounding: 2.0,
            pin_border: 7.0,
            crop_thumbs: true,
            show_title: true,
            show_meta: true,
            show_images: true,
            show_time: true,
            show_tags: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Filter {
    enabled: bool,
    pattern: String,
    regex: bool,
    tag: String,
    color: [u8; 3],
    auto_pin: bool,
    hide: bool,
    boards: String,
}

impl Default for Filter {
    fn default() -> Self {
        Self { enabled: true, pattern: String::new(), regex: false, tag: String::new(), color: [0x00, 0x96, 0x88], auto_pin: true, hide: false, boards: String::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct WinState {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    maximized: bool,
    valid: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct ThreadMemo {
    pos_no: u64,
    index: usize,
    seen: Vec<u64>,
    title: String,
    stamp: i64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct History {
    memos: HashMap<String, ThreadMemo>,
    last_thread: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Settings {
    boards: Vec<String>,
    last_board: String,
    pinned: Vec<String>,
    unpinned: Vec<String>, 
    filters: Vec<Filter>,
    grid: GridSettings,
    sort: SortMode,
    #[serde(default)]
    grid_ver: u32,
    win: WinState,
    auto_on: bool,
    auto_secs: u32,
    auto_hide_strip: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            boards: ["g", "a", "v", "vg", "wg"].iter().map(|s| s.to_string()).collect(),
            last_board: "g".into(),
            pinned: vec![],
            unpinned: vec![],
            filters: vec![],
            grid: GridSettings::default(),
            sort: SortMode::Images,
            grid_ver: 3,
            win: WinState::default(),
            auto_on: false,
            auto_secs: 11,
            auto_hide_strip: true,
        }
    }
}

enum Matcher {
    Plain(Vec<String>),
    Re(regex::Regex),
}

struct CompiledFilter {
    m: Matcher,
    tag: String,
    color: [u8; 3],
    auto_pin: bool,
    hide: bool,
    boards: Vec<String>,
}

fn compile_filters(fs: &[Filter]) -> Vec<CompiledFilter> {
    fs.iter()
        .filter(|f| f.enabled && !f.pattern.trim().is_empty())
        .filter_map(|f| {
            let m = if f.regex {
                Matcher::Re(regex::RegexBuilder::new(&f.pattern).case_insensitive(true).build().ok()?)
            } else {
                Matcher::Plain(f.pattern.split(|c: char| c == ',' || c == '\n').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect())
            };
            Some(CompiledFilter {
                m,
                tag: f.tag.trim().to_string(),
                color: f.color,
                auto_pin: f.auto_pin,
                hide: f.hide,
                boards: f.boards.split(',').map(|s| s.trim().trim_matches('/').to_lowercase()).filter(|s| !s.is_empty()).collect(),
            })
        })
        .collect()
}

struct ThreadView {
    op: Post,
    key: String,
    key_no: String,
    title: String,
    comment: String,
    search: String,
    thumb: Option<String>,
    tags: Vec<(String, Color32)>,
    auto_pin: bool,
    hidden: bool,
}

fn build_views(board: &str, posts: &[Post], filters: &[CompiledFilter]) -> Vec<ThreadView> {
    posts
        .iter()
        .map(|p| {
            let title = html_to_text(&p.sub);
            let comment = html_to_text(&p.com);
            let flat = comment.split_whitespace().collect::<Vec<_>>().join(" ");
            let hay = format!("{}\n{}\n{}{}", title, comment, p.filename, p.ext);
            let hay_l = hay.to_lowercase();
            let mut tags: Vec<(String, Color32)> = vec![];
            let mut auto_pin = false;
            let mut hidden = false;
            for f in filters {
                if !f.boards.is_empty() && !f.boards.iter().any(|b| b == board) {
                    continue;
                }
                let hit = match &f.m {
                    Matcher::Plain(t) => t.iter().any(|t| hay_l.contains(t)),
                    Matcher::Re(r) => r.is_match(&hay),
                };
                if hit {
                    if !f.tag.is_empty() && !tags.iter().any(|(t, _)| *t == f.tag) {
                        tags.push((f.tag.clone(), Color32::from_rgb(f.color[0], f.color[1], f.color[2])));
                    }
                    auto_pin |= f.auto_pin;
                    hidden |= f.hide;
                }
            }
            ThreadView {
                key: format!("{}/{}", board, p.no),
                key_no: p.no.to_string(),
                title: if title.trim().is_empty() { "(no subject)".into() } else { title.trim().to_string() },
                comment: flat,
                search: hay_l,
                thumb: if p.has_file() { Some(p.thumb_url(board)) } else { None },
                tags,
                auto_pin,
                hidden,
                op: p.clone(),
            }
        })
        .collect()
}

struct Tex {
    handle: TextureHandle,
    size: [usize; 2],
    tick: u64,
    full: bool,
}

struct Job {
    url: String,
    decode: bool,
    full: bool,
}

struct LoaderShared {
    queue: Mutex<VecDeque<Job>>,
    cv: Condvar,
    textures: Mutex<HashMap<String, Tex>>,
    inflight: Mutex<HashSet<String>>,
    failed: Mutex<HashSet<String>>,
    cache_dir: PathBuf,
    ctx: Context,
    agent: ureq::Agent,
}

fn cache_path(dir: &Path, url: &str) -> PathBuf {
    let ext = url.rsplit('.').next().filter(|e| e.len() <= 5 && !e.contains('/')).unwrap_or("bin");
    dir.join(format!("{:016x}.{}", fnv(url), ext))
}

fn fetch_to_cache(agent: &ureq::Agent, dir: &Path, url: &str) -> Result<PathBuf, String> {
    let path = cache_path(dir, url);
    if std::fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(path);
    }
    let resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    resp.into_reader().take(256 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, &buf).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn make_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent("Rustchan/1.0 (native desktop client)")
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
}

fn http_get_string(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent.get(url).call().map_err(|e| e.to_string())?.into_string().map_err(|e| e.to_string())
}

fn process_job(s: &LoaderShared, job: &Job) -> Result<(), String> {
    let path = fetch_to_cache(&s.agent, &s.cache_dir, &job.url)?;
    if job.decode {
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        let img = match image::load_from_memory(&bytes) {
            Ok(i) => i,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(e.to_string());
            }
        };
        let max_side: u32 = if job.full { 3000 } else { 512 };
        let img = if img.width().max(img.height()) > max_side {
            img.resize(max_side, max_side, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let ci = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let handle = s.ctx.load_texture(&job.url, ci, TextureOptions::LINEAR);
        s.textures.lock().unwrap().insert(job.url.clone(), Tex { handle, size, tick: 0, full: job.full });
    }
    Ok(())
}

fn worker(s: Arc<LoaderShared>) {
    loop {
        let job = {
            let mut q = s.queue.lock().unwrap();
            loop {
                if let Some(j) = q.pop_front() {
                    break j;
                }
                q = s.cv.wait(q).unwrap();
            }
        };
        if process_job(&s, &job).is_err() {
            s.failed.lock().unwrap().insert(job.url.clone());
        }
        s.inflight.lock().unwrap().remove(&job.url);
        s.ctx.request_repaint();
    }
}

impl LoaderShared {
    fn new(ctx: Context, cache_dir: PathBuf, agent: ureq::Agent) -> Arc<Self> {
        let s = Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            textures: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashSet::new()),
            failed: Mutex::new(HashSet::new()),
            cache_dir,
            ctx,
            agent,
        });
        for _ in 0..6 {
            let s2 = s.clone();
            std::thread::spawn(move || worker(s2));
        }
        s
    }

    fn request(&self, url: &str, decode: bool, full: bool, urgent: bool) {
        if decode && self.textures.lock().unwrap().contains_key(url) {
            return;
        }
        if !decode && self.file_ready(url).is_some() {
            return;
        }
        if self.failed.lock().unwrap().contains(url) {
            return;
        }
        let mut inflight = self.inflight.lock().unwrap();
        let mut q = self.queue.lock().unwrap();
        if inflight.contains(url) {
            if urgent {
                if let Some(pos) = q.iter().position(|j| j.url == url) {
                    if let Some(j) = q.remove(pos) {
                        q.push_front(j);
                    }
                }
            }
            return;
        }
        inflight.insert(url.to_string());
        let job = Job { url: url.to_string(), decode, full };
        if urgent {
            q.push_front(job);
        } else {
            q.push_back(job);
        }
        self.cv.notify_one();
    }

    fn texture(&self, url: &str, tick: u64) -> Option<(egui::TextureId, [usize; 2])> {
        let mut t = self.textures.lock().unwrap();
        t.get_mut(url).map(|x| {
            x.tick = tick;
            (x.handle.id(), x.size)
        })
    }

    fn file_ready(&self, url: &str) -> Option<PathBuf> {
        let p = cache_path(&self.cache_dir, url);
        if std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) {
            Some(p)
        } else {
            None
        }
    }

    fn is_failed(&self, url: &str) -> bool {
        self.failed.lock().unwrap().contains(url)
    }

    fn prune(&self, tick: u64) {
        if tick % 30 != 0 {
            return;
        }
        let mut t = self.textures.lock().unwrap();
        for (full, cap) in [(true, 8usize), (false, 2000usize)] {
            let mut v: Vec<(String, u64)> = t.iter().filter(|(_, x)| x.full == full).map(|(k, x)| (k.clone(), x.tick)).collect();
            if v.len() > cap {
                v.sort_by_key(|(_, tk)| *tk);
                for (k, _) in v.iter().take(v.len() - cap) {
                    t.remove(k);
                }
            }
        }
    }

    fn clear_cache(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.cache_dir) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        self.failed.lock().unwrap().clear();
    }
}

fn prune_old_cache(dir: &Path) {
    let limit = Duration::from_secs(7 * 86_400);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if let Ok(age) = m.modified().and_then(|t| t.elapsed().map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))) {
                    if age > limit {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
    }
}

struct VideoPlayer {
    speed: Arc<AtomicU64>,
    url: String,
    tex: TextureHandle,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    has_frame: Arc<AtomicBool>,
    err: Arc<Mutex<Option<String>>>,
    pos_ms: Arc<AtomicU64>,
    dur_ms: Arc<AtomicU64>,
    seek: Arc<Mutex<Option<f64>>>,
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn probe_duration(ffmpeg: &Path, path: &Path) -> f64 {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-i"]).arg(path).stdin(Stdio::null());
    hide_console(&mut cmd);
    let Ok(o) = cmd.output() else { return 0.0 };
    let t = String::from_utf8_lossy(&o.stderr).to_string();
    let Some(i) = t.find("Duration: ") else { return 0.0 };
    let d = t[i + 10..].split(',').next().unwrap_or("").trim().to_string();
    let mut it = d.split(':').map(|x| x.trim().parse::<f64>().ok());
    match (it.next().flatten(), it.next().flatten(), it.next().flatten()) {
        (Some(h), Some(m), Some(s)) => h * 3600.0 + m * 60.0 + s,
        _ => 0.0,
    }
}

impl VideoPlayer {
    fn start(ctx: &Context, ffmpeg: PathBuf, path: PathBuf, url: String, src_w: u32, src_h: u32, speed: f32) -> Self {
        let sw = (src_w.max(2).min(1280)) & !1;
        let sh = ((src_h.max(2) as u64 * sw as u64 / src_w.max(2) as u64) as u32).max(2) & !1;
        let (w, h) = (sw as usize, sh.max(2) as usize);
        let mut tex = ctx.load_texture(format!("video:{}", url), ColorImage::new([w, h], Color32::BLACK), TextureOptions::LINEAR);
        let p = Self {
            url,
            tex: tex.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            has_frame: Arc::new(AtomicBool::new(false)),
            err: Arc::new(Mutex::new(None)),
            pos_ms: Arc::new(AtomicU64::new(0)),
            dur_ms: Arc::new(AtomicU64::new(0)),
            seek: Arc::new(Mutex::new(None)),
            speed: Arc::new(AtomicU64::new((speed * 100.0) as u64)),
        };
        let speed = p.speed.clone();
        let (stop, paused, has_frame, err, ctx) = (p.stop.clone(), p.paused.clone(), p.has_frame.clone(), p.err.clone(), ctx.clone());
        let (pos_ms, dur_ms, seek) = (p.pos_ms.clone(), p.dur_ms.clone(), p.seek.clone());
        std::thread::spawn(move || {
            let dur = probe_duration(&ffmpeg, &path);
            dur_ms.store((dur * 1000.0) as u64, Ordering::Relaxed);
            ctx.request_repaint();
            let mut offset = 0.0f64;
            'outer: loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut cmd = Command::new(&ffmpeg);
                cmd.args(["-hide_banner", "-loglevel", "error"]);
                if offset > 0.0 {
                    cmd.args(["-ss", format!("{:.3}", offset).as_str()]);
                }
                cmd.args(["-stream_loop", "-1", "-i"])
                    .arg(&path)
                    .args(["-an", "-vf", &format!("scale={}:{}:flags=bilinear,fps=30", w, h), "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .stdin(Stdio::null());
                hide_console(&mut cmd);
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        *err.lock().unwrap() = Some(format!("ffmpeg failed to start: {e}"));
                        ctx.request_repaint();
                        return;
                    }
                };
                let mut out = child.stdout.take().unwrap();
                let mut buf = vec![0u8; w * h * 4];
                let rate = speed.load(Ordering::Relaxed) as f64 / 100.0;
                let start = Instant::now();
                let mut paused_total = Duration::ZERO;
                let mut n: u64 = 0;
                let mut show_one = true; 
                loop {
                    if stop.load(Ordering::Relaxed) {
                        let _ = child.kill();
                        let _ = child.wait();
                        break 'outer;
                    }
                    let req = seek.lock().unwrap().take();
                    if let Some(t) = req {
                        offset = if dur > 0.0 { t.clamp(0.0, (dur - 0.05).max(0.0)) } else { 0.0 };
                        let _ = child.kill();
                        let _ = child.wait();
                        continue 'outer;
                    }
                    if paused.load(Ordering::Relaxed) && !show_one {
                        let t = Instant::now();
                        while paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) && seek.lock().unwrap().is_none() {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        paused_total += t.elapsed();
                        continue;
                    }
                    if out.read_exact(&mut buf).is_err() {
                        if n == 0 && offset == 0.0 {
                            *err.lock().unwrap() = Some("Could not decode this video".into());
                            ctx.request_repaint();
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        break 'outer;
                    }
                    let due = start + paused_total + Duration::from_secs_f64(n as f64 / 30.0 / rate);
                    let now = Instant::now();
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                    tex.set(ColorImage::from_rgba_unmultiplied([w, h], &buf), TextureOptions::LINEAR);
                    has_frame.store(true, Ordering::Relaxed);
                    let mut posv = offset + n as f64 / 30.0;
                    if dur > 0.0 {
                        posv %= dur;
                    }
                    pos_ms.store((posv * 1000.0) as u64, Ordering::Relaxed);
                    ctx.request_repaint();
                    n += 1;
                    show_one = false;
                }
            }
        });
        p
    }
}

enum AudioCmd {
    Play(PathBuf, PathBuf, f64, f32),
    Stop,
    Pause(bool),
    Volume(f32),
}

struct PcmSource {
    rx: Receiver<Vec<i16>>,
    buf: Vec<i16>,
    pos: usize,
}

impl Iterator for PcmSource {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.pos >= self.buf.len() {
            match self.rx.try_recv() {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(mpsc::TryRecvError::Empty) => return Some(0),
                Err(mpsc::TryRecvError::Disconnected) => return None,
            }
        }
        let v = self.buf.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        Some(v)
    }
}

impl rodio::Source for PcmSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

fn spawn_pcm_reader(ffmpeg: PathBuf, path: PathBuf, start: f64, speed: f32, tx: mpsc::SyncSender<Vec<i16>>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut cmd = Command::new(ffmpeg);
        let ss = format!("{:.3}", start.max(0.0));
        cmd.args(["-hide_banner", "-loglevel", "error", "-ss", ss.as_str(), "-stream_loop", "-1", "-i"])
            .arg(&path)
            .args(["-af", &format!("atempo={}", speed), "-vn", "-f", "s16le", "-ac", "2", "-ar", "48000", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null());
        hide_console(&mut cmd);
        let Ok(mut child) = cmd.spawn() else { return };
        let mut out = child.stdout.take().unwrap();
        let mut buf = vec![0u8; 16384];
        while !stop.load(Ordering::Relaxed) {
            if out.read_exact(&mut buf).is_err() {
                break;
            }
            let samples: Vec<i16> = buf.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            if tx.send(samples).is_err() {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    });
}

fn audio_thread(rx: Receiver<AudioCmd>) {
    let out = rodio::OutputStream::try_default().ok();
    let mut sink: Option<rodio::Sink> = None;
    let mut stop: Option<Arc<AtomicBool>> = None;
    let mut vol = 0.5f32;
    for cmd in rx {
        match cmd {
            AudioCmd::Play(ff, path, start, speed) => {
                if let Some(s) = stop.take() {
                    s.store(true, Ordering::Relaxed);
                }
                if let Some(s) = sink.take() {
                    s.stop();
                }
                let Some((_, handle)) = &out else { continue };
                let Ok(s) = rodio::Sink::try_new(handle) else { continue };
                s.set_volume(vol);
                let flag = Arc::new(AtomicBool::new(false));
                let (tx, rx2) = mpsc::sync_channel::<Vec<i16>>(6);
                spawn_pcm_reader(ff, path, start, speed, tx, flag.clone());
                s.append(PcmSource { rx: rx2, buf: Vec::new(), pos: 0 });
                sink = Some(s);
                stop = Some(flag);
            }
            AudioCmd::Stop => {
                if let Some(s) = stop.take() {
                    s.store(true, Ordering::Relaxed);
                }
                if let Some(s) = sink.take() {
                    s.stop();
                }
            }
            AudioCmd::Pause(p) => {
                if let Some(s) = &sink {
                    if p {
                        s.pause()
                    } else {
                        s.play()
                    }
                }
            }
            AudioCmd::Volume(v) => {
                vol = v;
                if let Some(s) = &sink {
                    s.set_volume(v);
                }
            }
        }
    }
}

fn apply_theme(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
}

fn install_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    let cands = [
        ("segoeui", "segoeui.ttf"),
        ("seguisym", "seguisym.ttf"),
        ("yugoth", "YuGothR.ttc"),
        ("msgothic", "msgothic.ttc"),
        ("malgun", "malgun.ttf"),
        ("msyh", "msyh.ttc"),
    ];
    for (i, (name, file)) in cands.iter().enumerate() {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(name.to_string(), egui::FontData::from_owned(bytes));
            let prop = fonts.families.entry(egui::FontFamily::Proportional).or_default();
            prop.push(name.to_string()); 
            fonts.families.entry(egui::FontFamily::Monospace).or_default().push(name.to_string());
        }
    }
    ctx.set_fonts(fonts);
}

fn text_galley(ui: &Ui, text: &str, size: f32, color: Color32, width: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(size), color, width);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts(|f| f.layout_job(job))
}

fn paint_image(p: &Painter, rect: Rect, id: egui::TextureId, size: [usize; 2], cover: bool) {
    let ta = size[0].max(1) as f32 / size[1].max(1) as f32;
    let ra = rect.width() / rect.height().max(1.0);
    if cover {
        let uv = if ta > ra {
            let w = ra / ta;
            Rect::from_min_max(pos2(0.5 - w / 2.0, 0.0), pos2(0.5 + w / 2.0, 1.0))
        } else {
            let h = ta / ra;
            Rect::from_min_max(pos2(0.0, 0.5 - h / 2.0), pos2(1.0, 0.5 + h / 2.0))
        };
        p.image(id, rect, uv, Color32::WHITE);
    } else {
        p.image(id, fit_rect(rect, size[0] as f32, size[1] as f32), UV_FULL, Color32::WHITE);
    }
}

fn fit_rect(outer: Rect, w: f32, h: f32) -> Rect {
    let s = (outer.width() / w.max(1.0)).min(outer.height() / h.max(1.0));
    Rect::from_center_size(outer.center(), vec2(w * s, h * s))
}

fn chip(painter: &Painter, pos: Pos2Alias, text: &str, bg: Color32, fg: Color32, size: f32) -> Rect {
    let g = painter.layout_no_wrap(text.to_owned(), FontId::proportional(size), fg);
    let r = Rect::from_min_size(pos, g.size() + vec2(14.0, 6.0));
    painter.rect_filled(r, Rounding::same(r.height() / 2.0), bg);
    painter.galley(r.min + vec2(7.0, 3.0), g, fg);
    r
}
type Pos2Alias = egui::Pos2;

fn paint_speaker(p: &Painter, c: egui::Pos2, on: bool, color: Color32) {
    const S: f32 = 0.78;
    let q = |dx: f32, dy: f32| pos2(c.x + dx * S, c.y + dy * S);
    p.rect_filled(Rect::from_min_max(q(-9.0, -3.5), q(-4.0, 3.5)), Rounding::ZERO, color);
    p.add(egui::Shape::convex_polygon(vec![q(-4.0, -3.5), q(1.0, -8.0), q(1.0, 8.0), q(-4.0, 3.5)], color, Stroke::NONE));
    if on {
        for r in [5.0f32, 9.0] {
            let pts: Vec<egui::Pos2> = (-4..=4).map(|i| {
                let a = i as f32 * 0.14 * std::f32::consts::PI / 2.0 * 2.0 / 2.0;
                q(2.0 + r * a.cos(), r * a.sin())
            }).collect();
            p.add(egui::Shape::line(pts, Stroke::new(1.4, color)));
        }
    } else {
        p.line_segment([q(4.0, -4.0), q(11.0, 4.0)], Stroke::new(1.6, color));
        p.line_segment([q(4.0, 4.0), q(11.0, -4.0)], Stroke::new(1.6, color));
    }
}

fn paint_caret(p: &Painter, c: egui::Pos2, down: bool, color: Color32) {
    let d = if down { 1.0 } else { -1.0 };
    let pts = vec![pos2(c.x - 4.5, c.y - 2.0 * d), pos2(c.x, c.y + 2.5 * d), pos2(c.x + 4.5, c.y - 2.0 * d)];
    p.add(egui::Shape::line(pts, Stroke::new(1.7, color)));
}

fn fit_text(painter: &Painter, text: &str, size: f32, max_w: f32) -> String {
    let width = |t: &str| painter.layout_no_wrap(t.to_owned(), FontId::proportional(size), Color32::WHITE).size().x;
    if width(text) <= max_w {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let t: String = chars.iter().collect::<String>() + "…";
        if width(&t) <= max_w {
            return t;
        }
    }
    "…".to_owned()
}

fn fmt_clock(t: f32) -> String {
    let s = t.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn thin_slider(ui: &mut Ui, painter: &Painter, rect: Rect, id: Id, frac: f32) -> Option<(f32, bool)> {
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let (l, r) = (rect.left() + 6.0, rect.right() - 6.0);
    let mut f = frac.clamp(0.0, 1.0);
    let mut out = None;
    let down = resp.is_pointer_button_down_on();
    let released = resp.clicked() || resp.drag_stopped();
    if down || released {
        if let Some(p) = resp.interact_pointer_pos() {
            f = ((p.x - l) / (r - l).max(1.0)).clamp(0.0, 1.0);
            out = Some((f, released && !down));
        }
    }
    let cy = rect.center().y;
    let hx = l + (r - l) * f;
    painter.line_segment([pos2(l, cy), pos2(r, cy)], Stroke::new(2.0, SLIDER.gamma_multiply(0.35)));
    painter.line_segment([pos2(l, cy), pos2(hx, cy)], Stroke::new(2.0, SLIDER));
    let hh = if resp.hovered() || down { 14.0 } else { 11.0 };
    painter.rect_filled(Rect::from_center_size(pos2(hx, cy), vec2(6.0, hh)), Rounding::same(1.0), SLIDER);
    out
}

fn paint_play(p: &Painter, c: egui::Pos2, color: Color32) {
    p.add(egui::Shape::convex_polygon(vec![pos2(c.x - 4.0, c.y - 6.0), pos2(c.x - 4.0, c.y + 6.0), pos2(c.x + 6.0, c.y)], color, Stroke::NONE));
}

fn paint_pause(p: &Painter, c: egui::Pos2, color: Color32) {
    p.rect_filled(Rect::from_min_max(pos2(c.x - 5.0, c.y - 6.0), pos2(c.x - 1.8, c.y + 6.0)), Rounding::ZERO, color);
    p.rect_filled(Rect::from_min_max(pos2(c.x + 1.8, c.y - 6.0), pos2(c.x + 5.0, c.y + 6.0)), Rounding::ZERO, color);
}

fn paint_chevron(p: &Painter, c: egui::Pos2, left: bool, active: bool) {
    p.rect_filled(Rect::from_center_size(c, vec2(18.0, 48.0)), Rounding::same(2.0), Color32::from_black_alpha(if active { 180 } else { 90 }));
    let d = if left { -1.0 } else { 1.0 };
    let pts = vec![pos2(c.x - 2.5 * d, c.y - 6.0), pos2(c.x + 2.5 * d, c.y), pos2(c.x - 2.5 * d, c.y + 6.0)];
    p.add(egui::Shape::line(pts, Stroke::new(1.8, Color32::WHITE)));
}

type BoardCat = (&'static str, bool, usize, &'static [(&'static str, &'static str)]);
const CATS: &[BoardCat] = &[
    ("Japanese Culture", false, 0, &[("a", "Anime & Manga"), ("c", "Anime/Cute"), ("w", "Anime/Wallpapers"), ("m", "Mecha"), ("cgl", "Cosplay & EGL"), ("cm", "Cute/Male"), ("f", "Flash"), ("n", "Transportation"), ("jp", "Otaku Culture"), ("vt", "Virtual YouTubers")]),
    ("Video Games", false, 0, &[("v", "Video Games"), ("vg", "Video Game Generals"), ("vm", "Video Games/Multiplayer"), ("vmg", "Video Games/Mobile"), ("vp", "Pokémon"), ("vr", "Retro Games"), ("vrpg", "Video Games/RPG"), ("vst", "Video Games/Strategy")]),
    ("Interests", false, 1, &[("co", "Comics & Cartoons"), ("g", "Technology"), ("tv", "Television & Film"), ("k", "Weapons"), ("o", "Auto"), ("an", "Animals & Nature"), ("tg", "Traditional Games"), ("sp", "Sports"), ("xs", "Extreme Sports"), ("pw", "Professional Wrestling"), ("sci", "Science & Math"), ("his", "History & Humanities"), ("int", "International"), ("out", "Outdoors"), ("toy", "Toys")]),
    ("Creative", false, 2, &[("i", "Oekaki"), ("po", "Papercraft & Origami"), ("p", "Photography"), ("ck", "Food & Cooking"), ("ic", "Artwork/Critique"), ("wg", "Wallpapers/General"), ("lit", "Literature"), ("mu", "Music"), ("fa", "Fashion"), ("3", "3DCG"), ("gd", "Graphic Design"), ("diy", "Do-It-Yourself"), ("wsg", "Worksafe GIF"), ("qst", "Quests")]),
    ("Other", false, 3, &[("biz", "Business & Finance"), ("trv", "Travel"), ("fit", "Fitness"), ("x", "Paranormal"), ("adv", "Advice"), ("lgbt", "LGBT"), ("mlp", "Pony"), ("news", "Current News"), ("wsr", "Worksafe Requests"), ("vip", "Very Important Posts")]),
    ("Misc.", true, 3, &[("b", "Random"), ("r9k", "ROBOT9001"), ("pol", "Politically Incorrect"), ("bant", "International/Random"), ("soc", "Cams & Meetups"), ("s4s", "Shit 4chan Says")]),
    ("Adult", true, 4, &[("s", "Sexy Beautiful Women"), ("hc", "Hardcore"), ("hm", "Handsome Men"), ("h", "Hentai"), ("e", "Ecchi"), ("u", "Yuri"), ("d", "Hentai/Alternative"), ("y", "Yaoi"), ("t", "Torrents"), ("hr", "High Resolution"), ("gif", "Adult GIF"), ("aco", "Adult Cartoons")]),
];

enum Msg {
    Boards(Result<Vec<BoardInfo>, String>),
    Catalog(String, Result<Vec<Post>, String>),
    Thread(String, u64, Result<Vec<Post>, String>),
    Ffmpeg(Option<PathBuf>),
    Note(String),
}

#[derive(Default)]
struct CatalogData {
    posts: Vec<Post>,
    views: Vec<ThreadView>,
    built_version: u64,
    error: Option<String>,
}

struct Gallery {
    board: String,
    no: u64,
    title: String,
    posts: Vec<Post>,
    media: Vec<MediaItem>,
    index: usize,
    loading: bool,
    error: Option<String>,
    post_open: bool,
    drag_x: f32,
    paused: bool,
    scroll_strip: bool,
    preload_dirty: bool,
    last_preload: Instant,
    seen: HashSet<u64>,
    restore_no: Option<u64>,
    restore_idx: usize,
    zoom: f32,
    pan: Vec2,
    auto_t: f32,
    last_pos: f32,
    vid_done: bool,
    fail_t: f32,
    strip_hidden: bool,
    panel_open: bool,
    auto_open: bool,
}

impl Gallery {
    fn new(board: &str, op: &Post) -> Self {
        let title = html_to_text(&op.sub);
        let posts = vec![op.clone()];
        Self {
            board: board.to_string(),
            no: op.no,
            title: if title.trim().is_empty() { html_to_text(&op.com).chars().take(70).collect() } else { title },
            media: build_media(board, &posts),
            posts,
            index: 0,
            loading: true,
            error: None,
            post_open: false,
            drag_x: 0.0,
            paused: false,
            scroll_strip: true,
            preload_dirty: true,
            last_preload: Instant::now(),
            seen: HashSet::new(),
            restore_no: None,
            restore_idx: 0,
            zoom: 1.0,
            pan: Vec2::ZERO,
            auto_t: 0.0,
            last_pos: 0.0,
            vid_done: false,
            fail_t: 0.0,
            strip_hidden: false,
            panel_open: false,
            auto_open: false,
        }
    }

    fn set_posts(&mut self, posts: Vec<Post>) {
        if self.title.trim().is_empty() {
            if let Some(p) = posts.first() {
                let t = html_to_text(&p.sub);
                self.title = if t.trim().is_empty() { html_to_text(&p.com).chars().take(70).collect() } else { t };
            }
        }
        let restore = self.restore_no.take();
        let cur = restore.or_else(|| self.media.get(self.index).map(|m| m.no));
        self.media = build_media(&self.board, &posts);
        self.posts = posts;
        let by_no = cur.and_then(|n| self.media.iter().position(|m| m.no == n));
        self.index = match by_no {
            Some(i) => i,
            None if restore.is_some() => self.restore_idx.min(self.media.len().saturating_sub(1)),
            None => 0,
        };
        self.preload_dirty = true;
        self.scroll_strip = true;
    }

    fn go(&mut self, delta: i64) {
        let n = self.media.len() as i64;
        if n == 0 {
            return;
        }
        let new = (self.index as i64 + delta).clamp(0, n - 1) as usize;
        self.set_index(new);
    }

    fn set_index(&mut self, i: usize) {
        if i != self.index && i < self.media.len() {
            self.index = i;
            self.paused = false;
            self.drag_x = 0.0;
            self.zoom = 1.0;
            self.pan = Vec2::ZERO;
            self.auto_t = 0.0;
            self.last_pos = 0.0;
            self.vid_done = false;
            self.fail_t = 0.0;
            self.scroll_strip = true;
            self.preload_dirty = true;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CardAction {
    None,
    Open,
    TogglePin,
}

struct App {
    settings: Settings,
    settings_path: PathBuf,
    dirty: bool,
    last_save: Instant,
    loader: Arc<LoaderShared>,
    agent: ureq::Agent,
    ctx: Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    boards_all: Vec<BoardInfo>,
    catalogs: HashMap<String, CatalogData>,
    loading: HashSet<String>,
    current_board: String,
    filters_version: u64,
    search: String,
    gallery: Option<Gallery>,
    tick: u64,
    ffmpeg: Option<PathBuf>,
    ffmpeg_checked: bool,
    player: Option<VideoPlayer>,
    audio: Sender<AudioCmd>,
    muted: bool,
    volume: f32,
    show_boards: bool,
    show_filters: bool,
    board_filter: String,
    status: String,
    note: String,
    history: History,
    history_path: PathBuf,
    hist_dirty: bool,
    icon: Arc<egui::IconData>,
    filter_sel: usize,
    fboard_filter: String,
    seek_hold: Option<SeekHold>,
    panel_pin: bool,
    speed: f32,
    keep_speed: bool,
    speed_url: String,
    search_all: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        apply_theme(&ctx);
        install_fonts(&ctx);

        let settings_path = settings_file();
        let mut settings: Settings = load_json(&settings_path);
        if settings.grid_ver < 2 {
            settings.grid = GridSettings::default();
            settings.grid_ver = 2;
        }
        if settings.grid_ver < 3 {
            settings.grid.pin_border = 7.0; 
            settings.grid_ver = 3;
        }
        let history_path = history_file();
        let history: History = load_json(&history_path);

        let cache_dir = std::env::temp_dir().join("Rustchan");
        let _ = std::fs::create_dir_all(&cache_dir);
        {
            let d = cache_dir.clone();
            std::thread::spawn(move || prune_old_cache(&d));
        }
        let agent = make_agent();
        let loader = LoaderShared::new(ctx.clone(), cache_dir.clone(), agent.clone());
        let (tx, rx) = mpsc::channel();
        let (atx, arx) = mpsc::channel();
        std::thread::spawn(move || audio_thread(arx));

        let mut boards_all = vec![];
        if let Ok(s) = std::fs::read_to_string(cache_dir.join("boards.json")) {
            if let Ok(b) = serde_json::from_str::<BoardsResp>(&s) {
                boards_all = b.boards;
            }
        }
        {
            let (tx, agent, ctx, dir) = (tx.clone(), agent.clone(), ctx.clone(), cache_dir.clone());
            std::thread::spawn(move || {
                let r = http_get_string(&agent, "https://a.4cdn.org/boards.json").and_then(|s| {
                    let _ = std::fs::write(dir.join("boards.json"), &s);
                    serde_json::from_str::<BoardsResp>(&s).map_err(|e| e.to_string())
                });
                let _ = tx.send(Msg::Boards(r.map(|b| b.boards)));
                ctx.request_repaint();
            });
        }
        {
            let (tx, ctx) = (tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Ffmpeg(find_ffmpeg()));
                ctx.request_repaint();
            });
        }

        let current = if settings.boards.contains(&settings.last_board) { settings.last_board.clone() } else { settings.boards.first().cloned().unwrap_or_else(|| "g".into()) };
        let mut app = Self {
            settings,
            settings_path,
            dirty: false,
            last_save: Instant::now(),
            loader,
            agent,
            ctx,
            tx,
            rx,
            boards_all,
            catalogs: HashMap::new(),
            loading: HashSet::new(),
            current_board: current.clone(),
            filters_version: 1,
            search: String::new(),
            gallery: None,
            tick: 0,
            ffmpeg: None,
            ffmpeg_checked: false,
            player: None,
            audio: atx,
            muted: true,
            volume: 0.5,
            show_boards: false,
            show_filters: false,
            board_filter: String::new(),
            status: String::new(),
            note: String::new(),
            history,
            history_path,
            hist_dirty: false,
            icon: make_icon(),
            filter_sel: 0,
            fboard_filter: String::new(),
            seek_hold: None,
            panel_pin: false,
            speed: 1.0,
            keep_speed: false,
            speed_url: String::new(),
            search_all: false,
        };
        app.load_catalog(&current);
        app
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn save_now(&mut self) {
        if self.dirty {
            if let Ok(s) = serde_json::to_string_pretty(&self.settings) {
                if !write_atomic(&self.settings_path, &s) {
                    self.status = "Cannot write settings next to the .exe (folder is read-only?)".into();
                }
            }
            self.dirty = false;
        }
        if self.hist_dirty {
            if let Ok(s) = serde_json::to_string(&self.history) {
                let _ = write_atomic(&self.history_path, &s);
            }
            self.hist_dirty = false;
        }
        self.last_save = Instant::now();
    }

    fn track_window(&mut self, ctx: &Context) {
        let (inner, outer, maxi, mini) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.outer_rect, v.maximized.unwrap_or(false), v.minimized.unwrap_or(false))
        });
        if mini {
            return;
        }
        if maxi != self.settings.win.maximized {
            self.settings.win.maximized = maxi;
            self.dirty = true;
        }
        if maxi {
            return;
        }
        if let (Some(i), Some(o)) = (inner, outer) {
            let (x, y, w, h) = (o.min.x, o.min.y, i.width(), i.height());
            let win = &mut self.settings.win;
            let sane = w >= 200.0 && h >= 150.0 && x > -10000.0 && y > -10000.0 && x < 20000.0 && y < 20000.0;
            if sane && (!win.valid || (win.x - x).abs() > 0.5 || (win.y - y).abs() > 0.5 || (win.w - w).abs() > 0.5 || (win.h - h).abs() > 0.5) {
                win.x = x;
                win.y = y;
                win.w = w;
                win.h = h;
                win.valid = true;
                self.dirty = true;
            }
        }
    }

    fn load_catalog(&mut self, board: &str) {
        if self.loading.contains(board) {
            return;
        }
        self.loading.insert(board.to_string());
        let (tx, agent, ctx, b) = (self.tx.clone(), self.agent.clone(), self.ctx.clone(), board.to_string());
        std::thread::spawn(move || {
            let url = format!("https://a.4cdn.org/{}/catalog.json", b);
            let r = http_get_string(&agent, &url)
                .and_then(|s| serde_json::from_str::<Vec<CatalogPage>>(&s).map_err(|e| e.to_string()))
                .map(|pages| pages.into_iter().flat_map(|p| p.threads).collect::<Vec<_>>());
            let _ = tx.send(Msg::Catalog(b, r));
            ctx.request_repaint();
        });
    }

    fn switch_board(&mut self, board: &str) {
        self.current_board = board.to_string();
        self.settings.last_board = board.to_string();
        self.mark_dirty();
        if !self.catalogs.contains_key(board) {
            self.load_catalog(board);
        }
    }

    fn open_thread(&mut self, board: &str, op: &Post) {
        let key = format!("{}/{}", board, op.no);
        let mut g = Gallery::new(board, op);
        if let Some(m) = self.history.memos.get(&key) {
            g.seen = m.seen.iter().copied().collect();
            if m.pos_no != 0 {
                g.restore_no = Some(m.pos_no);
                g.restore_idx = m.index;
            }
        }
        {
            let title = g.title.clone();
            let e = self.history.memos.entry(key.clone()).or_default();
            if e.title.is_empty() {
                e.title = title;
            }
            e.stamp = now_secs();
        }
        self.history.last_thread = key;
        self.prune_history();
        self.hist_dirty = true;
        let cache = self.loader.cache_dir.join(format!("thread_{}_{}.json", board, op.no));
        let mut had_cache = false;
        if let Ok(txt) = std::fs::read_to_string(&cache) {
            if let Ok(t) = serde_json::from_str::<ThreadResp>(&txt) {
                if !t.posts.is_empty() {
                    g.set_posts(t.posts);
                    g.loading = false;
                    had_cache = true;
                }
            }
        }
        if !had_cache && g.restore_no.is_some() {
            g.media.clear();
            g.posts.clear();
        }
        self.gallery = Some(g);
        let (tx, agent, ctx, b, no) = (self.tx.clone(), self.agent.clone(), self.ctx.clone(), board.to_string(), op.no);
        std::thread::spawn(move || {
            let url = format!("https://a.4cdn.org/{}/thread/{}.json", b, no);
            let r = http_get_string(&agent, &url)
                .and_then(|s| {
                    let _ = std::fs::write(&cache, &s);
                    serde_json::from_str::<ThreadResp>(&s).map_err(|e| e.to_string())
                })
                .map(|t| t.posts);
            let _ = tx.send(Msg::Thread(b, no, r));
            ctx.request_repaint();
        });
    }

    fn next_thread(&mut self, board: &str, no: u64) -> Option<(String, Post)> {
        let key = format!("{}/{}", board, no);
        let q = self.search.trim().to_lowercase();
        let global = self.search_all && !q.is_empty();
        let mut lists: Vec<(Vec<String>, String)> = vec![];
        if global {
            lists.push((self.settings.boards.clone(), q.clone()));
        } else {
            lists.push((vec![self.current_board.clone()], q.clone()));
        }
        lists.push((vec![board.to_string()], String::new()));
        for (bl, qq) in lists {
            for b in &bl {
                self.ensure_views(b);
            }
            let entries = sorted_entries(&self.catalogs, &self.settings, &bl, &qq);
            let pos = entries.iter().position(|e| view_of(&self.catalogs, e).key == key);
            if let Some(i) = pos {
                return entries.get(i + 1).map(|e| (e.0.to_string(), view_of(&self.catalogs, e).op.clone()));
            }
        }
        None
    }

    fn prune_history(&mut self) {
        if self.history.memos.len() <= 500 {
            return;
        }
        let keep = self.history.last_thread.clone();
        let mut v: Vec<(i64, String)> = self.history.memos.iter().map(|(k, m)| (m.stamp, k.clone())).collect();
        v.sort();
        let excess = v.len() - 400;
        for (_, k) in v.into_iter().take(excess) {
            if k != keep {
                self.history.memos.remove(&k);
            }
        }
    }

    fn reopen_last(&mut self) {
        let key = self.history.last_thread.clone();
        let Some((board, no)) = key.split_once('/') else { return };
        let Ok(no) = no.parse::<u64>() else { return };
        let title = self.history.memos.get(&key).map(|m| m.title.clone()).unwrap_or_default();
        let op = Post { no, sub: title, ..Default::default() };
        let board = board.to_string();
        self.open_thread(&board, &op);
    }

    fn thread_auto(&self, key: &str) -> bool {
        let board = key.split('/').next().unwrap_or("");
        self.catalogs.get(board).map_or(false, |cd| cd.views.iter().any(|v| v.key == key && v.auto_pin))
    }

    fn is_pinned(&self, key: &str) -> bool {
        self.settings.pinned.iter().any(|k| k == key) || (self.thread_auto(key) && !self.settings.unpinned.iter().any(|k| k == key))
    }

    fn toggle_pin(&mut self, key: &str) {
        if self.is_pinned(key) {
            self.settings.pinned.retain(|k| k != key);
            if self.thread_auto(key) && !self.settings.unpinned.iter().any(|k| k == key) {
                self.settings.unpinned.push(key.to_string());
            }
        } else {
            self.settings.unpinned.retain(|k| k != key);
            self.settings.pinned.push(key.to_string());
        }
        self.mark_dirty();
    }

    fn start_copy(&mut self, url: String, name: String) {
        self.note = "Copying…".into();
        let (tx, agent, ctx, dir) = (self.tx.clone(), self.agent.clone(), self.ctx.clone(), self.loader.cache_dir.clone());
        std::thread::spawn(move || {
            let r = copy_to_clipboard(&agent, &dir, &url, &name);
            let _ = tx.send(Msg::Note(match r {
                Ok(()) => "Copied".into(),
                Err(e) => format!("Copy failed: {e}"),
            }));
            ctx.request_repaint();
        });
    }

    fn start_download(&mut self, url: String, name: String) {
        self.note = "Choose where to save…".into();
        let (tx, agent, ctx, dir) = (self.tx.clone(), self.agent.clone(), self.ctx.clone(), self.loader.cache_dir.clone());
        std::thread::spawn(move || {
            let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
            let mut dlg = rfd::FileDialog::new().set_title("Save file").set_file_name(name.as_str());
            if !ext.is_empty() {
                dlg = dlg.add_filter(ext.to_uppercase(), &[ext.as_str()]);
            }
            let Some(dest) = dlg.save_file() else {
                let _ = tx.send(Msg::Note(String::new()));
                ctx.request_repaint();
                return;
            };
            let _ = tx.send(Msg::Note("Saving…".into()));
            ctx.request_repaint();
            let r = fetch_to_cache(&agent, &dir, &url).and_then(|p| std::fs::copy(p, &dest).map(|_| ()).map_err(|e| e.to_string()));
            let _ = tx.send(Msg::Note(match r {
                Ok(()) => "Saved".into(),
                Err(e) => format!("Save failed: {e}"),
            }));
            ctx.request_repaint();
        });
    }

    fn close_gallery(&mut self) {
        self.gallery = None;
        self.seek_hold = None;
        self.panel_pin = false;
        self.speed = 1.0;
        self.keep_speed = false;
        self.speed_url.clear();
        self.note.clear();
        self.player = None;
        let _ = self.audio.send(AudioCmd::Stop);
    }

    fn poll(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Boards(Ok(b)) => self.boards_all = b,
                Msg::Boards(Err(e)) => self.status = format!("Board list: {e}"),
                Msg::Note(t) => self.note = t,
                Msg::Ffmpeg(f) => {
                    self.ffmpeg = f;
                    self.ffmpeg_checked = true;
                }
                Msg::Catalog(board, r) => {
                    self.loading.remove(&board);
                    match r {
                        Ok(posts) => {
                            if !posts.is_empty() {
                                let prefix = format!("{}/", board);
                                let live: HashSet<String> = posts.iter().map(|p| format!("{}{}", prefix, p.no)).collect();
                                let before = self.settings.pinned.len() + self.settings.unpinned.len();
                                self.settings.pinned.retain(|k| !k.starts_with(&prefix) || live.contains(k));
                                self.settings.unpinned.retain(|k| !k.starts_with(&prefix) || live.contains(k));
                                if self.settings.pinned.len() + self.settings.unpinned.len() != before {
                                    self.dirty = true;
                                }
                            }
                            self.catalogs.insert(board, CatalogData { posts, views: vec![], built_version: 0, error: None });
                        }
                        Err(e) => self.catalogs.entry(board).or_default().error = Some(e),
                    }
                }
                Msg::Thread(board, no, r) => {
                    if let Some(g) = &mut self.gallery {
                        if g.board == board && g.no == no {
                            g.loading = false;
                            match r {
                                Ok(posts) => g.set_posts(posts),
                                Err(e) => {
                                    if g.media.is_empty() {
                                        g.error = Some(e);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn ensure_views(&mut self, board: &str) {
        let ver = self.filters_version;
        if let Some(cd) = self.catalogs.get_mut(board) {
            if cd.built_version != ver {
                let cf = compile_filters(&self.settings.filters);
                cd.views = build_views(board, &cd.posts, &cf);
                cd.built_version = ver;
            }
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if muted {
            let _ = self.audio.send(AudioCmd::Stop);
        } else {
            if self.volume < 0.01 {
                self.volume = 0.5;
            }
            let _ = self.audio.send(AudioCmd::Volume(self.volume));
            self.player = None;
        }
    }

    fn seek_video(&self, item: &MediaItem, t: f32, paused: bool) {
        let Some(p) = &self.player else { return };
        *p.seek.lock().unwrap() = Some(t as f64);
        p.pos_ms.store((t.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
        if !self.muted && self.volume > 0.001 && item.ext.to_lowercase() != ".gif" {
            if let (Some(ff), Some(path)) = (self.ffmpeg.clone(), self.loader.file_ready(&item.url)) {
                let _ = self.audio.send(AudioCmd::Volume(self.volume));
                let _ = self.audio.send(AudioCmd::Play(ff, path, t as f64, self.speed));
                if paused {
                    let _ = self.audio.send(AudioCmd::Pause(true));
                }
            }
        }
    }

    fn sync_player(&mut self, ctx: &Context, item: Option<&MediaItem>, paused: bool) {
        // without Keep Speed the chosen speed belongs to one media only
        if let Some(m) = item {
            if m.url != self.speed_url {
                self.speed_url = m.url.clone();
                if !self.keep_speed {
                    self.speed = 1.0;
                }
            }
        }
        let want = item.and_then(|m| {
            if m.kind(self.ffmpeg.is_some()) == MediaKind::Video && self.ffmpeg.is_some() {
                self.loader.file_ready(&m.url).map(|p| (m, p))
            } else {
                None
            }
        });
        match want {
            Some((m, path)) => {
                if self.player.as_ref().map(|p| p.url != m.url).unwrap_or(true) {
                    self.player = None;
                    let ff = self.ffmpeg.clone().unwrap();
                    self.player = Some(VideoPlayer::start(ctx, ff.clone(), path.clone(), m.url.clone(), m.w, m.h, self.speed));
                    if !self.muted && self.volume > 0.001 && m.ext.to_lowercase() != ".gif" {
                        let _ = self.audio.send(AudioCmd::Volume(self.volume));
                        let _ = self.audio.send(AudioCmd::Play(ff, path, 0.0, self.speed));
                    } else {
                        let _ = self.audio.send(AudioCmd::Stop);
                    }
                }
                if let Some(p) = &self.player {
                    p.paused.store(paused, Ordering::Relaxed);
                }
            }
            None => {
                if self.player.is_some() {
                    self.player = None;
                    let _ = self.audio.send(AudioCmd::Stop);
                }
            }
        }
    }

    fn preload(&self, g: &Gallery) {
        let ff = self.ffmpeg.is_some();
        let (mut imgs, mut vids) = (0, 0);
        if let Some(m) = g.media.get(g.index) {
            self.loader.request(&m.thumb, true, false, true);
            match m.kind(ff) {
                MediaKind::Image => self.loader.request(&m.url, true, true, true),
                MediaKind::Video => self.loader.request(&m.url, false, false, true),
                MediaKind::Other => {}
            }
            self.loader.texture(&m.url, self.tick);
        }
        for m in g.media.iter().skip(g.index + 1) {
            match m.kind(ff) {
                MediaKind::Image if imgs < 3 => {
                    self.loader.request(&m.url, true, true, false);
                    self.loader.texture(&m.url, self.tick);
                    imgs += 1;
                }
                MediaKind::Video if vids < 2 => {
                    self.loader.request(&m.url, false, false, false);
                    vids += 1;
                }
                _ => {}
            }
            if imgs >= 3 && vids >= 2 {
                break;
            }
        }
        if g.index > 0 {
            let m = &g.media[g.index - 1];
            if m.kind(ff) == MediaKind::Image {
                self.loader.request(&m.url, true, true, false);
                self.loader.texture(&m.url, self.tick);
            }
        }
    }

    fn grid_ui(&mut self, ctx: &Context) {
        let boards = self.settings.boards.clone();
        let mut switch_to: Option<String> = None;
        let mut refresh = false;

        egui::TopBottomPanel::top("appbar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                let sid = Id::new("search_box");
                ui.add(egui::TextEdit::singleline(&mut self.search).id(sid).hint_text("Search (Ctrl+F)").desired_width(160.0));
                if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::F)) {
                    ctx.memory_mut(|m| m.request_focus(sid));
                }
                ui.checkbox(&mut self.search_all, "All boards").on_hover_text("Search the threads of every board in your tabs, not only this one");
                if !self.search.is_empty() {
                    if ui.button("Clear").clicked() {
                        self.search.clear();
                    }
                    if ui.button("+ Filter").on_hover_text("Create a tag/pin filter from this search").clicked() {
                        self.settings.filters.push(Filter { pattern: self.search.clone(), tag: self.search.clone(), ..Default::default() });
                        self.filters_version += 1;
                        self.filter_sel = self.settings.filters.len() - 1;
                        self.show_filters = true;
                        self.dirty = true;
                    }
                }
                let mut sort = self.settings.sort;
                egui::ComboBox::from_id_salt("sort").selected_text(sort.label()).show_ui(ui, |ui| {
                    for s in SortMode::ALL {
                        ui.selectable_value(&mut sort, s, s.label());
                    }
                });
                if sort != self.settings.sort {
                    self.settings.sort = sort;
                    self.dirty = true;
                }
                ui.menu_button("Grid", |ui| {
                    ui.set_min_width(260.0);
                    if grid_settings_ui(ui, &mut self.settings.grid) {
                        self.dirty = true;
                    }
                });
                if ui.button("Boards").clicked() {
                    self.show_boards = !self.show_boards;
                }
                if ui.button("Filters").clicked() {
                    self.show_filters = !self.show_filters;
                }
                if self.loading.contains(&self.current_board) {
                    ui.spinner();
                } else if ui.button("Refresh").clicked() {
                    refresh = true;
                }
                if let Some(cd) = self.catalogs.get(&self.current_board) {
                    ui.label(RichText::new(format!("{} threads", cd.posts.len())).color(TEXT2));
                }
                if !self.status.is_empty() {
                    ui.label(RichText::new(&self.status).color(ERR));
                }
            });
            egui::ScrollArea::horizontal().id_salt("tabs").auto_shrink([false, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if boards.is_empty() {
                        ui.label(RichText::new("No boards selected — open “Boards” to add some").color(TEXT2));
                    }
                    for b in &boards {
                        let mut resp = ui.selectable_label(*b == self.current_board, format!("/{}/", b));
                        if let Some(t) = self.boards_all.iter().find(|x| x.board == *b) {
                            if !t.title.is_empty() {
                                resp = resp.on_hover_text(&t.title);
                            }
                        }
                        if resp.clicked() {
                            switch_to = Some(b.clone());
                        }
                    }
                });
            });
        });

        if let Some(b) = switch_to {
            self.switch_board(&b);
        }
        if refresh {
            let b = self.current_board.clone();
            self.load_catalog(&b);
        }
        let board = self.current_board.clone();
        self.ensure_views(&board);

        let global = self.search_all && !self.search.trim().is_empty();
        let boards_list: Vec<String> = if global { self.settings.boards.clone() } else { vec![board.clone()] };
        if global {
            for b in &boards_list {
                self.ensure_views(b);
            }
            let mut busy = self.loading.len();
            for b in &boards_list {
                if busy >= 4 {
                    break;
                }
                if !self.catalogs.contains_key(b) && !self.loading.contains(b) {
                    self.load_catalog(b);
                    busy += 1;
                }
            }
        }
        let mut actions: Vec<(String, usize, CardAction)> = vec![];
        egui::CentralPanel::default().show(ctx, |ui| {
            if !global {
                let Some(cd) = self.catalogs.get(&board) else {
                    ui.centered_and_justified(|ui| {
                        if self.loading.contains(&board) {
                            ui.spinner();
                        } else {
                            ui.label("Select a board");
                        }
                    });
                    return;
                };
                if let Some(e) = &cd.error {
                    ui.colored_label(ERR, format!("Failed to load /{}/: {}", board, e));
                    if cd.posts.is_empty() {
                        return;
                    }
                }
            } else {
                let loaded = boards_list.iter().filter(|b| self.catalogs.contains_key(*b)).count();
                if loaded < boards_list.len() {
                    ui.label(RichText::new(format!("Searching all boards… {}/{} loaded", loaded, boards_list.len())).color(TEXT2).size(12.0));
                }
            }
            let q = self.search.trim().to_lowercase();
            let st = &self.settings;
            let cats = &self.catalogs;
            let entries = sorted_entries(cats, st, &boards_list, &q);
            if entries.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("No threads match").color(TEXT2).size(16.0));
                });
                return;
            }

            let g = &st.grid;
            let gap = g.gap;
            let avail = ui.available_width() - 12.0;
            let cols = if g.columns > 0 { g.columns as usize } else { (((avail + gap) / (g.card_width + gap)).floor() as usize).max(1) };
            let cw = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(80.0);
            let mut ch = g.thumb_height + 8.0;
            if g.show_title {
                ch += g.title_size + 6.0;
            }
            if g.show_meta {
                ch += 16.0;
            }
            ch += g.comment_lines as f32 * (g.comment_size + 3.5);
            let rows = (entries.len() + cols - 1) / cols;
            let now = now_secs();
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ch, rows, |ui, range| {
                for r in range {
                    ui.horizontal(|ui| {
                        for c in 0..cols {
                            let Some(e) = entries.get(r * cols + c) else { break };
                            let v = view_of(cats, e);
                            let manual = st.pinned.contains(&v.key) || (v.auto_pin && !st.unpinned.contains(&v.key));
                            let a = draw_card(ui, vec2(cw, ch), v, &self.loader, g, manual, self.tick, now, global);
                            if a != CardAction::None {
                                actions.push((e.0.to_string(), e.1, a));
                            }
                        }
                    });
                }
            });
        });

        for (b, idx, a) in actions {
            let Some(cd) = self.catalogs.get(&b) else { continue };
            let Some(v) = cd.views.get(idx) else { continue };
            let (key, op) = (v.key.clone(), v.op.clone());
            match a {
                CardAction::Open => self.open_thread(&b, &op),
                CardAction::TogglePin => self.toggle_pin(&key),
                CardAction::None => {}
            }
        }
    }

    fn gallery_ui(&mut self, ctx: &Context) {
        let Some(mut g) = self.gallery.take() else { return };
        let mut close = false;
        let mut jump: Option<usize> = None;
        let mut go_next_thread = false;
        let ffmpeg = self.ffmpeg.is_some();

        let (kl, kr, kesc, kspace, km, kback) = ctx.input(|i| {
            (i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight), i.key_pressed(Key::Escape), i.key_pressed(Key::Space), i.key_pressed(Key::M), i.pointer.button_pressed(egui::PointerButton::Extra1))
        });
        if kesc || kback {
            close = true; 
        }
        if kl {
            g.go(-1);
        }
        if kr {
            g.go(1);
        }
        if km {
            let m = !self.muted;
            self.set_muted(m);
        }
        let mut toggle_pause = kspace;

        if g.preload_dirty || g.last_preload.elapsed() > Duration::from_secs(2) {
            self.preload(&g);
            g.preload_dirty = false;
            g.last_preload = Instant::now();
        }
        self.sync_player(ctx, g.media.get(g.index), g.paused);

        let key = format!("{}/{}", g.board, g.no);

        let mut info = g
            .media
            .get(g.index)
            .map(|m| format!("{} / {}  ·  {}×{}  ·  {}  ·  {}", g.index + 1, g.media.len(), m.w, m.h, fmt_size(m.fsize), m.ext.trim_start_matches('.').to_uppercase()))
            .unwrap_or_default();
        if let (Some(p), Some(m)) = (&self.player, g.media.get(g.index)) {
            let dur = p.dur_ms.load(Ordering::Relaxed) as f32 / 1000.0;
            if p.url == m.url && dur > 0.0 {
                let pos = p.pos_ms.load(Ordering::Relaxed) as f32 / 1000.0;
                info.push_str(&format!("  ·  {} / {}", fmt_clock(pos), fmt_clock(dur)));
            }
        }
        let dl_item: Option<(String, String)> = g.media.get(g.index).map(|m| {
            let base = g.posts.get(m.post_idx).map(|p| html_to_text(&p.filename)).filter(|f| !f.trim().is_empty()).unwrap_or_else(|| m.no.to_string());
            (m.url.clone(), sanitize_filename(&format!("{}{}", base.trim(), m.ext)))
        });
        let mut download: Option<(String, String)> = None;
        let mut copy: Option<(String, String)> = None;
        let mut pin_toggle = false;
        let mut toggle_post = false;
        let pinned_now = self.is_pinned(&key);
        let post_open = g.post_open;
        let mut auto_on = self.settings.auto_on;
        let mut auto_secs = self.settings.auto_secs.max(1);
        let mut auto_hide = self.settings.auto_hide_strip;
        egui::TopBottomPanel::top("gbar").show(ctx, |ui| {
            let mut group = |ui: &mut Ui| {
                if ui.add_enabled(dl_item.is_some(), egui::Button::new("Download")).clicked() {
                    download = dl_item.clone();
                }
                if ui.add_enabled(dl_item.is_some(), egui::Button::new("Copy")).on_hover_text("Copy the file (and picture) to the clipboard").clicked() {
                    copy = dl_item.clone();
                }
                let pin_text = if pinned_now { RichText::new("Unpin").color(ui.visuals().hyperlink_color) } else { RichText::new("Pin") };
                if ui.button(pin_text).clicked() {
                    pin_toggle = true;
                }
                if ui.button(if post_open { "Hide post" } else { "Show post" }).clicked() {
                    toggle_post = true;
                }
                // right-to-left layout: shown on screen as Auto, seconds, Hide
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if auto_on {
                        ui.toggle_value(&mut auto_hide, "Hide").on_hover_text("Hide the thread thumbnail strip while Auto is on");
                        ui.add(egui::DragValue::new(&mut auto_secs).range(1..=600).speed(0.15).suffix(" s"));
                    }
                    ui.toggle_value(&mut auto_on, "Auto").on_hover_text("Auto-advance: photos after the set time; videos after they end (but not sooner than the set time)");
                });
            };
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Back").min_size(vec2(64.0, 0.0))).clicked() {
                    close = true;
                }
                ui.label(RichText::new(&info).size(12.0).color(TEXT2));
                if g.loading {
                    ui.spinner();
                }
                if let Some(e) = &g.error {
                    ui.label(RichText::new(format!("({e})")).color(ERR));
                }
                if !self.note.is_empty() {
                    ui.label(RichText::new(&self.note).color(ACCENT_TEXT));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| group(ui));
            });
        });
        if auto_on != self.settings.auto_on {
            self.settings.auto_on = auto_on;
            self.dirty = true;
            g.auto_open = false;
            if !auto_on {
                g.strip_hidden = false;
            }
        }
        if auto_on && auto_secs != self.settings.auto_secs {
            self.settings.auto_secs = auto_secs;
            self.dirty = true;
        }
        if auto_hide != self.settings.auto_hide_strip {
            self.settings.auto_hide_strip = auto_hide;
            self.dirty = true;
            g.auto_open = false;
        }
        if toggle_post {
            g.post_open = !g.post_open;
        }
        if pin_toggle {
            self.toggle_pin(&key);
        }
        if let Some((url, name)) = copy {
            self.start_copy(url, name);
        }
        if let Some((url, name)) = download {
            self.start_download(url, name);
        }

        if g.post_open {
            egui::TopBottomPanel::top("gpost")
                .resizable(true)
                .default_height(240.0)
                .min_height(80.0)
                .show(ctx, |ui| post_panel(ui, &g));
        }

        let strip_fill = Color32::from_rgb(0x21, 0x21, 0x21);
        let auto_now = self.settings.auto_on && self.settings.auto_hide_strip;
        let strip_visible = if auto_now { g.auto_open } else { !g.strip_hidden };
        if !strip_visible {
            g.scroll_strip = true;
        }
        if strip_visible {
        egui::TopBottomPanel::bottom("gstrip").exact_height(112.0).frame(egui::Frame::none().fill(strip_fill).inner_margin(Margin::symmetric(8.0, 6.0))).show(ctx, |ui| {
            let panel_rect = ui.max_rect();
            let scroll = g.scroll_strip;
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                let dy = ui.input(|i| i.raw_scroll_delta.y);
                if dy != 0.0 && ui.rect_contains_pointer(panel_rect) {
                    ui.scroll_with_delta(vec2(dy, 0.0));
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (i, m) in g.media.iter().enumerate() {
                        let (rect_all, resp) = ui.allocate_exact_size(vec2(72.0, 92.0), Sense::click());
                        let rect = Rect::from_min_size(rect_all.min, vec2(72.0, 72.0));
                        if ui.is_rect_visible(rect_all) {
                            let pa = ui.painter_at(rect_all);
                            let num_c = if i == g.index { ACCENT_TEXT } else if g.seen.contains(&m.no) { Color32::from_gray(100) } else { Color32::from_gray(175) };
                            pa.text(pos2(rect.center().x, rect.bottom() + 11.0), Align2::CENTER_CENTER, format!("{}", i + 1), FontId::proportional(11.5), num_c);
                            let p = ui.painter_at(rect);
                            p.rect_filled(rect, Rounding::ZERO, Color32::from_gray(0x42));
                            self.loader.request(&m.thumb, true, false, false);
                            if let Some((id, sz)) = self.loader.texture(&m.thumb, self.tick) {
                                paint_image(&p, rect, id, sz, true);
                            }
                            if m.kind(ffmpeg) == MediaKind::Video {
                                let c = rect.right_top() + vec2(-12.0, 12.0);
                                p.circle_filled(c, 9.0, Color32::from_black_alpha(170));
                                p.add(egui::Shape::convex_polygon(vec![pos2(c.x - 2.5, c.y - 4.5), pos2(c.x - 2.5, c.y + 4.5), pos2(c.x + 4.0, c.y)], Color32::WHITE, Stroke::NONE));
                            }
                            if i == g.index {
                                p.rect_stroke(rect.shrink(1.0), Rounding::ZERO, Stroke::new(3.0, ACCENT));
                            } else if g.seen.contains(&m.no) && !resp.hovered() {
                                p.rect_filled(rect, Rounding::ZERO, Color32::from_black_alpha(150));
                            }
                        }
                        if i == g.index && scroll {
                            ui.scroll_to_rect(rect, Some(Align::Center));
                        }
                        if resp.clicked() {
                            jump = Some(i);
                        }
                    }
                });
            });
            g.scroll_strip = false;
        });
        }
        {
            egui::TopBottomPanel::bottom("gstrip_toggle").exact_height(12.0).frame(egui::Frame::none().fill(strip_fill)).show(ctx, |ui| {
                let r = ui.max_rect();
                let resp = ui.interact(r, Id::new("strip_toggle"), Sense::click());
                let hot = resp.hovered();
                if hot {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let pa = ui.painter_at(r);
                pa.rect_filled(r, Rounding::ZERO, if hot { Color32::from_gray(0x3A) } else { strip_fill });
                paint_caret(&pa, r.center(), strip_visible, if hot { Color32::WHITE } else { Color32::from_gray(0x99) });
                if resp.on_hover_text(if strip_visible { "Hide thread map" } else { "Show thread map" }).clicked() {
                    if auto_now {
                        g.auto_open = !g.auto_open;
                    } else {
                        g.strip_hidden = !g.strip_hidden;
                    }
                }
            });
        }

        let mut failed_now = false;
        egui::CentralPanel::default().frame(egui::Frame::none().fill(Color32::from_rgb(0x12, 0x12, 0x12))).show(ctx, |ui| {
            let rect = ui.max_rect();
            let resp = ui.allocate_rect(rect, Sense::click_and_drag());
            let painter = ui.painter_at(rect);
            if g.media.is_empty() {
                let msg = if g.loading { "Loading thread…" } else { "This thread has no media" };
                painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(18.0), Color32::from_gray(0xBB));
                return;
            }
            let item = g.media[g.index].clone();
            let kind = item.kind(ffmpeg);
            let n = g.media.len();

            let (w, h) = if item.w > 0 && item.h > 0 { (item.w as f32, item.h as f32) } else { (400.0, 300.0) };
            let base = fit_rect(rect.shrink2(vec2(0.0, 8.0)), w, h);
            let edge0 = (rect.width() * 0.15).clamp(60.0, 170.0);
            // video panel: a thin line at the bottom edge that slides out on hover
            let has_video = kind == MediaKind::Video && self.player.is_some();
            let was_open = g.panel_open;
            let zone_h = if was_open { 56.0 } else { 14.0 };
            let bar0 = Rect::from_min_max(pos2(rect.min.x, rect.max.y - zone_h), rect.max);
            let held = ctx.input(|i| i.pointer.any_down() && i.pointer.press_origin().map_or(false, |p| bar0.contains(p)));
            g.panel_open = has_video && (self.panel_pin || held || ctx.input(|i| i.pointer.hover_pos()).map_or(false, |p| bar0.contains(p)));
            let on_bar = g.panel_open;

            if resp.double_clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    if p.x > rect.min.x + edge0 && p.x < rect.max.x - edge0 && !(has_video && bar0.contains(p)) {
                        if g.zoom > 1.0 {
                            g.zoom = 1.0;
                            g.pan = Vec2::ZERO;
                        } else {
                            g.zoom = 2.3;
                            g.pan = (p - base.center()) * (1.0 - 2.3);
                        }
                    }
                }
            }
            if !on_bar {
                if let Some(p) = resp.hover_pos() {
                    let dy = ctx.input(|i| i.raw_scroll_delta.y);
                    if dy != 0.0 && !(g.zoom <= 1.0 && dy < 0.0) {
                        let nz = (g.zoom * (dy.clamp(-120.0, 120.0) * 0.0022).exp()).min(12.0);
                        if nz <= 1.02 {
                            g.zoom = 1.0;
                            g.pan = Vec2::ZERO;
                        } else {
                            let b = (p - base.center() - g.pan) / g.zoom;
                            g.pan = p - base.center() - b * nz;
                            g.zoom = nz;
                        }
                    }
                }
            }
            if g.zoom > 1.0 {
                if resp.dragged() {
                    g.pan += resp.drag_delta();
                }
                let sz = base.size() * g.zoom;
                let (mx, my) = ((sz.x - rect.width()).max(0.0) / 2.0, (sz.y - rect.height()).max(0.0) / 2.0);
                g.pan = vec2(g.pan.x.clamp(-mx, mx), g.pan.y.clamp(-my, my));
                g.drag_x = 0.0;
            } else {
                if resp.dragged() {
                    g.drag_x += resp.drag_delta().x;
                }
                if resp.drag_stopped() {
                    if g.drag_x < -70.0 {
                        g.go(1);
                    } else if g.drag_x > 70.0 {
                        g.go(-1);
                    }
                    g.drag_x = 0.0;
                }
            }
            let content = if g.zoom > 1.0 { Rect::from_center_size(base.center() + g.pan, base.size() * g.zoom) } else { base.translate(vec2(g.drag_x, 0.0)) };
            let mut shown = false;
            let mut notice: Option<String> = None;

            match kind {
                MediaKind::Image => {
                    if let Some((id, _)) = self.loader.texture(&item.url, self.tick) {
                        painter.image(id, content, UV_FULL, Color32::WHITE);
                        shown = true;
                    } else if self.loader.is_failed(&item.url) {
                        notice = Some("Failed to load image".into());
                    } else {
                        self.loader.request(&item.url, true, true, true);
                    }
                }
                MediaKind::Video => {
                    if let Some(p) = &self.player {
                        if p.url == item.url {
                            if p.has_frame.load(Ordering::Relaxed) {
                                painter.image(p.tex.id(), content, UV_FULL, Color32::WHITE);
                                shown = true;
                            }
                            if let Some(e) = p.err.lock().unwrap().clone() {
                                notice = Some(e);
                            }
                        }
                    }
                    if !shown && notice.is_none() && self.loader.is_failed(&item.url) {
                        notice = Some("Failed to download video".into());
                    }
                }
                MediaKind::Other => {
                    notice = Some(if item.ext.to_lowercase() == ".webm" || item.ext.to_lowercase() == ".mp4" {
                        "ffmpeg not found — put ffmpeg.exe next to Rustchan.exe to play video".into()
                    } else {
                        format!("{} files can't be previewed", item.ext)
                    });
                }
            }
            failed_now = notice.is_some();
            if !shown {
                if let Some((id, _)) = self.loader.texture(&item.thumb, self.tick) {
                    painter.image(id, content, UV_FULL, Color32::from_white_alpha(130));
                }
                if let Some(nt) = &notice {
                    let max_w = (rect.width() - 30.0).max(60.0);
                    let txt = fit_text(&painter, nt, 11.0, max_w);
                    let w = painter.layout_no_wrap(txt.clone(), FontId::proportional(11.0), Color32::WHITE).size().x + 14.0;
                    let x = (rect.center().x - w / 2.0).max(rect.min.x + 8.0);
                    chip(&painter, pos2(x, rect.min.y + 9.0), &txt, Color32::from_black_alpha(190), Color32::from_rgb(0xFF, 0xB4, 0xA8), 11.0);
                } else {
                    ui.put(Rect::from_center_size(rect.center(), vec2(40.0, 40.0)), egui::Spinner::new().size(36.0).color(Color32::WHITE));
                }
            }

            if g.zoom > 1.0 {
                let z = painter.layout_no_wrap(format!("{}%", (g.zoom * 100.0).round() as u32), FontId::proportional(11.0), Color32::from_gray(0xBB));
                let r = Rect::from_min_size(rect.min + vec2(4.0, 4.0), z.size() + vec2(12.0, 6.0));
                painter.rect_filled(r, Rounding::same(4.0), Color32::from_black_alpha(150));
                painter.galley(r.min + vec2(6.0, 3.0), z, Color32::from_gray(0xBB));
            }
            let edge = (rect.width() * 0.15).clamp(60.0, 170.0);
            let left_zone = Rect::from_min_max(rect.min, pos2(rect.min.x + edge, rect.max.y));
            let right_zone = Rect::from_min_max(pos2(rect.max.x - edge, rect.min.y), rect.max);
            let hp = resp.hover_pos();
            let over_l = hp.map_or(false, |p| left_zone.contains(p)) && g.index > 0;
            let over_r = hp.map_or(false, |p| right_zone.contains(p)) && g.index + 1 < n;
            if g.index > 0 {
                paint_chevron(&painter, pos2(rect.min.x + 17.0, rect.center().y), true, over_l);
            }
            if g.index + 1 < n {
                paint_chevron(&painter, pos2(rect.max.x - 17.0, rect.center().y), false, over_r);
            }
            if over_l || over_r {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    if has_video && bar0.contains(p) {
                        // clicks on the panel stay on the panel
                    } else if left_zone.contains(p) {
                        g.go(-1);
                    } else if right_zone.contains(p) {
                        g.go(1);
                    } else if kind == MediaKind::Video {
                        toggle_pause = true;
                    }
                }
            }

            if kind == MediaKind::Video && self.player.is_some() {
                let (dur, pos) = {
                    let p = self.player.as_ref().unwrap();
                    (p.dur_ms.load(Ordering::Relaxed) as f32 / 1000.0, p.pos_ms.load(Ordering::Relaxed) as f32 / 1000.0)
                };
                let is_gif = item.ext.to_lowercase() == ".gif";
                let pos_real = pos;
                let pos = self.seek_hold.as_ref().filter(|h| h.url == item.url).map_or(pos_real, |h| h.target);
                let t = ctx.animate_bool_with_time(Id::new("v_panel_anim"), g.panel_open, 0.15);
                let bar = Rect::from_min_size(pos2(rect.min.x, rect.max.y - 56.0 * t), vec2(rect.width(), 56.0));
                if t > 0.0 {
                    painter.rect_filled(bar, Rounding::ZERO, Color32::from_black_alpha(215));
                } else if dur > 0.0 {
                    let line = Rect::from_min_max(pos2(rect.min.x, rect.max.y - 2.0), rect.max);
                    painter.rect_filled(Rect::from_min_size(line.min, vec2(line.width() * (pos / dur).clamp(0.0, 1.0), 2.0)), Rounding::ZERO, SLIDER);
                }
                let cy = bar.top() + 39.0;

                let mut right = bar.right() - 10.0;

                let pr = Rect::from_center_size(pos2(bar.left() + 20.0, cy), vec2(28.0, 26.0));
                if ui.interact(pr, Id::new("v_play"), Sense::click()).clicked() {
                    toggle_pause = true;
                }
                if g.paused {
                    paint_play(&painter, pr.center(), Color32::WHITE);
                } else {
                    paint_pause(&painter, pr.center(), Color32::WHITE);
                }
                let left = pr.right() + 4.0;

                let mut vol_changed: Option<f32> = None;
                let mut toggle_mute = false;
                if !is_gif {
                    let cur = if self.muted { 0.0 } else { self.volume };
                    let pct_font = FontId::proportional(10.5);
                    let pct_col = Color32::from_gray(150);
                    let pct_w = painter.layout_no_wrap("100%".to_owned(), pct_font.clone(), pct_col).size().x;
                    painter.text(pos2(right, cy), Align2::RIGHT_CENTER, format!("{}%", (cur * 100.0).round() as u32), pct_font, pct_col);
                    let vr = Rect::from_min_max(pos2(right - pct_w - 4.0 - 92.0, cy - 11.0), pos2(right - pct_w - 4.0, cy + 11.0));
                    if let Some((v, _)) = thin_slider(ui, &painter, vr, Id::new("v_vol"), cur) {
                        vol_changed = Some(v);
                    }
                    let zone = Rect::from_min_max(pos2(vr.left() - 26.0, cy - 14.0), pos2(bar.right(), bar.bottom()));
                    if t > 0.5 && vol_changed.is_none() && ui.input(|i| i.pointer.hover_pos()).map_or(false, |p| zone.contains(p)) {
                        let dy = ui.input(|i| i.raw_scroll_delta.y);
                        if dy != 0.0 {
                            vol_changed = Some((((cur * 100.0).round() + dy.signum()) / 100.0).clamp(0.0, 1.0));
                        }
                    }
                    let sr = Rect::from_center_size(pos2(vr.left() - 12.0, cy), vec2(22.0, 22.0));
                    if ui.interact(sr, Id::new("v_mute"), Sense::click()).clicked() {
                        toggle_mute = true;
                    }
                    paint_speaker(&painter, sr.center(), !self.muted && self.volume > 0.001, Color32::WHITE);
                    right = sr.left() - 6.0;
                }

                // speed and pin; both last until the viewer is closed
                let sp = Rect::from_center_size(pos2(right - 20.0, cy), vec2(40.0, 24.0));
                let sresp = ui.interact(sp, Id::new("v_speed"), Sense::click());
                let pn = Rect::from_center_size(pos2(sp.left() - 22.0, cy), vec2(36.0, 24.0));
                let presp = ui.interact(pn, Id::new("v_pin"), Sense::click());
                let ks = Rect::from_center_size(pos2(pn.left() - 46.0, cy), vec2(84.0, 24.0));
                let kresp = ui.interact(ks, Id::new("v_keep_speed"), Sense::click());
                for (r, resp, on, text) in [(ks, &kresp, self.keep_speed, "Keep Speed".to_owned()), (sp, &sresp, self.speed != 1.0, format!("{}×", self.speed)), (pn, &presp, self.panel_pin, "Pin".to_owned())] {
                    let fill = if on { ACCENT } else if resp.hovered() { Color32::from_white_alpha(30) } else { Color32::TRANSPARENT };
                    painter.rect_filled(r, Rounding::same(2.0), fill);
                    painter.text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(11.5), Color32::WHITE);
                }
                if kresp.clicked() {
                    self.keep_speed = !self.keep_speed;
                }
                kresp.on_hover_text("Use the chosen speed for all media until you close this viewer");
                if presp.clicked() {
                    self.panel_pin = !self.panel_pin;
                }
                const SPEEDS: [f32; 5] = [0.5, 1.0, 1.25, 1.5, 2.0];
                let cur_i = SPEEDS.iter().position(|&v| v == self.speed).unwrap_or(1);
                let new_i = if sresp.clicked() {
                    Some((cur_i + 1) % SPEEDS.len())
                } else if sresp.secondary_clicked() {
                    Some((cur_i + SPEEDS.len() - 1) % SPEEDS.len())
                } else {
                    None
                };
                if let Some(i) = new_i {
                    self.speed = SPEEDS[i];
                    if let Some(p) = &self.player {
                        p.speed.store((self.speed * 100.0) as u64, Ordering::Relaxed);
                    }
                    self.seek_video(&item, pos, g.paused);
                }
                sresp.on_hover_text("Speed: left click faster, right click slower");
                presp.on_hover_text("Keep the player open until you close this viewer");
                right = ks.left() - 8.0;

                let mut seek_req: Option<f32> = None;
                let mut seek_wheel: Option<f32> = None;
                if dur > 0.0 {
                    let sk = Rect::from_min_max(pos2(bar.left() + 6.0, bar.top() + 3.0), pos2(bar.right() - 6.0, bar.top() + 23.0));
                    let mut shown = pos;
                    if sk.width() > 30.0 {
                        if let Some((f, done)) = thin_slider(ui, &painter, sk, Id::new("v_seek"), (pos / dur).clamp(0.0, 1.0)) {
                            shown = f * dur;
                            if done {
                                seek_req = Some(shown);
                            }
                        }
                        if t > 0.5 && seek_req.is_none() && !ui.input(|i| i.pointer.any_down()) && ui.input(|i| i.pointer.hover_pos()).map_or(false, |p| sk.expand2(vec2(0.0, 3.0)).contains(p)) {
                            let dy = ui.input(|i| i.raw_scroll_delta.y);
                            if dy != 0.0 {
                                let to = (pos + dy.signum()).clamp(0.0, dur);
                                shown = to;
                                seek_wheel = Some(to);
                            }
                        }
                    }
                    let tg = painter.layout_no_wrap(format!("{} / {}", fmt_clock(shown), fmt_clock(dur)), FontId::proportional(11.5), Color32::WHITE);
                    painter.galley(pos2(left + 2.0, cy - tg.size().y / 2.0), tg, Color32::WHITE);
                }

                if toggle_mute {
                    let m = !self.muted;
                    self.set_muted(m);
                }
                if let Some(v) = vol_changed {
                    if v <= 0.001 {
                        self.set_muted(true);
                    } else {
                        self.volume = v;
                        if self.muted {
                            self.set_muted(false);
                        }
                        let _ = self.audio.send(AudioCmd::Volume(v));
                    }
                }

                let mut hold = self.seek_hold.take().filter(|h| h.url == item.url);
                if let Some(t) = seek_req {
                    self.seek_video(&item, t, g.paused);
                    hold = Some(SeekHold { url: item.url.clone(), target: t, at: Instant::now(), applied: true });
                } else if let Some(t) = seek_wheel {
                    hold = Some(SeekHold { url: item.url.clone(), target: t, at: Instant::now(), applied: false });
                }
                let mut release = false;
                if let Some(h) = &mut hold {
                    if !h.applied {
                        if h.at.elapsed() > Duration::from_millis(150) {
                            self.seek_video(&item, h.target, g.paused);
                            h.applied = true;
                            h.at = Instant::now();
                        }
                    } else if (pos_real - h.target).abs() < 0.8 || h.at.elapsed() > Duration::from_millis(2500) {
                        release = true;
                    }
                    ctx.request_repaint();
                }
                if release {
                    hold = None;
                }
                self.seek_hold = hold;
            }

        });

        if self.settings.auto_on && !g.paused && !g.media.is_empty() {
            let dt = ctx.input(|i| i.unstable_dt).min(0.25);
            g.auto_t += dt;
            let lim = self.settings.auto_secs.max(1) as f32;
            let item = g.media[g.index].clone();
            let mut ready = if item.kind(ffmpeg) == MediaKind::Video && !self.loader.is_failed(&item.url) {
                match self.player.as_ref().filter(|p| p.url == item.url && p.err.lock().unwrap().is_none()) {
                    Some(p) => {
                        let dur = p.dur_ms.load(Ordering::Relaxed) as f32 / 1000.0;
                        let pos = p.pos_ms.load(Ordering::Relaxed) as f32 / 1000.0;
                        if self.seek_hold.is_none() && dur > 0.0 && ((g.last_pos > dur * 0.5 && pos + 0.3 < g.last_pos) || pos >= dur - 0.1) {
                            g.vid_done = true;
                        }
                        g.last_pos = pos;
                        g.vid_done && g.auto_t >= lim
                    }
                    None => false,
                }
            } else {
                g.auto_t >= lim
            };

            if failed_now {
                g.fail_t += dt;
                if g.fail_t >= 0.6 {
                    ready = true;
                }
            } else {
                g.fail_t = 0.0;
            }
            if ready {
                if g.index + 1 < g.media.len() {
                    g.go(1);
                } else if !g.loading {
                    go_next_thread = true;
                }
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.settings.auto_on && !g.paused && g.media.is_empty() && !g.loading {
            let dt = ctx.input(|i| i.unstable_dt).min(0.25);
            g.fail_t += dt;
            if g.fail_t >= 1.0 {
                go_next_thread = true;
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if toggle_pause {
            g.paused = !g.paused;
            if let Some(p) = &self.player {
                p.paused.store(g.paused, Ordering::Relaxed);
                let _ = self.audio.send(AudioCmd::Pause(g.paused));
            }
        }
        if let Some(i) = jump {
            g.set_index(i);
        }
        if !g.loading && g.error.is_none() {
            if let Some(m) = g.media.get(g.index) {
                let no = m.no;
                let newly = g.seen.insert(no);
                let memo = self.history.memos.entry(key.clone()).or_default();
                if newly || memo.pos_no != no || memo.index != g.index {
                    memo.pos_no = no;
                    memo.index = g.index;
                    if newly {
                        memo.seen.push(no);
                    }
                    memo.stamp = now_secs();
                    if memo.title.is_empty() {
                        memo.title = g.title.clone();
                    }
                    self.history.last_thread = key.clone();
                    self.hist_dirty = true;
                }
            }
        }
        let next = if go_next_thread && !close { self.next_thread(&g.board, g.no) } else { None };
        if close {
            self.history.last_thread = key.clone();
            self.hist_dirty = true;
            self.close_gallery();
            self.save_now();
        } else if let Some((b, op)) = next {
            self.seek_hold = None;
            let keep_open = g.auto_open;
            self.open_thread(&b, &op);
            if let Some(g2) = &mut self.gallery {
                g2.auto_open = keep_open;
            }
        } else {
            self.gallery = Some(g);
        }
    }

    fn boards_pick_ui(&mut self, ui: &mut Ui, boards: &mut Vec<String>, changed: &mut bool) {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.board_filter).hint_text("Filter…").desired_width(150.0));
            if ui.button("Add all").clicked() {
                for &(_, _, _, list) in CATS {
                    for &(slug, _) in list {
                        if !boards.iter().any(|b| b.as_str() == slug) {
                            boards.push(slug.to_string());
                        }
                    }
                }
                for b in &self.boards_all {
                    if !boards.contains(&b.board) {
                        boards.push(b.board.clone());
                    }
                }
                *changed = true;
            }
            if ui.button("Clear").clicked() {
                boards.clear();
                *changed = true;
            }
            if ui.button("Defaults").clicked() {
                *boards = Settings::default().boards;
                *changed = true;
            }
            ui.label(RichText::new(format!("{} tabs — click a board to add / remove", boards.len())).color(TEXT2));
        });
        ui.separator();
        let f = self.board_filter.trim().to_lowercase();
        egui::ScrollArea::vertical().id_salt("boards_pick").auto_shrink([false, false]).show(ui, |ui| {
            let ncols = ((ui.available_width() / 150.0).floor() as usize).clamp(1, 5);
            ui.columns(ncols, |cols| {
                for (ci, ui) in cols.iter_mut().enumerate() {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    for &(name, nsfw, col, list) in CATS {
                        if col % ncols != ci {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name).strong().underline());
                            if nsfw {
                                ui.label(RichText::new("(NSFW)").small().color(ERR));
                            }
                        });
                        for &(slug, title) in list {
                            if !f.is_empty() && !slug.contains(f.as_str()) && !title.to_lowercase().contains(&f) {
                                continue;
                            }
                            let on = boards.iter().any(|b| b.as_str() == slug);
                            if ui.selectable_label(on, title).on_hover_text(format!("/{}/", slug)).clicked() {
                                if on {
                                    boards.retain(|b| b.as_str() != slug);
                                } else {
                                    boards.push(slug.to_string());
                                }
                                *changed = true;
                            }
                        }
                        ui.add_space(6.0);
                    }
                }
            });
            let extras: Vec<&BoardInfo> = self
                .boards_all
                .iter()
                .filter(|b| !CATS.iter().any(|&(_, _, _, l)| l.iter().any(|&(s, _)| s == b.board.as_str())))
                .filter(|b| f.is_empty() || b.board.to_lowercase().contains(&f) || b.title.to_lowercase().contains(&f))
                .collect();
            if !extras.is_empty() {
                ui.separator();
                ui.label(RichText::new("Other boards").strong().underline());
                ui.horizontal_wrapped(|ui| {
                    for b in extras {
                        let on = boards.contains(&b.board);
                        if ui.selectable_label(on, format!("/{}/", b.board)).on_hover_text(&b.title).clicked() {
                            if on {
                                boards.retain(|x| *x != b.board);
                            } else {
                                boards.push(b.board.clone());
                            }
                            *changed = true;
                        }
                    }
                });
            }
        });
    }

    fn boards_order_ui(&self, ui: &mut Ui, boards: &mut Vec<String>, changed: &mut bool) {
        ui.label(RichText::new("Tab order").strong());
        ui.label(RichText::new("Drag a row to move it").color(TEXT2).size(12.0));
        ui.separator();
        let did = Id::new("tab_order_drag");
        let mut dragging: Option<usize> = ui.data(|d| d.get_temp::<usize>(did));
        let mut from_to: Option<(usize, usize)> = None;
        egui::ScrollArea::vertical().id_salt("boards_order").auto_shrink([false, false]).show(ui, |ui| {
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 3.0;
            let font = egui::TextStyle::Body.resolve(ui.style());
            let text_c = ui.visuals().text_color();
            let pointer = ui.input(|i| i.pointer.interact_pos());
            let mut rects: Vec<Rect> = Vec::with_capacity(boards.len());
            for (i, b) in boards.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::drag());
                if resp.drag_started() {
                    dragging = Some(i);
                }
                let title = self.boards_all.iter().find(|x| x.board == *b).map(|x| x.title.as_str()).unwrap_or("");
                let label = if title.is_empty() { format!("/{}/", b) } else { format!("/{}/  {}", b, title) };
                if dragging == Some(i) {
                    ui.painter().rect_filled(rect, Rounding::same(2.0), ui.visuals().selection.bg_fill.gamma_multiply(0.45));
                } else if resp.hovered() && dragging.is_none() {
                    ui.painter().rect_filled(rect, Rounding::same(2.0), Color32::from_white_alpha(14));
                }
                ui.painter().with_clip_rect(rect).text(rect.left_center() + vec2(4.0, 0.0), Align2::LEFT_CENTER, label, font.clone(), text_c);
                rects.push(rect);
            }
            if let (Some(from), Some(p)) = (dragging, pointer) {
                let mut insert = rects.len();
                for (i, r) in rects.iter().enumerate() {
                    if p.y < r.center().y {
                        insert = i;
                        break;
                    }
                }
                if let Some(first) = rects.first() {
                    let y = if insert < rects.len() { rects[insert].top() - 1.5 } else { rects[rects.len() - 1].bottom() + 1.0 };
                    ui.painter().hline(first.x_range(), y, Stroke::new(2.0, ui.visuals().hyperlink_color));
                }
                if ui.input(|i| i.pointer.any_released()) {
                    from_to = Some((from, insert));
                }
            }
        });
        if dragging.is_some() && !ui.input(|i| i.pointer.any_down()) {
            dragging = None;
        }
        ui.data_mut(|d| match dragging {
            Some(v) => d.insert_temp(did, v),
            None => {
                d.remove::<usize>(did);
            }
        });
        if let Some((from, mut to)) = from_to {
            if from < boards.len() {
                let item = boards.remove(from);
                if from < to {
                    to -= 1;
                }
                let to = to.min(boards.len());
                boards.insert(to, item);
                *changed = true;
            }
        }
    }

    fn windows(&mut self, ctx: &Context) {
        if self.show_boards {
            let mut changed = false;
            let mut close = false;
            let mut boards = self.settings.boards.clone();
            let builder = egui::ViewportBuilder::default().with_title("Rustchan — Boards").with_decorations(false).with_inner_size([900.0, 520.0]).with_min_inner_size([320.0, 240.0]).with_icon(self.icon.clone());
            ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("boards_window"), builder, |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    let mut open = true;
                    egui::Window::new("Boards").open(&mut open).default_size([820.0, 500.0]).show(ctx, |ui| {
                        self.boards_pick_ui(ui, &mut boards, &mut changed);
                        ui.separator();
                        self.boards_order_ui(ui, &mut boards, &mut changed);
                    });
                    if !open {
                        close = true;
                    }
                } else {
                    resize_handles(ctx);
                    window_border(ctx);
                    if title_bar(ctx, "boards", "Boards", false) {
                        close = true;
                    }
                    egui::SidePanel::right("boards_order_panel").resizable(true).default_width(230.0).min_width(120.0).show(ctx, |ui| {
                        self.boards_order_ui(ui, &mut boards, &mut changed);
                    });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        self.boards_pick_ui(ui, &mut boards, &mut changed);
                    });
                    if ctx.input(|i| i.viewport().close_requested()) {
                        close = true;
                    }
                }
            });
            self.show_boards = !close;
            if changed {
                self.settings.boards = boards;
                self.mark_dirty();
                if !self.settings.boards.contains(&self.current_board) {
                    if let Some(b) = self.settings.boards.first().cloned() {
                        self.switch_board(&b);
                    }
                }
            }
        }

        if self.show_filters {
            let mut changed = false;
            let mut close = false;
            let mut filters = self.settings.filters.clone();
            let mut sel = self.filter_sel;
            let mut btext = std::mem::take(&mut self.fboard_filter);
            let extra: Vec<(String, String)> = self.boards_all.iter().map(|b| (b.board.clone(), b.title.clone())).collect();
            let builder = egui::ViewportBuilder::default().with_title("Rustchan — Filters").with_decorations(false).with_inner_size([980.0, 560.0]).with_min_inner_size([480.0, 300.0]).with_icon(self.icon.clone());
            ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("filters_window"), builder, |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    let mut open = true;
                    egui::Window::new("Filters").open(&mut open).default_size([880.0, 520.0]).show(ctx, |ui| {
                        filters_list_ui(ui, &mut filters, &mut sel, &mut changed);
                        ui.separator();
                        filter_edit_ui(ui, &mut filters, &mut sel, &mut btext, &extra, &mut changed);
                    });
                    if !open {
                        close = true;
                    }
                } else {
                    resize_handles(ctx);
                    window_border(ctx);
                    if title_bar(ctx, "filters", "Filters", false) {
                        close = true;
                    }
                    egui::SidePanel::left("filters_list_panel").resizable(true).default_width(240.0).min_width(150.0).show(ctx, |ui| {
                        filters_list_ui(ui, &mut filters, &mut sel, &mut changed);
                    });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        filter_edit_ui(ui, &mut filters, &mut sel, &mut btext, &extra, &mut changed);
                    });
                    if ctx.input(|i| i.viewport().close_requested()) {
                        close = true;
                    }
                }
            });
            self.fboard_filter = btext;
            self.filter_sel = sel;
            self.show_filters = !close;
            if changed {
                self.settings.filters = filters;
                self.filters_version += 1;
                self.mark_dirty();
            }
        }

    }
}


fn copy_to_clipboard(agent: &ureq::Agent, dir: &Path, url: &str, name: &str) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Windows only".into());
    }
    let src = fetch_to_cache(agent, dir, url)?;
    let cdir = dir.join("clip");
    let _ = std::fs::create_dir_all(&cdir);
    let dest = cdir.join(name);
    std::fs::copy(&src, &dest).map_err(|e| e.to_string())?;
    let script = "$ErrorActionPreference='Stop'; Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $p=$env:RC_CLIP; \
        $d=New-Object System.Windows.Forms.DataObject; $c=New-Object System.Collections.Specialized.StringCollection; [void]$c.Add($p); $d.SetFileDropList($c); \
        try { $img=[System.Drawing.Image]::FromFile($p); $bmp=New-Object System.Drawing.Bitmap($img); $img.Dispose(); $d.SetImage($bmp) } catch {}; \
        [System.Windows.Forms.Clipboard]::SetDataObject($d,$true,10,200)";
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-WindowStyle", "Hidden", "-Command", script]).env("RC_CLIP", &dest);
    hide_console(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().chars().take(80).collect())
    }
}

fn all_board_slugs(extra: &[(String, String)]) -> Vec<String> {
    let mut v: Vec<String> = CATS.iter().flat_map(|&(_, _, _, l)| l.iter().map(|&(s, _)| s.to_string())).collect();
    for (b, _) in extra {
        if !v.contains(b) {
            v.push(b.clone());
        }
    }
    v
}

fn board_chooser(ui: &mut Ui, boards: &mut String, extra: &[(String, String)], text: &mut String, salt: &str) -> bool {
    let all = all_board_slugs(extra);
    let mut sel: Vec<String> = if boards.trim().is_empty() {
        all.clone()
    } else {
        boards.split(',').map(|s| s.trim().trim_matches('/').to_lowercase()).filter(|s| !s.is_empty() && s != "-").collect()
    };
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(text).hint_text("Filter…").desired_width(150.0));
        if ui.button("Select all").clicked() {
            sel = all.clone();
            changed = true;
        }
        if ui.button("Clear all").clicked() {
            sel.clear();
            changed = true;
        }
        ui.label(RichText::new(format!("{} of {} boards", sel.iter().filter(|b| all.contains(b)).count(), all.len())).color(TEXT2));
    });
    ui.separator();
    let f = text.trim().to_lowercase();
    egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]).show(ui, |ui| {
        let ncols = ((ui.available_width() / 150.0).floor() as usize).clamp(1, 5);
        ui.columns(ncols, |cols| {
            for (ci, ui) in cols.iter_mut().enumerate() {
                ui.spacing_mut().item_spacing.y = 1.0;
                for &(name, nsfw, col, list) in CATS {
                    if col % ncols != ci {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).strong().underline());
                        if nsfw {
                            ui.label(RichText::new("(NSFW)").small().color(ERR));
                        }
                    });
                    for &(slug, title) in list {
                        if !f.is_empty() && !slug.contains(f.as_str()) && !title.to_lowercase().contains(&f) {
                            continue;
                        }
                        let on = sel.iter().any(|b| b.as_str() == slug);
                        if ui.selectable_label(on, title).on_hover_text(format!("/{}/", slug)).clicked() {
                            if on {
                                sel.retain(|b| b.as_str() != slug);
                            } else {
                                sel.push(slug.to_string());
                            }
                            changed = true;
                        }
                    }
                    ui.add_space(6.0);
                }
            }
        });
        let others: Vec<&(String, String)> = extra
            .iter()
            .filter(|(b, _)| !CATS.iter().any(|&(_, _, _, l)| l.iter().any(|&(s, _)| s == b.as_str())))
            .filter(|(b, t)| f.is_empty() || b.to_lowercase().contains(&f) || t.to_lowercase().contains(&f))
            .collect();
        if !others.is_empty() {
            ui.separator();
            ui.label(RichText::new("Other boards").strong().underline());
            ui.horizontal_wrapped(|ui| {
                for (b, t) in others {
                    let on = sel.contains(b);
                    if ui.selectable_label(on, format!("/{}/", b)).on_hover_text(t).clicked() {
                        if on {
                            sel.retain(|x| x != b);
                        } else {
                            sel.push(b.clone());
                        }
                        changed = true;
                    }
                }
            });
        }
    });
    if changed {
        *boards = if sel.is_empty() {
            "-".into()
        } else if all.iter().all(|b| sel.contains(b)) {
            String::new()
        } else {
            sel.join(", ")
        };
    }
    changed
}

fn filter_name(f: &Filter) -> String {
    let t = f.pattern.trim().replace('\n', ", ");
    if t.is_empty() {
        "(new filter)".into()
    } else if t.chars().count() > 26 {
        t.chars().take(26).collect::<String>() + "…"
    } else {
        t
    }
}

fn filters_list_ui(ui: &mut Ui, filters: &mut Vec<Filter>, sel: &mut usize, changed: &mut bool) {
    if ui.add(egui::Button::new("+ New filter").min_size(vec2(ui.available_width(), 26.0))).clicked() {
        filters.push(Filter::default());
        *sel = filters.len() - 1;
        *changed = true;
    }
    ui.add_space(2.0);
    ui.label(RichText::new("Threads containing your keywords get pinned automatically.").color(TEXT2).size(11.5));
    ui.separator();
    egui::ScrollArea::vertical().id_salt("filters_list").auto_shrink([false, false]).show(ui, |ui| {
        for i in 0..filters.len() {
            ui.horizontal(|ui| {
                *changed |= ui.checkbox(&mut filters[i].enabled, "").changed();
                let name = filter_name(&filters[i]);
                if ui.selectable_label(*sel == i, name).clicked() {
                    *sel = i;
                }
            });
        }
    });
}

fn filter_edit_ui(ui: &mut Ui, filters: &mut Vec<Filter>, sel: &mut usize, text: &mut String, extra: &[(String, String)], changed: &mut bool) {
    if filters.is_empty() {
        ui.label(RichText::new("No filters yet — press “+ New filter”.").color(TEXT2));
        return;
    }
    if *sel >= filters.len() {
        *sel = filters.len() - 1;
    }
    let mut delete = false;
    {
        let f = &mut filters[*sel];
        ui.horizontal(|ui| {
            *changed |= ui.checkbox(&mut f.enabled, "Enabled").changed();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Delete filter").clicked() {
                    delete = true;
                }
            });
        });
        ui.add_space(4.0);
        ui.label(RichText::new("Keywords").strong());
        ui.label(RichText::new("Separate words with commas or new lines. Any match counts; the title, comment and file name are searched.").color(TEXT2).size(12.0));
        let bad = f.regex && regex::Regex::new(&f.pattern).is_err();
        let mut te = egui::TextEdit::multiline(&mut f.pattern).desired_rows(3).desired_width(f32::INFINITY).hint_text("e.g. wallpaper, cats, ...");
        if bad {
            te = te.text_color(ERR);
        }
        *changed |= ui.add(te).changed();
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            *changed |= ui
                .checkbox(&mut f.auto_pin, "Auto pin")
                .on_hover_text("Pins matching threads while they are alive. “Unpin” on a card only affects that one thread; a restarted thread is a new thread.")
                .changed();
            *changed |= ui.checkbox(&mut f.hide, "Hide matches").changed();
            *changed |= ui.checkbox(&mut f.regex, "Regex").changed();
            ui.separator();
            ui.label("Tag");
            *changed |= ui.add(egui::TextEdit::singleline(&mut f.tag).desired_width(110.0).hint_text("optional")).changed();
            *changed |= ui.color_edit_button_srgb(&mut f.color).changed();
        });
        ui.separator();
        ui.label(RichText::new("Works on boards").strong());
        *changed |= board_chooser(ui, &mut f.boards, extra, text, "filter_boards");
    }
    if delete {
        filters.remove(*sel);
        *changed = true;
        if *sel >= filters.len() && *sel > 0 {
            *sel -= 1;
        }
    }
}

fn sorted_entries<'a>(cats: &'a HashMap<String, CatalogData>, st: &Settings, boards_list: &'a [String], q: &str) -> Vec<(&'a str, usize)> {
    let mut entries: Vec<(&str, usize)> = vec![];
    for b in boards_list {
        let Some(cd) = cats.get(b) else { continue };
        for (i, v) in cd.views.iter().enumerate() {
            if !v.hidden && (q.is_empty() || v.search.contains(q) || v.key_no == q) {
                entries.push((b.as_str(), i));
            }
        }
    }
    let pin_key = |v: &ThreadView| -> (u8, usize) {
        if let Some(p) = st.pinned.iter().position(|k| *k == v.key) {
            (0, p)
        } else if v.auto_pin && !st.unpinned.contains(&v.key) {
            (1, 0)
        } else {
            (2, 0)
        }
    };
    let sort = st.sort;
    entries.sort_by(|a, b| {
        let (va, vb) = (view_of(cats, a), view_of(cats, b));
        pin_key(va).cmp(&pin_key(vb)).then_with(|| match sort {
            SortMode::Images => vb.op.images.cmp(&va.op.images).then_with(|| a.cmp(b)),
            SortMode::Newest => vb.op.time.cmp(&va.op.time),
        })
    });
    entries
}

fn view_of<'a>(cats: &'a HashMap<String, CatalogData>, e: &(&str, usize)) -> &'a ThreadView {
    &cats[e.0].views[e.1]
}

fn grid_settings_ui(ui: &mut Ui, g: &mut GridSettings) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label("Columns");
        ch |= ui
            .add(egui::DragValue::new(&mut g.columns).range(0..=12).custom_formatter(|n, _| if n < 0.5 { "Auto".to_string() } else { format!("{}", n as u32) }))
            .changed();
    });
    ch |= ui.add(egui::Slider::new(&mut g.card_width, 140.0..=420.0).text("Card width (auto)")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.thumb_height, 80.0..=360.0).text("Thumbnail height")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.gap, 0.0..=24.0).text("Spacing")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.comment_lines, 0..=4).text("Description lines (0 = hidden)")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.title_size, 9.0..=20.0).text("Title size")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.comment_size, 8.0..=16.0).text("Description size")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.rounding, 0.0..=14.0).text("Corner radius")).changed();
    ch |= ui.add(egui::Slider::new(&mut g.pin_border, 1.0..=14.0).text("Pinned border")).changed();
    ch |= ui.checkbox(&mut g.crop_thumbs, "Crop thumbnails to fill").changed();
    ui.horizontal_wrapped(|ui| {
        ch |= ui.checkbox(&mut g.show_title, "Title").changed();
        ch |= ui.checkbox(&mut g.show_meta, "Info line").changed();
        ch |= ui.checkbox(&mut g.show_tags, "Tags").changed();
    });
    ui.horizontal_wrapped(|ui| {
        ch |= ui.checkbox(&mut g.show_images, "Images").changed();
        ch |= ui.checkbox(&mut g.show_time, "Time").changed();
    });
    if ui.button("Reset grid to defaults").clicked() {
        *g = GridSettings::default();
        ch = true;
    }
    ch
}

#[allow(clippy::too_many_arguments)]
fn draw_card(ui: &mut Ui, size: Vec2, v: &ThreadView, loader: &LoaderShared, g: &GridSettings, manual_pin: bool, tick: u64, now: i64, show_board: bool) -> CardAction {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return CardAction::None;
    }
    let mut action = CardAction::None;
    let p = ui.painter_at(rect);
    let text_c = ui.visuals().text_color();
    let card_bg = ui.visuals().widgets.noninteractive.bg_fill;
    let line_c = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let hover_c = ui.visuals().selection.stroke.color;
    let sel_c = ui.visuals().selection.bg_fill;
    p.rect_filled(rect, Rounding::same(g.rounding), if manual_pin { PIN_BG } else { card_bg });
    let meta_c = if manual_pin { PIN_META } else { TEXT2 };
    let com_c = if manual_pin { PIN_COMMENT } else { Color32::from_gray(125) };
    let thumb = Rect::from_min_size(rect.min, vec2(rect.width(), g.thumb_height));
    p.rect_filled(thumb, Rounding::ZERO, ui.visuals().extreme_bg_color);
    if let Some(url) = &v.thumb {
        loader.request(url, true, false, false);
        if let Some((id, sz)) = loader.texture(url, tick) {
            paint_image(&p, thumb, id, sz, g.crop_thumbs);
        }
    } else {
        p.text(thumb.center(), Align2::CENTER_CENTER, "no image", FontId::proportional(13.0), Color32::from_gray(0x9E));
    }

    if show_board {
        chip(&p, thumb.left_top() + vec2(4.0, 4.0), &format!("/{}/", v.key.split('/').next().unwrap_or("")), Color32::from_black_alpha(175), Color32::from_gray(0xDD), 10.5);
    }
    if g.show_tags {
        let mut x = thumb.left() + 6.0;
        let y = thumb.bottom() - 24.0;
        for (name, col) in &v.tags {
            let r = chip(&p, pos2(x, y), name, *col, Color32::WHITE, 11.5);
            x = r.right() + 4.0;
            if x > thumb.right() - 30.0 {
                break;
            }
        }
    }
    let x = rect.left() + 6.0;
    let w = rect.width() - 12.0;
    let mut y = thumb.bottom() + 4.0;
    if g.show_title {
        let title_c = if manual_pin { PIN_TITLE } else { ui.visuals().strong_text_color() };
        let gal = text_galley(ui, &v.title, g.title_size, title_c, w, 1);
        p.galley(pos2(x, y), gal, title_c);
        y += g.title_size + 6.0;
    }
    if g.show_meta {
        let mut parts: Vec<String> = vec![];
        if g.show_images {
            parts.push(format!("{} images", v.op.images));
        }
        if g.show_time {
            parts.push(ago(v.op.time, now));
        }
        let gal = text_galley(ui, &parts.join(" · "), 11.0, meta_c, w, 1);
        p.galley(pos2(x, y), gal, meta_c);
        y += 16.0;
    }
    if g.comment_lines > 0 && !v.comment.is_empty() {
        let gal = text_galley(ui, &v.comment, g.comment_size, com_c, w, g.comment_lines as usize);
        p.galley(pos2(x, y), gal, com_c);
    }

    let hovered = resp.hovered();
    let pinned_v = manual_pin;
    let bw = if pinned_v { g.pin_border } else if hovered { 1.5 } else { 1.0 };
    let bc = if pinned_v { sel_c } else if hovered { hover_c } else { line_c };
    p.rect_stroke(rect.shrink(bw / 2.0), Rounding::same(g.rounding), Stroke::new(bw, bc));

    let pg = p.layout_no_wrap((if manual_pin { "Unpin" } else { "Pin" }).to_owned(), FontId::proportional(10.5), Color32::WHITE);
    let ps = pg.size();
    let btn = Rect::from_min_size(pos2(thumb.right() - ps.x - 8.0 - 4.0, thumb.top() + 4.0), ps + vec2(8.0, 3.0));
    let mr = ui.interact(btn, resp.id.with("pin"), Sense::click());
    p.rect_filled(btn, Rounding::same(2.0), if manual_pin { sel_c } else { Color32::from_black_alpha(if mr.hovered() { 205 } else { 135 }) });
    p.galley(btn.min + vec2(4.0, 1.5), pg, Color32::WHITE);
    if mr.clicked() || resp.secondary_clicked() {
        action = CardAction::TogglePin;
    }

    if action == CardAction::None && resp.clicked() && !mr.hovered() {
        action = CardAction::Open;
    }
    let tip = format!("{}\nNo. {}\nPosted {} ({})\n{} images", v.title, v.op.no, abs_time(v.op.time), ago(v.op.time, now), v.op.images);
    if !mr.hovered() {
        resp.on_hover_text(tip);
    }
    action
}

fn post_panel(ui: &mut Ui, g: &Gallery) {
    ui.hyperlink_to("Open thread in browser", format!("https://boards.4chan.org/{}/thread/{}", g.board, g.no));
    let Some(m) = g.media.get(g.index) else {
        ui.label("No media selected");
        return;
    };
    let Some(post) = g.posts.get(m.post_idx) else { return };
    let link = ui.visuals().hyperlink_color;
    let text_c = ui.visuals().text_color();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("No.{}", post.no)).color(link).strong());
        let name = if post.name.is_empty() { "Anonymous" } else { &post.name };
        ui.label(RichText::new(html_to_text(name)).color(GREEN_TEXT));
        if !post.trip.is_empty() {
            ui.label(RichText::new(&post.trip).color(TEXT2));
        }
        if !post.id.is_empty() {
            ui.label(RichText::new(format!("ID: {}", post.id)).color(TEXT2));
        }
        if !post.country_name.is_empty() {
            ui.label(RichText::new(&post.country_name).color(TEXT2));
        }
        ui.label(RichText::new(format!("{} ({})", abs_time(post.time), ago(post.time, now_secs()))).color(TEXT2));
    });
    let sub = html_to_text(&post.sub);
    if !sub.trim().is_empty() {
        ui.label(RichText::new(sub).size(14.0).color(text_c));
    }
    ui.label(RichText::new(format!("File: {}{}  —  {}, {}×{}", html_to_text(&post.filename), post.ext, fmt_size(post.fsize), post.w, post.h)).color(TEXT2).size(12.5));
    ui.separator();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let text = html_to_text(&post.com);
        if text.trim().is_empty() {
            ui.label(RichText::new("(no comment)").color(TEXT2));
        }
        for line in text.lines() {
            let col = if line.starts_with(">>") {
                link
            } else if line.starts_with('>') {
                GREEN_TEXT
            } else {
                text_c
            };
            ui.label(RichText::new(line).color(col).size(14.5));
        }
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.tick += 1;
        self.track_window(ctx);
        resize_handles(ctx);
        window_border(ctx);
        let tb_title = match &self.gallery {
            Some(g) => format!("/{}/  {}", g.board, g.title),
            None => match self.boards_all.iter().find(|x| x.board == self.current_board).map(|x| x.title.clone()) {
                Some(t) if !t.is_empty() => format!("/{}/ — {}", self.current_board, html_to_text(&t)),
                _ => format!("/{}/", self.current_board),
            },
        };
        title_bar(ctx, "main", &tb_title, true);
        if self.gallery.is_none() && ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2)) {
            self.reopen_last();
        }
        self.poll();
        self.loader.prune(self.tick);
        if self.gallery.is_some() {
            self.gallery_ui(ctx);
        } else {
            if self.player.is_some() {
                self.player = None;
                let _ = self.audio.send(AudioCmd::Stop);
            }
            self.grid_ui(ctx);
        }
        self.windows(ctx);
        if (self.dirty || self.hist_dirty) && self.last_save.elapsed() > Duration::from_millis(600) {
            self.save_now();
        }
        if self.dirty || self.hist_dirty {
            ctx.request_repaint_after(Duration::from_millis(700));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player = None;
        let _ = self.audio.send(AudioCmd::Stop);
        self.dirty = true;
        self.hist_dirty = true;
        self.save_now();
    }
}

fn main() -> eframe::Result<()> {
    let st: Settings = load_json(&settings_file());
    let mut vb = egui::ViewportBuilder::default().with_min_inner_size([320.0, 240.0]).with_title("Rustchan").with_decorations(false).with_icon(make_icon());
    let w = &st.win;
    if w.valid && w.w >= 320.0 && w.h >= 240.0 {
        vb = vb.with_inner_size([w.w, w.h]).with_position([w.x, w.y]);
    } else {
        vb = vb.with_inner_size([1360.0, 860.0]);
    }
    if w.maximized {
        vb = vb.with_maximized(true);
    }
    let options = eframe::NativeOptions { viewport: vb, ..Default::default() };
    eframe::run_native("Rustchan", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
