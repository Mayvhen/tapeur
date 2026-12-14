//! Anonymous, bounded media loading; this module never receives a session or auth headers.
use crate::{
    api::{Media, MediaKind, Profile},
    player::{ClipCache, Player},
    theme,
};
use eframe::egui::{self, RichText};
use std::{
    collections::HashMap,
    io::{Cursor, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

pub fn valid_url(input: &str, video: bool) -> bool {
    if input.len() > 4096 || input.bytes().any(|b| b <= 32 || b == 127 || b == b'\\') {
        return false;
    }
    let Ok(url) = url::Url::parse(input) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.fragment().is_none()
        && url.host_str()
            == Some(if video {
                "video.twimg.com"
            } else {
                "pbs.twimg.com"
            })
}

fn profile_avatar_url(input: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if !valid_url(input, false) {
        return Cow::Borrowed(input);
    }
    let mut url = url::Url::parse(input).unwrap();
    if !url.path().starts_with("/profile_images/") {
        return Cow::Borrowed(input);
    }
    let Some((directory, filename)) = url.path().rsplit_once('/') else {
        return Cow::Borrowed(input);
    };
    let Some((stem, extension)) = filename.rsplit_once('.') else {
        return Cow::Borrowed(input);
    };
    if extension.is_empty() {
        return Cow::Borrowed(input);
    }
    let Some(stem) = ["_normal", "_bigger", "_mini"]
        .into_iter()
        .find_map(|suffix| stem.strip_suffix(suffix))
    else {
        return Cow::Borrowed(input);
    };
    if stem.is_empty() {
        return Cow::Borrowed(input);
    }
    // Upgrade only the profile header; feed avatars keep their small cached variants.
    let path = format!("{directory}/{stem}_400x400.{extension}");
    url.set_path(&path);
    Cow::Owned(url.into())
}

fn original_url(input: &str) -> String {
    if !valid_url(input, false) {
        return input.into();
    }
    let mut url = url::Url::parse(input).unwrap();
    if url.path().starts_with("/media/") {
        // gallery-dl's twitter extractor documents /media/ID?format=jpg&name=orig.
        // https://github.com/mikf/gallery-dl/blob/master/gallery_dl/extractor/twitter.py
        let pairs: Vec<_> = url
            .query_pairs()
            .filter(|(key, _)| key != "name")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        let path = url.path().to_owned();
        if let Some((base, size)) = path.rsplit_once(':')
            && ["thumb", "small", "medium", "large", "orig"].contains(&size)
        {
            url.set_path(base);
        }
        let mut pairs = pairs;
        if let Some((base, extension)) = url.path().rsplit_once('.')
            && ["jpg", "jpeg", "png", "webp"].contains(&extension)
        {
            let format = extension.to_owned();
            let path = base.to_owned();
            url.set_path(&path);
            if !pairs.iter().any(|(key, _)| key == "format") {
                pairs.push(("format".into(), format));
            }
        }
        url.query_pairs_mut()
            .clear()
            .extend_pairs(pairs)
            .append_pair("name", "orig");
    } else if url.path().starts_with("/profile_images/") {
        if let Some((stem, extension)) = url.path().rsplit_once('.')
            && let Some(base) = ["_normal", "_bigger", "_mini", "_400x400"]
                .into_iter()
                .find_map(|suffix| stem.strip_suffix(suffix))
            && !base.ends_with('/')
            && !extension.is_empty()
        {
            let path = format!("{base}.{extension}");
            url.set_path(&path);
        }
    } else if url.path().starts_with("/profile_banners/")
        && let Some((base, size)) = url.path().rsplit_once('/')
        && [
            "300x100",
            "600x200",
            "1500x500",
            "mobile",
            "mobile_retina",
            "web",
            "web_retina",
            "ipad",
            "ipad_retina",
        ]
        .contains(&size)
    {
        let path = format!("{base}/1500x500");
        url.set_path(&path);
    }
    url.into()
}

#[cfg(test)]
fn fetch(input: &str, video: bool, offline: bool) -> Result<Vec<u8>, String> {
    fetch_cancellable(input, video, offline, || false)
}

pub(crate) fn fetch_cancellable(
    input: &str,
    video: bool,
    offline: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u8>, String> {
    if cancelled() {
        return Err("Media cancelled".into());
    }
    if offline {
        return crate::sample::bytes(input)
            .map(Vec::from)
            .ok_or_else(|| "Offline sample: external media blocked".into());
    }
    if !valid_url(input, video) {
        return Err("Media URL blocked: expected an approved HTTPS CDN".into());
    }
    download(input, video, cancelled)
}

fn download(input: &str, video: bool, cancelled: impl Fn() -> bool) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(if video { 30 } else { 12 })))
        .max_redirects(0)
        .build()
        .into();
    let mut response = agent
        .get(input)
        .call()
        .map_err(|_| "Media network/TLS/timeout error; no automatic retry")?;
    if response.status().as_u16() != 200 {
        return Err("Media unavailable; redirects and non-200 responses are blocked".into());
    }
    use std::io::Read;
    let limit = if video { 64 << 20 } else { 8 << 20 };
    let mut bytes = Vec::new();
    let mut buffer = [0; 32 * 1024];
    let mut reader = response.body_mut().as_reader();
    loop {
        if cancelled() {
            return Err("Media cancelled".into());
        }
        let count = reader
            .read(&mut buffer)
            .map_err(|_| "Media body unreadable or timed out")?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len() + count > limit {
            return Err("Media exceeds the download size limit".into());
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

pub(crate) fn clip_file(bytes: &[u8]) -> Result<std::fs::File, String> {
    // Only self-contained MP4/GIF payloads reach libmpv, never remote URLs or playlists.
    if bytes.len() > 64 << 20
        || !(bytes.get(4..8) == Some(b"ftyp")
            || bytes.starts_with(b"GIF87a")
            || bytes.starts_with(b"GIF89a"))
    {
        return Err("Expected a bounded MP4 or GIF clip (no playlists/streams)".into());
    }
    use std::{
        os::unix::fs::OpenOptionsExt,
        sync::atomic::{AtomicU64, Ordering},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "tapeur-{}-{}.clip",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| "Could not create private temporary clip")?;
    std::fs::remove_file(&path).map_err(|_| "Could not unlink temporary clip")?;
    file.write_all(bytes)
        .map_err(|_| "Could not store temporary clip (disk full?)")?;
    Ok(file)
}

fn decode(bytes: Vec<u8>) -> Result<egui::ColorImage, String> {
    decode_size(bytes, false)
}
fn decode_size(bytes: Vec<u8>, original: bool) -> Result<egui::ColorImage, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "Unknown image format")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(if original { 8192 } else { 4096 });
    limits.max_image_height = Some(if original { 8192 } else { 4096 });
    limits.max_alloc = Some(if original { 128 << 20 } else { 64 << 20 });
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|_| "Image exceeds decode limits or is unsupported")?;
    let edge = if original { 3072 } else { 1024 };
    let image = image
        .thumbnail(edge.min(image.width()), edge.min(image.height()))
        .into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        &image,
    ))
}
struct Cached {
    texture: egui::TextureHandle,
    touched: u64,
    bytes: usize,
}
struct Loaded {
    generation: u64,
    url: String,
    original: bool,
    cancelled: Arc<AtomicBool>,
    result: Result<egui::ColorImage, String>,
}
struct Job {
    generation: u64,
    url: String,
    original: bool,
    cancelled: Arc<AtomicBool>,
}
const MAX_GIFS: usize = 2;
struct Playing {
    key: String,
    player: Arc<Player>,
    texture: Option<egui::TextureHandle>,
    status: String,
    paused: bool,
    position: Option<f64>,
    duration: Option<f64>,
    ended: bool,
    failed: bool,
    seen: bool,
    last_activity: f64,
    pointer_inside: bool,
    controls_focused: bool,
    keyboard_controls: bool,
}
impl Playing {
    fn new(player: Arc<Player>, key: &str, media: &Media) -> Self {
        player.play(
            media.playback.as_deref().unwrap(),
            media.kind == MediaKind::Gif,
            media.aspect,
        );
        player.touch();
        Self {
            key: key.into(),
            player,
            texture: None,
            status: "Loading clip…".into(),
            paused: false,
            position: None,
            duration: None,
            ended: false,
            failed: false,
            seen: true,
            last_activity: 0.0,
            pointer_inside: false,
            controls_focused: false,
            keyboard_controls: false,
        }
    }
    fn toggle_playback(&mut self) {
        if self.ended {
            self.player.seek(0.0);
            self.paused = false;
        } else {
            self.paused = !self.paused;
        }
    }
    fn update(&mut self, ctx: &egui::Context) {
        let snapshot = self.player.snapshot();
        self.status = snapshot.status;
        self.ended = snapshot.ended;
        self.failed = snapshot.failed;
        self.position = snapshot.position;
        self.duration = snapshot.duration;
        if let Some(image) = snapshot.frame {
            if let Some(texture) = &mut self.texture {
                texture.set(image, Default::default());
            } else {
                self.texture = Some(ctx.load_texture("playing clip", image, Default::default()));
            }
        }
    }
}
impl Drop for Playing {
    fn drop(&mut self) {
        self.player.stop();
    }
}
fn fit_image(bounds: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let scale = (bounds.width() / size.x)
        .min(bounds.height() / size.y)
        .max(0.0);
    egui::Rect::from_center_size(bounds.center(), size * scale)
}
fn time_label(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|v| v.is_finite() && *v >= 0.0) else {
        return "--:--".into();
    };
    let seconds = seconds.min(u32::MAX as f64) as u32;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}
fn gallery_arrow(viewport: egui::Rect, direction: isize) -> egui::Rect {
    egui::Rect::from_center_size(
        egui::pos2(
            if direction < 0 {
                viewport.left() + 24.0
            } else {
                viewport.right() - 24.0
            },
            viewport.center().y,
        ),
        egui::vec2(40.0, 44.0),
    )
}
fn gif_badge(rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 26.0),
        egui::vec2(32.0, 18.0),
    )
}
fn strip_rect(rect: egui::Rect) -> egui::Rect {
    let height = if rect.width() < 300.0 { 68.0f32 } else { 52.0 };
    egui::Rect::from_min_max(
        egui::pos2(rect.left(), (rect.bottom() - height).max(rect.top())),
        rect.max,
    )
}
#[derive(Clone, Copy)]
enum Icon {
    Play,
    Pause,
    Speaker(bool),
    Fullscreen,
}
fn icon_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    label: &str,
    icon: Icon,
) -> egui::Response {
    let response = ui.interact(rect, id, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    paint_icon(ui, rect, &response, icon);
    response.on_hover_text(label)
}
fn paint_icon(ui: &egui::Ui, rect: egui::Rect, response: &egui::Response, icon: Icon) {
    let id = response.id;
    let hover = ui.ctx().animate_bool_with_time(
        id.with("hover"),
        response.hovered() || response.has_focus(),
        ui.style().animation_time,
    );
    let pressed = ui.ctx().animate_bool_with_time(
        id.with("press"),
        response.is_pointer_button_down_on(),
        ui.style().animation_time,
    );
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    if hover > 0.0 {
        painter.rect_filled(
            rect,
            6,
            egui::Color32::from_rgba_unmultiplied(0x3c, 0x38, 0x36, (136.0 * hover) as u8),
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            6,
            egui::Stroke::new(1.5, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    let center = rect.center();
    let scale = (rect.width().min(rect.height()) / 28.0).min(1.0) * (1.0 - 0.08 * pressed);
    let point = |x, y| center + egui::vec2(x, y) * scale;
    let stroke = egui::Stroke::new(1.7, theme::TEXT);
    match icon {
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![point(-5.0, -8.0), point(8.0, 0.0), point(-5.0, 8.0)],
                theme::TEXT,
                egui::Stroke::NONE,
            ));
        }
        Icon::Pause => {
            for x in [-5.0, 4.0] {
                painter.line_segment(
                    [point(x, -7.0), point(x, 7.0)],
                    egui::Stroke::new(3.0, theme::TEXT),
                );
            }
        }
        Icon::Speaker(muted) => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    point(-9.0, -3.0),
                    point(-5.0, -3.0),
                    point(0.0, -7.0),
                    point(0.0, 7.0),
                    point(-5.0, 3.0),
                    point(-9.0, 3.0),
                ],
                theme::TEXT,
                egui::Stroke::NONE,
            ));
            if muted {
                painter.line_segment([point(4.0, -4.0), point(10.0, 4.0)], stroke);
                painter.line_segment([point(4.0, 4.0), point(10.0, -4.0)], stroke);
            } else {
                painter.add(egui::Shape::line(
                    vec![point(4.0, -6.0), point(8.0, 0.0), point(4.0, 6.0)],
                    stroke,
                ));
            }
        }
        Icon::Fullscreen => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                painter.add(egui::Shape::line(
                    vec![
                        point(x * 3.0, y * 8.0),
                        point(x * 8.0, y * 8.0),
                        point(x * 8.0, y * 3.0),
                    ],
                    stroke,
                ));
            }
        }
    }
}
fn controls_visible(playing: &mut Playing, ui: &egui::Ui, rect: egui::Rect, focused: bool) -> bool {
    ui.input(|i| {
        if i.key_pressed(egui::Key::Tab) {
            playing.keyboard_controls = true;
        }
        if i.pointer.any_pressed() {
            playing.keyboard_controls = false;
        }
    });
    let controls_focused = playing.keyboard_controls && playing.controls_focused;
    let (now, inside, activity) = ui.input(|i| {
        let inside = i.pointer.hover_pos().is_some_and(|p| rect.contains(p));
        (
            i.time,
            inside,
            inside && (i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_down())
                || i.key_pressed(egui::Key::Tab),
        )
    });
    if activity || inside && !playing.pointer_inside || focused || controls_focused {
        playing.last_activity = now;
    }
    playing.pointer_inside = inside;
    let forced = playing.paused
        || playing.ended
        || playing.failed
        || playing.texture.is_none()
        || focused
        || controls_focused;
    let remaining = 2.0 - (now - playing.last_activity);
    if !forced && remaining > 0.0 {
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(remaining));
    }
    forced || remaining > 0.0
}
fn playback_strip(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    playing: &mut Playing,
    fullscreen: bool,
) -> bool {
    let strip = strip_rect(rect);
    ui.painter().rect_filled(
        strip,
        8,
        egui::Color32::from_rgba_unmultiplied(0x28, 0x28, 0x28, 0x99),
    );
    let mut controls = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("strip")
            .max_rect(strip.shrink(4.0)),
    );
    controls.set_clip_rect(ui.clip_rect().intersect(strip));
    controls.spacing_mut().interact_size.y = 18.0;
    controls.spacing_mut().slider_width = (strip.width() - 8.0).max(1.0);
    let mut position = playing.position.unwrap_or(0.0);
    let seek = controls.add_enabled(
        playing.duration.is_some(),
        egui::Slider::new(&mut position, 0.0..=playing.duration.unwrap_or(1.0)).show_value(false),
    );
    seek.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Slider,
            playing.duration.is_some(),
            "Seek playback position",
        )
    });
    let mut focused = seek.has_focus();
    if seek.on_hover_text("Seek playback position").changed() {
        playing.player.seek(position);
    }
    let row_y = strip.top() + 22.0;
    let button_rect = |x| egui::Rect::from_min_size(egui::pos2(x, row_y), egui::vec2(28.0, 24.0));
    let label = if playing.ended {
        "Replay"
    } else if playing.paused {
        "Play"
    } else {
        "Pause"
    };
    let play = icon_button(
        &mut controls,
        button_rect(strip.left() + 4.0),
        ui.scope_id().with("play"),
        label,
        if playing.ended || playing.paused {
            Icon::Play
        } else {
            Icon::Pause
        },
    );
    focused |= play.has_focus();
    if play.clicked() {
        playing.toggle_playback();
    }
    let (muted, mut level) = playing.player.audio();
    let mute = icon_button(
        &mut controls,
        button_rect(strip.left() + 36.0),
        ui.scope_id().with("mute"),
        if muted { "Unmute" } else { "Mute" },
        Icon::Speaker(muted),
    );
    focused |= mute.has_focus();
    let full = icon_button(
        &mut controls,
        button_rect(strip.right() - 32.0),
        ui.scope_id().with("fullscreen"),
        if fullscreen {
            "Exit fullscreen"
        } else {
            "Fullscreen"
        },
        Icon::Fullscreen,
    );
    focused |= full.has_focus();
    controls.spacing_mut().slider_width = (strip.width() - 110.0).clamp(1.0, 64.0);
    let volume = controls.place(
        egui::Rect::from_min_size(
            egui::pos2(strip.left() + 70.0, row_y),
            egui::vec2(controls.spacing().slider_width, 24.0),
        ),
        egui::Slider::new(&mut level, 0.0..=100.0).show_value(false),
    );
    focused |= volume.has_focus();
    volume.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Volume"));
    if volume.on_hover_text("Volume (0–100%)").changed() || mute.clicked() {
        playing.player.set_audio(muted ^ mute.clicked(), level);
    }
    playing.controls_focused = focused;
    let narrow = strip.width() < 300.0;
    controls.painter().text(
        if narrow {
            egui::pos2(strip.center().x, strip.bottom() - 10.0)
        } else {
            egui::pos2(strip.right() - 40.0, row_y + 12.0)
        },
        if narrow {
            egui::Align2::CENTER_CENTER
        } else {
            egui::Align2::RIGHT_CENTER
        },
        format!(
            "{} / {}",
            time_label(playing.position),
            time_label(playing.duration)
        ),
        egui::FontId::proportional(12.0),
        theme::TEXT,
    );
    #[cfg(test)]
    assert!(
        rect.contains_rect(controls.min_rect()),
        "controls escaped clip: {:?} vs {:?}",
        controls.min_rect(),
        rect
    );
    full.clicked()
}
struct Preview {
    items: Vec<Media>,
    selected: usize,
    texture: Option<egui::TextureHandle>,
    source: egui::Rect,
    opener: egui::Id,
    progress: f32,
    last_time: f64,
    closing: bool,
    focus: bool,
    slide: f32,
    playback_key: Option<String>,
}
impl Preview {
    fn advance(&mut self, now: f64, duration: f32) {
        let step = if duration <= 0.0 {
            f32::INFINITY
        } else {
            ((now - self.last_time).max(0.0) as f32 / duration).min(1.0)
        };
        self.progress = (self.progress + if self.closing { -step } else { step }).clamp(0.0, 1.0);
        let target = self.selected as f32;
        let distance = target - self.slide;
        self.slide = if distance.abs() <= step {
            target
        } else {
            self.slide + distance.clamp(-step, step)
        };
        self.last_time = now;
    }
    fn adjacent(&self, step: isize) -> Option<usize> {
        self.selected
            .checked_add_signed(step)
            .filter(|&i| i < self.items.len())
    }
    fn item_size(&self, viewport: egui::Rect, index: usize) -> egui::Vec2 {
        let aspect = self.items[index].aspect;
        let bounds = egui::Rect::from_center_size(
            viewport.center(),
            viewport.size() * egui::vec2(0.74, 0.76),
        );
        fit_image(bounds, egui::vec2(aspect, 1.0)).size()
    }
    fn center(&self, viewport: egui::Rect, index: usize) -> f32 {
        let offset: f32 = (0..index)
            .map(|n| self.item_size(viewport, n).x + 12.0)
            .sum();
        offset + self.item_size(viewport, index).x / 2.0
    }
    fn item_rect(&self, viewport: egui::Rect, index: usize) -> egui::Rect {
        let lower = self.center(viewport, self.slide.floor() as usize);
        let upper = self.center(viewport, self.slide.ceil() as usize);
        let scroll = lower + (upper - lower) * self.slide.fract();
        egui::Rect::from_center_size(
            viewport.center() + egui::vec2(self.center(viewport, index) - scroll, 0.0),
            self.item_size(viewport, index),
        )
    }
    fn rect(&self, viewport: egui::Rect) -> egui::Rect {
        let target = self.item_rect(viewport, self.selected);
        let eased = self.progress * self.progress * (3.0 - 2.0 * self.progress);
        let rect = egui::Rect::from_min_max(
            self.source.min + (target.min - self.source.min) * eased,
            self.source.max + (target.max - self.source.max) * eased,
        );
        fit_image(rect, target.size())
    }
}
pub struct MediaUi {
    players: [Arc<Player>; 3],
    jobs: mpsc::SyncSender<Job>,
    results: mpsc::Receiver<Loaded>,
    cache: HashMap<String, Cached>,
    failures: HashMap<String, String>,
    pending: HashMap<(bool, String), Arc<AtomicBool>>,
    originals: HashMap<String, Cached>,
    original_failures: HashMap<String, String>,
    original_bytes: usize,
    generation: u64,
    tick: u64,
    bytes: usize,
    video: Option<Playing>,
    gifs: Vec<Playing>,
    clip_cache: Arc<ClipCache>,
    clip_failures: HashMap<String, String>,
    viewport_visible: bool,
    preview: Option<Preview>,
    restore_focus: Option<egui::Id>,
    ctx: egui::Context,
    fullscreen_restore: Option<bool>,
}
impl MediaUi {
    pub fn new(ctx: egui::Context, offline: bool) -> Self {
        let (jobs, rx) = mpsc::sync_channel::<Job>(2);
        let rx = Arc::new(Mutex::new(rx));
        let (tx, results) = mpsc::sync_channel(2);
        for _ in 0..2 {
            let rx = rx.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                loop {
                    let Ok(job) = rx.lock().unwrap().recv() else {
                        break;
                    };
                    let cancelled = || job.cancelled.load(Ordering::Relaxed);
                    let result =
                        fetch_cancellable(&job.url, false, offline, cancelled).and_then(|bytes| {
                            if cancelled() {
                                Err("Media cancelled".into())
                            } else if job.original {
                                decode_size(bytes, true)
                            } else {
                                decode(bytes)
                            }
                        });
                    if tx
                        .send(Loaded {
                            generation: job.generation,
                            url: job.url,
                            original: job.original,
                            cancelled: job.cancelled,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
        let clip_cache = Arc::new(ClipCache::default());
        Self {
            players: std::array::from_fn(|_| {
                Arc::new(Player::new(ctx.clone(), offline, clip_cache.clone()))
            }),
            jobs,
            results,
            cache: HashMap::new(),
            failures: HashMap::new(),
            pending: HashMap::new(),
            originals: HashMap::new(),
            original_failures: HashMap::new(),
            original_bytes: 0,
            generation: 0,
            tick: 0,
            bytes: 0,
            video: None,
            gifs: Vec::new(),
            clip_cache,
            clip_failures: HashMap::new(),
            viewport_visible: true,
            preview: None,
            restore_focus: None,
            ctx,
            fullscreen_restore: None,
        }
    }
    // Slot zero is dedicated to videos; GIF players keep their muted defaults.
    pub fn audio(&self) -> (bool, f64) {
        self.players[0].audio()
    }
    pub fn set_audio(&mut self, muted: bool, volume: f64) {
        self.players[0].set_audio(muted, volume);
    }
    pub fn begin(&mut self, ctx: &egui::Context) {
        self.tick += 1;
        self.viewport_visible = ctx
            .input(|i| i.viewport().minimized != Some(true) && i.viewport().occluded != Some(true));
        if !self.viewport_visible {
            self.stop();
        }
        for playing in self.video.iter_mut().chain(&mut self.gifs) {
            playing.seen = false;
        }
        while let Ok(loaded) = self.results.try_recv() {
            let key = (loaded.original, loaded.url.clone());
            if self
                .pending
                .get(&key)
                .is_some_and(|token| Arc::ptr_eq(token, &loaded.cancelled))
            {
                self.pending.remove(&key);
            }
            if loaded.generation != self.generation || loaded.cancelled.load(Ordering::Relaxed) {
                continue;
            }
            let (cache, total, failures, budget, count) = if loaded.original {
                (
                    &mut self.originals,
                    &mut self.original_bytes,
                    &mut self.original_failures,
                    96 << 20,
                    8,
                )
            } else {
                (
                    &mut self.cache,
                    &mut self.bytes,
                    &mut self.failures,
                    32 << 20,
                    64,
                )
            };
            match loaded.result {
                Ok(image) => {
                    let bytes = image.pixels().len() * 4;
                    while *total + bytes > budget || cache.len() >= count {
                        let Some(key) = cache
                            .iter()
                            .min_by_key(|(_, v)| v.touched)
                            .map(|(k, _)| k.clone())
                        else {
                            break;
                        };
                        let evicted = cache.remove(&key).unwrap();
                        *total -= evicted.bytes;
                        // Visible working sets can exceed the budget: require Retry, not a download loop.
                        if !loaded.original
                            && evicted.touched >= self.tick.saturating_sub(1)
                            && failures.len() < 2048
                        {
                            failures.insert(key, "Image released: visible images exceed the cache budget. Retry to reload.".into());
                        }
                    }
                    *total += bytes;
                    cache.insert(
                        loaded.url,
                        Cached {
                            texture: ctx.load_texture("media", image, Default::default()),
                            bytes,
                            touched: self.tick,
                        },
                    );
                }
                Err(error) => {
                    if failures.len() < 2048 {
                        failures.insert(loaded.url, error);
                    }
                }
            }
        }
        for playing in self.video.iter_mut().chain(&mut self.gifs) {
            playing.update(ctx);
            if playing.failed && self.clip_failures.len() < 2048 {
                self.clip_failures
                    .insert(playing.key.clone(), playing.status.clone());
            }
        }
    }
    pub fn end(&mut self, ctx: &egui::Context) {
        // The parent calls end before drawing the modal; its active clip is touched there.
        if self.preview.is_some() {
            return;
        }
        if self.video.as_ref().is_some_and(|v| !v.seen) {
            self.video = None;
        }
        let before = self.gifs.len();
        self.gifs.retain(|gif| gif.seen);
        // Repaint once when a slot is freed so another visible GIF can start, without polling.
        if self.gifs.len() < before {
            ctx.request_repaint();
        }
    }
    fn restore_fullscreen(&mut self) {
        if let Some(previous) = self.fullscreen_restore.take() {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(previous));
        }
    }
    fn enter_fullscreen(&mut self) {
        if self.fullscreen_restore.is_none() {
            self.fullscreen_restore =
                Some(self.ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)));
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        }
    }
    pub fn stop(&mut self) {
        self.restore_fullscreen();
        self.cancel_originals();
        self.video = None;
        self.gifs.clear();
        self.preview = None;
        self.restore_focus = None;
    }
    pub fn preview_open(&self) -> bool {
        self.preview.is_some()
    }
    pub fn close_preview(&mut self) -> bool {
        let Some(preview) = &mut self.preview else {
            return false;
        };
        preview.closing = true;
        if preview.playback_key.is_none() {
            self.video = None;
        }
        self.gifs.clear();
        self.restore_fullscreen();
        self.cancel_originals();
        true
    }
    fn cancel_originals(&mut self) {
        self.pending.retain(|(original, _), token| {
            if *original {
                token.store(true, Ordering::Relaxed);
            }
            !*original
        });
    }
    fn request_image(&mut self, url: &str, original: bool) {
        if !original && self.preview.is_some() {
            return;
        }
        let key = (original, url.to_owned());
        let (cache, failures) = if original {
            (&self.originals, &self.original_failures)
        } else {
            (&self.cache, &self.failures)
        };
        if cache.contains_key(url)
            || failures.contains_key(url)
            || failures.len() >= 2048
            || self.pending.contains_key(&key)
            || self.pending.len() >= 2
        {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        if self
            .jobs
            .try_send(Job {
                generation: self.generation,
                url: url.into(),
                original,
                cancelled: cancelled.clone(),
            })
            .is_ok()
        {
            self.pending.insert(key, cancelled);
        }
    }
    pub fn show_preview(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.restore_focus.take() {
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
        let Some(mut preview) = self.preview.take() else {
            return;
        };
        preview.advance(ctx.input(|i| i.time), ctx.global_style().animation_time);
        if preview.closing && preview.progress == 0.0 {
            self.restore_focus = Some(preview.opener);
            ctx.request_repaint();
            return;
        }
        let item = preview.items[preview.selected].clone();
        let original = item.preview.as_deref().map(original_url);
        if item.kind == MediaKind::Photo
            && !preview.closing
            && let Some(url) = &original
        {
            self.request_image(url, true);
            if let Some(cached) = self.originals.get_mut(url) {
                cached.touched = self.tick;
                preview.texture = Some(cached.texture.clone());
            }
        }
        for (index, item) in preview.items.iter_mut().enumerate() {
            if item.kind == MediaKind::Photo {
                let texture = if index == preview.selected {
                    preview.texture.as_ref()
                } else {
                    None
                }
                .or_else(|| {
                    item.preview
                        .as_deref()
                        .and_then(|url| self.cache.get(url))
                        .map(|cached| &cached.texture)
                });
                if let Some(texture) = texture {
                    let size = texture.resolution_vec2();
                    item.aspect = size.x / size.y;
                }
            }
        }
        let viewport = ctx.content_rect();
        let rect = preview.rect(viewport);
        let opening = preview.focus;
        let id = egui::Id::unique("image preview");
        let mut destination = None;
        let mut fullscreen_clicked = false;
        if preview.playback_key.is_some()
            && let Some(video) = &mut self.video
        {
            video.seen = true;
            video.player.touch();
        }
        let response = egui::Modal::new(id)
            .area(
                egui::Area::new(id)
                    .kind(egui::UiKind::Modal)
                    .order(egui::Order::Foreground)
                    .fixed_pos(viewport.min)
                    .default_size(viewport.size())
                    .constrain(false)
                    .fade_in(false)
                    .sense(egui::Sense::hover()),
            )
            .frame(egui::Frame::new())
            .backdrop_color(egui::Color32::from_rgba_unmultiplied(
                0x28,
                0x28,
                0x28,
                (220.0 * preview.progress) as u8,
            ))
            .show(ctx, |ui| {
                ui.set_min_size(viewport.size());
                let outside = ui.interact(viewport, id.with("outside"), egui::Sense::CLICK);
                // Only cached thumbnails flank the selected original: scrolling never prefetches originals.
                if preview.items.len() > 1 && preview.progress > 0.0 {
                    for (slot, neighbor) in preview.items.iter().enumerate() {
                        if slot == preview.selected {
                            continue;
                        }
                        let neighbor_rect = preview.item_rect(viewport, slot);
                        if !neighbor_rect.intersects(viewport) {
                            continue;
                        }
                        let mut painter = ui.painter().clone();
                        painter.set_opacity(preview.progress);
                        painter.rect_filled(neighbor_rect, 10, theme::RAISED);
                        if let Some(cached) = neighbor
                            .preview
                            .as_deref()
                            .and_then(|url| self.cache.get(url))
                        {
                            let mut neighbor_ui =
                                ui.new_child(egui::UiBuilder::new().max_rect(neighbor_rect));
                            neighbor_ui.set_opacity(preview.progress);
                            egui::Image::from_texture(&cached.texture)
                                .fit_to_exact_size(neighbor_rect.size())
                                .corner_radius(10)
                                .paint_at(&neighbor_ui, neighbor_rect);
                        }
                        let neighbor_response = ui.interact(
                            neighbor_rect.intersect(viewport),
                            id.with(("neighbor", slot)),
                            egui::Sense::click(),
                        );
                        neighbor_response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                format!("View attachment: {}", neighbor.alt),
                            )
                        });
                        if neighbor_response.clicked() {
                            destination = Some(slot);
                        }
                    }
                }
                let image = ui.interact(rect, id.with("picture"), egui::Sense::click());
                if item.kind == MediaKind::Photo || preview.closing {
                    image.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("Close media preview: {}", item.alt),
                        )
                    });
                    if let Some(texture) = &preview.texture {
                        egui::Image::from_texture(texture)
                            .fit_to_exact_size(rect.size())
                            .corner_radius(10)
                            .paint_at(ui, rect);
                    } else {
                        ui.painter().rect_filled(rect, 10, theme::RAISED);
                        preview.texture = item
                            .preview
                            .as_deref()
                            .and_then(|u| self.cache.get(u))
                            .map(|c| c.texture.clone());
                    }
                } else {
                    let key = preview.playback_key.clone().unwrap_or_else(|| {
                        format!("gallery:{}", item.playback.as_deref().unwrap_or(&item.alt))
                    });
                    fullscreen_clicked = self.paint_clip(ui, &key, &item, rect, &image);
                }
                if image.has_focus() && item.kind != MediaKind::Video {
                    ui.painter().rect_stroke(
                        rect,
                        10,
                        egui::Stroke::new(2.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                if preview.focus {
                    image.request_focus();
                    preview.focus = false;
                }
                if preview.items.len() > 1 {
                    let mut navigation_focused = false;
                    for (step, label) in [(-1, "‹"), (1, "›")] {
                        let Some(index) = preview.adjacent(step) else {
                            continue;
                        };
                        let arrow = gallery_arrow(viewport, step);
                        let button =
                            ui.place(arrow, egui::Button::new(RichText::new(label).size(30.0)));
                        button.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                if step < 0 {
                                    "Previous attachment"
                                } else {
                                    "Next attachment"
                                },
                            )
                        });
                        navigation_focused |= button.has_focus();
                        if button.clicked() {
                            destination = Some(index);
                        }
                    }
                    // Sliders retain their arrow-key operation; gallery arrows work from its image/nav focus.
                    let focused = ui.memory(|m| m.focused());
                    if focused == Some(image.id)
                        || navigation_focused
                        || !matches!(item.kind, MediaKind::Video)
                    {
                        if let Some(focus) = focused {
                            ui.memory_mut(|m| {
                                m.set_focus_lock_filter(
                                    focus,
                                    egui::EventFilter {
                                        horizontal_arrows: true,
                                        ..Default::default()
                                    },
                                )
                            });
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                            destination = preview.adjacent(-1);
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                            destination = preview.adjacent(1);
                        }
                    }
                    ui.painter().text(
                        egui::pos2(viewport.center().x, viewport.bottom() - 20.0),
                        egui::Align2::CENTER_CENTER,
                        format!("{} / {}", preview.selected + 1, preview.items.len()),
                        egui::FontId::proportional(14.0),
                        theme::TEXT,
                    );
                }
                if item.kind == MediaKind::Photo
                    && let Some(url) = &original
                {
                    let status = egui::Rect::from_center_size(
                        egui::pos2(viewport.center().x, viewport.top() + 22.0),
                        egui::vec2(viewport.width().min(420.0), 32.0),
                    );
                    if let Some(error) = self.original_failures.get(url) {
                        if ui
                            .place(status, egui::Button::new("Original unavailable · Retry"))
                            .on_hover_text(error)
                            .clicked()
                        {
                            self.original_failures.remove(url);
                        }
                    } else if !self.originals.contains_key(url) && !preview.closing {
                        ui.place(status, egui::Label::new("Loading original…"));
                    }
                }
                // Children (arrows, retry, playback controls) win hit testing over the image/backdrop.
                (image.clicked() && item.kind == MediaKind::Photo) || outside.clicked()
            });
        if fullscreen_clicked {
            if self.fullscreen_restore.is_some() {
                self.restore_fullscreen();
                if preview.playback_key.is_some() {
                    preview.closing = true;
                }
            } else {
                self.enter_fullscreen();
            }
        }
        if !opening && (response.inner || response.should_close()) {
            preview.closing = true;
            if preview.playback_key.is_none() {
                self.video = None;
            }
            self.gifs.clear();
            self.restore_fullscreen();
            self.cancel_originals();
        } else if let Some(index) = destination
            && !preview.closing
        {
            self.cancel_originals();
            self.video = None;
            self.gifs.clear();
            preview.playback_key = None;
            preview.selected = index;
            let item = &preview.items[preview.selected];
            preview.texture = item
                .preview
                .as_deref()
                .and_then(|u| self.cache.get(u))
                .map(|c| c.texture.clone());
            preview.focus = true;
            ctx.request_repaint();
        }
        if preview.closing || preview.progress < 1.0 || preview.slide != preview.selected as f32 {
            ctx.request_repaint();
        }
        self.preview = Some(preview);
    }
    fn photo_click(
        &mut self,
        ui: &egui::Ui,
        response: egui::Response,
        url: Option<&str>,
        alt: &str,
    ) {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("Enlarge image: {alt}"),
            )
        });
        if response.hovered() || response.has_focus() {
            ui.painter().rect_stroke(
                response.rect,
                10,
                egui::Stroke::new(2.0, theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        if response.clicked() && self.preview.is_none() && url.is_some() {
            let item = Media {
                kind: MediaKind::Photo,
                preview: url.map(str::to_owned),
                playback: None,
                alt: alt.into(),
                aspect: url
                    .and_then(|url| self.cache.get(url))
                    .map(|c| c.texture.resolution_vec2().x / c.texture.resolution_vec2().y)
                    .unwrap_or(response.rect.aspect_ratio()),
            };
            self.open_gallery(ui, &response, &[item], 0);
        }
    }
    fn open_gallery(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        items: &[Media],
        selected: usize,
    ) {
        self.gifs.clear();
        if items[selected].kind != MediaKind::Video {
            self.video = None;
        }
        let texture = items[selected]
            .preview
            .as_deref()
            .and_then(|url| self.cache.get(url))
            .map(|cached| cached.texture.clone());
        self.preview = Some(Preview {
            items: items.to_vec(),
            selected,
            texture,
            source: response.rect,
            opener: response.id,
            progress: 0.0,
            last_time: ui.input(|i| i.time),
            closing: false,
            focus: true,
            slide: selected as f32,
            playback_key: self
                .video
                .as_ref()
                .filter(|_| items[selected].kind == MediaKind::Video)
                .map(|v| v.key.clone()),
        });
        ui.ctx().request_repaint();
    }
    pub fn clear(&mut self) {
        self.stop();
        for token in self.pending.values() {
            token.store(true, Ordering::Relaxed);
        }
        self.pending.clear();
        self.originals.clear();
        self.original_failures.clear();
        self.original_bytes = 0;
        self.generation += 1;
        self.cache.clear();
        self.failures.clear();
        self.clip_failures.clear();
        self.clip_cache.clear();
        self.bytes = 0;
    }
    pub(crate) fn paint(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        url: Option<&str>,
        avatar: bool,
    ) {
        if !self.viewport_visible || !ui.is_rect_visible(rect) {
            return;
        }
        let radius = if avatar { 10 } else { 8 };
        ui.painter().rect_filled(rect, radius, theme::RAISED);
        if let Some(url) = url {
            let opacity = ui.ctx().animate_bool_with_time(
                ui.scope_id().with(("image loaded", url)),
                self.cache.contains_key(url),
                ui.style().animation_time,
            );
            if let Some(cached) = self.cache.get_mut(url) {
                cached.touched = self.tick;
                let source = cached.texture.resolution_vec2();
                let mut image = egui::Image::from_texture(&cached.texture).corner_radius(radius);
                let rect = if avatar {
                    let uv = fit_image(
                        egui::Rect::from_min_size(egui::Pos2::ZERO, source),
                        rect.size(),
                    );
                    image = image.uv(egui::Rect::from_min_max(
                        (uv.min.to_vec2() / source).to_pos2(),
                        (uv.max.to_vec2() / source).to_pos2(),
                    ));
                    rect
                } else {
                    fit_image(rect, source)
                };
                let mut image_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                image_ui.set_opacity(opacity);
                image
                    .fit_to_exact_size(rect.size())
                    .paint_at(&image_ui, rect);
                return;
            }
            self.request_image(url, false);
        }
        if avatar || url.is_none() {
            return;
        }
        let text = if url.is_some_and(|u| self.failures.contains_key(u)) {
            "Image unavailable"
        } else {
            "Loading image…"
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(16.0),
            theme::DIM,
        );
    }
    pub fn avatar(&mut self, ui: &mut egui::Ui, url: Option<&str>, name: &str, size: f32) -> bool {
        ui.vertical(|ui| {
            ui.set_width(size);
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
            self.paint(ui, rect, url, true);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled(),
                    format!("Open {name}'s profile"),
                )
            });
            if response.has_focus() || response.hovered() {
                ui.painter().rect_stroke(
                    rect,
                    10,
                    egui::Stroke::new(2.0, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            let error = url.and_then(|u| self.failures.get(u)).cloned();
            let clicked = response
                .on_hover_text(
                    error
                        .as_deref()
                        .unwrap_or(&format!("Open {name}'s profile")),
                )
                .clicked();
            if error.is_some() {
                ui.spacing_mut().button_padding = egui::vec2(4.0, 4.0);
                if ui
                    .small_button("Retry")
                    .on_hover_text("Retry avatar image")
                    .clicked()
                    && let Some(url) = url
                {
                    self.failures.remove(url);
                }
            }
            clicked
        })
        .inner
    }
    pub fn profile(
        &mut self,
        ui: &mut egui::Ui,
        profile: &Profile,
    ) -> Option<crate::text_links::Action> {
        let avatar = profile.avatar.as_deref().map(profile_avatar_url);
        let action = egui::Frame::new()
            .fill(theme::SURFACE)
            .corner_radius(12)
            .inner_margin(20)
            .show(ui, |ui| {
                let width = ui.available_width();
                let (banner, response) = ui.allocate_exact_size(
                    egui::vec2(width, (width / 3.0).min(480.0)),
                    egui::Sense::click(),
                );
                ui.painter().rect_filled(banner, 10, theme::RAISED);
                let size = profile
                    .banner
                    .as_deref()
                    .and_then(|url| self.cache.get(url))
                    .map(|c| c.texture.resolution_vec2())
                    .unwrap_or(banner.size());
                self.paint(
                    ui,
                    fit_image(banner, size),
                    profile.banner.as_deref(),
                    false,
                );
                self.photo_click(ui, response, profile.banner.as_deref(), "Profile banner");
                let portrait = egui::Rect::from_min_size(
                    egui::pos2(banner.left() + 12.0, banner.bottom() - 44.0),
                    egui::vec2(88.0, 88.0),
                );
                ui.painter()
                    .rect_filled(portrait.expand(4.0), 10, theme::SURFACE);
                self.paint(ui, portrait, avatar.as_deref(), true);
                let response = ui.interact(
                    portrait,
                    ui.scope_id().with("profile portrait"),
                    egui::Sense::click(),
                );
                self.photo_click(ui, response, avatar.as_deref(), &profile.name);
                ui.add_space(52.0);
                let enabled = ui.is_enabled();
                let mut action = crate::text_links::show(ui, &profile.name, 26.0, enabled).action;
                ui.colored_label(theme::DIM, format!("@{}", profile.handle));
                ui.add_space(12.0);
                action = crate::text_links::show(ui, &profile.bio, 16.0, enabled)
                    .action
                    .or(action);
                if !profile.location.is_empty() {
                    action = crate::text_links::show(ui, &profile.location, 14.0, enabled)
                        .action
                        .or(action);
                }
                if let Some(website) = &profile.website {
                    action = crate::text_links::show(ui, website, 14.0, enabled)
                        .action
                        .or(action);
                }
                if !profile.joined.is_empty() {
                    ui.colored_label(theme::DIM, format!("Joined {}", profile.joined));
                }
                ui.label(format!(
                    "{} Following   ·   {} Followers   ·   {} Posts",
                    profile.following, profile.followers, profile.posts
                ));
                for (url, label) in [
                    (profile.banner.as_deref(), "Retry banner"),
                    (avatar.as_deref(), "Retry avatar"),
                ] {
                    if let Some(url) = url
                        && let Some(error) = self.failures.get(url).cloned()
                    {
                        ui.colored_label(theme::DIM, error);
                        if ui.button(label).clicked() {
                            self.failures.remove(url);
                        }
                    }
                }
                action
            })
            .inner;
        ui.add_space(12.0);
        action
    }
    pub fn attachments(&mut self, ui: &mut egui::Ui, post: &str, media: &[Media]) {
        if media.len() > 1 && media.iter().all(|m| m.kind == MediaKind::Photo) {
            for (row, pair) in media.chunks(2).enumerate() {
                let gap = if pair.len() == 2 { 8.0 } else { 0.0 };
                let ratio: f32 = pair.iter().map(|m| m.aspect).sum();
                let height = ((ui.available_width() - gap).max(1.) / ratio)
                    .min(if media.len() > 2 { 320. } else { 480. });
                let size = egui::vec2(height * ratio + gap, height);
                let (_, area) = ui.allocate_space(egui::vec2(ui.available_width(), height));
                let mut left = area.center().x - size.x / 2.;
                for (col, item) in pair.iter().enumerate() {
                    let index = row * 2 + col;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, area.top()),
                        egui::vec2(height * item.aspect, height),
                    );
                    left = rect.right() + gap;
                    self.paint(ui, rect, item.preview.as_deref(), false);
                    let response = ui.interact(
                        rect,
                        ui.scope_id().with((post, index)),
                        egui::Sense::click(),
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("Enlarge image: {}", item.alt),
                        )
                    });
                    if response.clicked() && self.preview.is_none() {
                        self.open_gallery(ui, &response, media, index);
                    }
                }
            }
            for item in media {
                if let Some(url) = &item.preview
                    && let Some(error) = self.failures.get(url).cloned()
                {
                    ui.label(error);
                    if ui.button("Retry image").clicked() {
                        self.failures.remove(url);
                    }
                }
            }
        } else {
            for (index, item) in media.iter().enumerate() {
                ui.push_id(index, |ui| {
                    let was_open = self.preview_open();
                    self.attachment(ui, &format!("{post}:{index}"), item);
                    if !was_open && let Some(preview) = &mut self.preview {
                        preview.items = media.to_vec();
                        preview.selected = index;
                        preview.slide = index as f32;
                    }
                });
                ui.add_space(8.0);
            }
        }
    }
    pub fn attachment(&mut self, ui: &mut egui::Ui, key: &str, media: &Media) {
        let available = ui.available_width();
        let width = available.min(480.0 * media.aspect);
        let height = if media.kind == MediaKind::Video {
            (width / media.aspect).max(68.0)
        } else {
            width / media.aspect
        };
        let (id, row) = ui.allocate_space(egui::vec2(available, height));
        let rect = egui::Rect::from_center_size(row.center(), egui::vec2(width, height));
        let response = ui.interact(rect, id, egui::Sense::click());
        let visible = self.viewport_visible && ui.is_rect_visible(rect);
        if media.kind == MediaKind::Photo {
            self.paint(ui, rect, media.preview.as_deref(), false);
        } else if visible
            && self.preview.is_none()
            && self.paint_clip(ui, key, media, rect, &response)
        {
            self.open_gallery(ui, &response, std::slice::from_ref(media), 0);
            self.enter_fullscreen();
        }
        if media.kind == MediaKind::Photo {
            self.photo_click(ui, response, media.preview.as_deref(), &media.alt);
        }
        if let Some(error) = self.clip_failures.get(key) {
            ui.colored_label(theme::DIM, error);
        }
        if media.kind == MediaKind::Photo
            && let Some(url) = &media.preview
            && let Some(error) = self.failures.get(url).cloned()
        {
            ui.label(error);
            if ui.button("Retry image").clicked() {
                self.failures.remove(url);
            }
        }
    }
    fn paint_clip(
        &mut self,
        ui: &mut egui::Ui,
        key: &str,
        media: &Media,
        rect: egui::Rect,
        response: &egui::Response,
    ) -> bool {
        let mut fullscreen_clicked = false;
        let fullscreen = self.fullscreen_restore.is_some();
        if media.kind == MediaKind::Gif
            && media.playback.is_some()
            && !self.gifs.iter().any(|gif| gif.key == key)
            && !self.clip_failures.contains_key(key)
            && self.clip_failures.len() < 2048
            && self.gifs.len() < MAX_GIFS
        {
            let player = self.players[1..]
                .iter()
                .find(|p| !self.gifs.iter().any(|g| Arc::ptr_eq(p, &g.player)))
                .unwrap()
                .clone();
            self.gifs.push(Playing::new(player, key, media));
        }
        let playing = if media.kind == MediaKind::Gif {
            self.gifs.iter_mut().find(|g| g.key == key)
        } else {
            self.video.as_mut().filter(|v| v.key == key)
        };
        let mut restart = false;
        let mut painted = false;
        ui.painter().rect_filled(rect, 8, theme::BG);
        if let Some(playing) = playing {
            playing.seen = true;
            playing.player.touch();
            if let Some(texture) = &playing.texture {
                let image_rect = fit_image(rect, texture.resolution_vec2());
                egui::Image::from_texture(texture)
                    .fit_to_exact_size(image_rect.size())
                    .corner_radius(8)
                    .paint_at(ui, image_rect);
                painted = true;
            }
        }
        if !painted {
            let source = media
                .preview
                .as_deref()
                .and_then(|url| self.cache.get(url))
                .map(|cached| cached.texture.resolution_vec2())
                .unwrap_or(egui::vec2(media.aspect, 1.0));
            self.paint(ui, fit_image(rect, source), media.preview.as_deref(), false);
        }
        let mut overlay = ui.new_child(
            egui::UiBuilder::new()
                .id_salt((key, "controls"))
                .max_rect(rect.shrink(8.0)),
        );
        overlay.set_clip_rect(ui.clip_rect().intersect(rect));
        let label = if media.kind == MediaKind::Gif {
            "GIF"
        } else {
            "Video"
        };
        if media.kind == MediaKind::Gif {
            let badge = gif_badge(rect);
            overlay.painter().rect_filled(badge, 4, theme::BG);
            overlay.painter().text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                "GIF",
                egui::FontId::proportional(12.0),
                theme::TEXT,
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    true,
                    format!("GIF — click or Space to pause/resume: {}", media.alt),
                )
            });
            if response.has_focus() {
                overlay.painter().rect_stroke(
                    rect,
                    8,
                    egui::Stroke::new(2.0, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
        }
        let playing = if media.kind == MediaKind::Gif {
            self.gifs.iter_mut().find(|g| g.key == key)
        } else {
            self.video.as_mut().filter(|v| v.key == key)
        };
        if let Some(playing) = playing {
            if playing.failed {
                restart = overlay
                    .place(
                        egui::Rect::from_center_size(rect.center(), egui::vec2(144.0, 48.0)),
                        egui::Button::new(format!("Retry {label}")),
                    )
                    .clicked();
            } else {
                if media.kind == MediaKind::Gif {
                    if response.clicked() {
                        response.request_focus();
                        playing.paused = !playing.paused;
                    }
                } else {
                    let visible = controls_visible(
                        playing,
                        &overlay,
                        rect,
                        response.has_focus() && ui.input(|i| i.pointer.hover_pos().is_none()),
                    );
                    let opacity = ui.ctx().animate_bool_with_time(
                        ui.scope_id().with((key, "bar")),
                        visible,
                        ui.style().animation_time,
                    );
                    if opacity > 0.0 {
                        overlay.set_opacity(opacity);
                        if !visible {
                            overlay.disable();
                        }
                        fullscreen_clicked =
                            playback_strip(&mut overlay, rect, playing, fullscreen);
                    }
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            ui.is_enabled(),
                            format!("Play or pause video: {}", media.alt),
                        )
                    });
                    if response.clicked() {
                        response.request_focus();
                        playing.toggle_playback();
                    }
                    overlay.set_opacity(1.0);
                    if response.has_focus()
                        && (playing.keyboard_controls
                            || ui.input(|i| i.pointer.hover_pos().is_none()))
                    {
                        overlay.painter().rect_stroke(
                            rect,
                            8,
                            egui::Stroke::new(2.0, theme::ACCENT),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                playing.player.set_paused(playing.paused);
                if playing.texture.is_none() {
                    overlay.place(
                        egui::Rect::from_min_size(
                            rect.min + egui::vec2(72.0, 8.0),
                            egui::vec2(rect.width() - 80.0, 24.0),
                        ),
                        egui::Label::new(
                            RichText::new("Loading clip…").background_color(theme::BG),
                        ),
                    );
                }
            }
        } else if media.playback.is_none() {
            overlay.place(
                rect.shrink(12.0),
                egui::Label::new(
                    RichText::new("No supported MP4 variant").background_color(theme::BG),
                ),
            );
        } else if media.kind == MediaKind::Video || self.clip_failures.contains_key(key) {
            let text = if self.clip_failures.contains_key(key) {
                format!("Retry {label}")
            } else {
                "Play video".into()
            };
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled(),
                    format!("{text}: {}", media.alt),
                )
            });
            let badge = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(40.0));
            overlay.painter().rect_filled(
                badge,
                8,
                egui::Color32::from_rgba_unmultiplied(0x3c, 0x38, 0x36, 0xcc),
            );
            overlay.painter().rect_stroke(
                badge,
                8,
                egui::Stroke::new(
                    1.0,
                    egui::Color32::from_rgba_unmultiplied(0xf1, 0xe9, 0xda, 0x1a),
                ),
                egui::StrokeKind::Inside,
            );
            paint_icon(&overlay, badge, response, Icon::Play);
            restart = response.clicked();
            if restart {
                response.request_focus();
            }
        } else {
            overlay.place(
                rect.shrink(12.0),
                egui::Label::new(
                    RichText::new("GIF autoplay limit: 2 visible loops")
                        .background_color(theme::BG),
                ),
            );
        }
        if restart && media.playback.is_some() {
            self.clip_failures.remove(key);
            self.clip_cache.retry(media.playback.as_deref().unwrap());
            if media.kind == MediaKind::Gif {
                self.gifs.retain(|g| g.key != key);
                if self.gifs.len() < MAX_GIFS {
                    let player = self.players[1..]
                        .iter()
                        .find(|p| !self.gifs.iter().any(|g| Arc::ptr_eq(p, &g.player)))
                        .unwrap()
                        .clone();
                    self.gifs.push(Playing::new(player, key, media));
                }
            } else {
                self.video = None;
                self.video = Some(Playing::new(self.players[0].clone(), key, media));
                self.video.as_mut().unwrap().last_activity = ui.input(|i| i.time);
            }
        }
        fullscreen_clicked
    }
}
impl Drop for MediaUi {
    fn drop(&mut self) {
        for token in self.pending.values() {
            token.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn idle_video(media: &MediaUi, ctx: &egui::Context) -> Playing {
        Playing {
            key: "video".into(),
            player: media.players[0].clone(),
            texture: Some(ctx.load_texture(
                "frame",
                egui::ColorImage::filled([60, 40], theme::BG),
                Default::default(),
            )),
            status: String::new(),
            paused: false,
            position: Some(12.0),
            duration: Some(60.0),
            ended: false,
            failed: false,
            seen: true,
            last_activity: 0.0,
            pointer_inside: false,
            controls_focused: false,
            keyboard_controls: false,
        }
    }
    #[test]
    fn controls_hide_after_stationary_pointer_and_wake_without_busy_retry() {
        let ctx = egui::Context::default();
        let media = cached_preview(&ctx);
        let mut playing = idle_video(&media, &ctx);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 200.0));
        for (time, events, focus, expected) in [
            (
                0.0,
                vec![egui::Event::PointerMoved(egui::pos2(40.0, 40.0))],
                false,
                true,
            ),
            (2.1, vec![], false, false),
            (
                2.2,
                vec![egui::Event::PointerMoved(egui::pos2(41.0, 40.0))],
                false,
                true,
            ),
            (4.3, vec![], false, false),
            (4.4, vec![], true, true),
            (6.5, vec![], false, false),
        ] {
            ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    assert_eq!(
                        controls_visible(&mut playing, ui, rect, focus),
                        expected,
                        "time={time}"
                    );
                },
            )
            .drop_without_applying_deltas();
        }
        for state in 0..4 {
            playing.paused = state == 0;
            playing.ended = state == 1;
            playing.failed = state == 2;
            if state == 3 {
                playing.texture = None;
            }
            ctx.run_ui(
                egui::RawInput {
                    time: Some(20.0 + state as f64),
                    ..Default::default()
                },
                |ui| {
                    assert!(controls_visible(&mut playing, ui, rect, false));
                },
            )
            .drop_without_applying_deltas();
        }
    }
    #[test]
    fn carousel_contiguous_gap_slides_reverses_and_respects_reduced_motion() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let (opener, _) = preview_frame(&ctx, &mut media, 0.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(opener));
        preview_frame(&ctx, &mut media, 0.02, vec![key(egui::Key::Enter)]);
        let preview = media.preview.as_mut().unwrap();
        preview.items = vec![preview.items[0].clone(); 3];
        preview.progress = 1.0;
        let viewport = ctx.content_rect();
        let first = preview.item_rect(viewport, 0);
        let second = preview.item_rect(viewport, 1);
        assert!((second.left() - first.right() - 12.0).abs() < 0.01);
        assert!(second.left() < viewport.right(), "adjacent portion visible");
        preview.selected = 1;
        preview.advance(0.12, 0.2);
        assert!(preview.slide > 0.0 && preview.slide < 1.0);
        let midway = preview.item_rect(viewport, 0);
        assert!(midway.left() < first.left());
        preview.selected = 0;
        assert_eq!(
            preview.item_rect(viewport, 0),
            midway,
            "reversal starts at same position"
        );
        preview.advance(0.16, 0.2);
        assert!(preview.item_rect(viewport, 0).left() > midway.left());
        assert_eq!(preview.adjacent(-1), None);
        preview.selected = 2;
        preview.advance(0.16, 0.0);
        assert_eq!(preview.slide, 2.0);
        assert_eq!(preview.item_rect(viewport, 2).center(), viewport.center());
        assert_eq!(preview.adjacent(1), None);
    }
    #[test]
    fn fullscreen_restores_previous_state_without_replacing_player() {
        for previous in [false, true] {
            let ctx = egui::Context::default();
            let mut media = cached_preview(&ctx);
            media.video = Some(idle_video(&media, &ctx));
            let player = media.video.as_ref().unwrap().player.clone();
            let clip = Media {
                kind: MediaKind::Video,
                preview: Some("sample:photo".into()),
                playback: Some("sample:clip".into()),
                alt: "Attached media".into(),
                aspect: 1.5,
            };
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .fullscreen = Some(previous);
            let output = ctx.run_ui(input, |ui| {
                let (_, response) =
                    ui.allocate_exact_size(egui::vec2(320.0, 220.0), egui::Sense::click());
                media.open_gallery(ui, &response, std::slice::from_ref(&clip), 0);
                media.enter_fullscreen();
                assert!(Arc::ptr_eq(&media.video.as_ref().unwrap().player, &player));
                assert_eq!(media.video.as_ref().unwrap().position, Some(12.0));
                assert!(media.close_preview());
                assert!(Arc::ptr_eq(&media.video.as_ref().unwrap().player, &player));
                assert!(media.fullscreen_restore.is_none());
            });
            let commands: Vec<_> = output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .filter_map(|command| match command {
                    egui::ViewportCommand::Fullscreen(value) => Some(*value),
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            assert_eq!(commands, vec![true, previous]);
            assert_eq!(
                media.clip_cache.loads(),
                0,
                "no reload on fullscreen toggle"
            );
        }
    }
    #[test]
    fn visible_cache_pressure_stops_automatic_redownloads() {
        let ctx = egui::Context::default();
        let mut media = MediaUi::new(ctx.clone(), true);
        let (jobs, queued) = mpsc::sync_channel(2);
        let (results, loaded) = mpsc::sync_channel(2);
        media.jobs = jobs;
        media.results = loaded;
        let mut requests = 0;
        for _ in 0..24 {
            media.begin(&ctx);
            for cached in media.cache.values_mut() {
                cached.touched = media.tick;
            }
            for index in 0..9 {
                media.request_image(&format!("sample:visible-{index}"), false);
            }
            while let Ok(job) = queued.try_recv() {
                requests += 1;
                results
                    .send(Loaded {
                        generation: job.generation,
                        url: job.url,
                        original: false,
                        cancelled: job.cancelled,
                        result: Ok(egui::ColorImage::filled([1024, 1024], theme::BG)),
                    })
                    .unwrap();
            }
        }
        assert_eq!(
            requests, 9,
            "visible cache pressure must not restart downloads"
        );
        assert_eq!(media.bytes, 32 << 20);
        assert_eq!(media.cache.len(), 8);
        assert_eq!(media.failures.len(), 1);
        assert!(media.pending.is_empty());
        let evicted = media.failures.keys().next().unwrap().clone();
        assert!(media.failures[&evicted].contains("cache budget"));
        media.failures.remove(&evicted);
        media.request_image(&evicted, false);
        assert_eq!(
            queued.try_recv().unwrap().url,
            evicted,
            "explicit Retry remains available"
        );
        media.pending.clear();
        for index in 0..2048 {
            media
                .failures
                .insert(format!("sample:failure-{index}"), "failed".into());
        }
        for _ in 0..8 {
            media.request_image(&evicted, false);
            media.request_image("sample:uncached", false);
        }
        assert_eq!(media.failures.len(), 2048);
        assert!(
            queued.try_recv().is_err(),
            "a full failure map also suppresses requests for unrecorded evictions"
        );
    }
    #[test]
    fn gallery_uses_actual_panorama_and_tall_texture_aspects() {
        for (selected_size, neighbor_size) in [([400, 100], [100, 400]), ([100, 400], [400, 100])] {
            let ctx = egui::Context::default();
            let mut media = cached_preview(&ctx);
            let (opener, _) = preview_frame(&ctx, &mut media, 0.0, vec![]);
            ctx.memory_mut(|memory| memory.request_focus(opener));
            preview_frame(&ctx, &mut media, 0.02, vec![key(egui::Key::Enter)]);
            let preview = media.preview.as_mut().unwrap();
            preview.items[0].aspect = 1.5;
            let mut neighbor = preview.items[0].clone();
            neighbor.preview = Some("sample:neighbor".into());
            neighbor.aspect = 1.5;
            preview.items.push(neighbor);
            media.originals.insert(
                "sample:photo".into(),
                Cached {
                    texture: ctx.load_texture(
                        "original aspect",
                        egui::ColorImage::filled(selected_size, theme::BG),
                        Default::default(),
                    ),
                    touched: 0,
                    bytes: 400 * 100 * 4,
                },
            );
            media.cache.insert(
                "sample:neighbor".into(),
                Cached {
                    texture: ctx.load_texture(
                        "neighbor aspect",
                        egui::ColorImage::filled(neighbor_size, theme::BG),
                        Default::default(),
                    ),
                    touched: 0,
                    bytes: 400 * 100 * 4,
                },
            );
            preview_frame(&ctx, &mut media, 0.3, vec![]);
            let preview = media.preview.as_ref().unwrap();
            let viewport = ctx.content_rect();
            let selected = preview.rect(viewport);
            let neighbor = preview.item_rect(viewport, 1);
            assert!(
                (selected.aspect_ratio() - selected_size[0] as f32 / selected_size[1] as f32).abs()
                    < 0.001
            );
            assert!(
                (neighbor.aspect_ratio() - neighbor_size[0] as f32 / neighbor_size[1] as f32).abs()
                    < 0.001
            );
            assert!((neighbor.left() - selected.right() - 12.0).abs() < 0.01);
            assert!(viewport.contains_rect(selected));
        }
    }
    #[test]
    fn originals_are_validated_distinct_bounded_and_cached_without_network() {
        let small = "https://pbs.twimg.com/media/fixture?format=jpg&name=small";
        let original = original_url(small);
        assert_eq!(
            original,
            "https://pbs.twimg.com/media/fixture?format=jpg&name=orig"
        );
        assert!(valid_url(&original, false));
        assert_eq!(
            original_url("https://pbs.twimg.com/media/a.jpg:large"),
            "https://pbs.twimg.com/media/a?format=jpg&name=orig"
        );
        assert_eq!(
            original_url("https://pbs.twimg.com/profile_images/1/a_400x400.jpg"),
            "https://pbs.twimg.com/profile_images/1/a.jpg"
        );
        assert_eq!(
            original_url("https://pbs.twimg.com/profile_banners/1/2/600x200"),
            "https://pbs.twimg.com/profile_banners/1/2/1500x500"
        );
        for bad in [
            "https://pbs.twimg.com.evil/media/a?name=small",
            "https://user@pbs.twimg.com/media/a",
            "http://pbs.twimg.com/media/a",
        ] {
            assert_eq!(original_url(bad), bad);
            assert!(!valid_url(bad, false));
        }
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1800, 1200)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let low = decode(encoded.get_ref().clone()).unwrap();
        let high = decode_size(encoded.into_inner(), true).unwrap();
        assert_eq!(low.resolution(), [1024, 683]);
        assert_eq!(high.resolution(), [1800, 1200]);
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        // Replace the worker queue with an inspectable sink: no CDN calls, even for valid URLs.
        let (jobs, queued) = mpsc::sync_channel(2);
        media.jobs = jobs;
        assert!(
            media.pending.is_empty(),
            "thumbnail painting never requests originals"
        );
        media.request_image(&original, true);
        let job = queued.try_recv().unwrap();
        assert!(job.original);
        assert_eq!(job.url, original);
        for _ in 0..10 {
            media.request_image(&original, true);
        }
        assert!(
            queued.try_recv().is_err(),
            "in-flight jobs are deduplicated"
        );
        media.pending.clear();
        media.originals.insert(
            original.clone(),
            Cached {
                texture: ctx.load_texture("original", high, Default::default()),
                touched: 0,
                bytes: 1800 * 1200 * 4,
            },
        );
        for _ in 0..10 {
            media.request_image(&original, true);
        }
        assert!(
            queued.try_recv().is_err(),
            "gallery revisits reuse original cache"
        );
        media
            .original_failures
            .insert("sample:missing".into(), "failed".into());
        media.request_image("sample:missing", true);
        assert!(queued.try_recv().is_err(), "errors never retry on repaint");
        media.original_failures.remove("sample:missing");
        media.request_image("sample:missing", true);
        let retry = queued.try_recv().unwrap();
        media.stop();
        assert!(retry.cancelled.load(Ordering::Relaxed));
    }
    #[test]
    fn gallery_arrows_keyboard_mixed_items_padding_and_close() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let (opener, _) = preview_frame(&ctx, &mut media, 0.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(opener));
        preview_frame(&ctx, &mut media, 0.02, vec![key(egui::Key::Enter)]);
        let photo = media.preview.as_ref().unwrap().items[0].clone();
        media.preview.as_mut().unwrap().items = vec![
            photo.clone(),
            Media {
                kind: MediaKind::Video,
                preview: photo.preview.clone(),
                playback: None,
                ..photo.clone()
            },
            Media {
                kind: MediaKind::Gif,
                preview: photo.preview.clone(),
                playback: None,
                ..photo
            },
        ];
        preview_frame(&ctx, &mut media, 0.3, vec![]);
        let rect = media.preview.as_ref().unwrap().rect(ctx.content_rect());
        assert!(ctx.content_rect().shrink(48.0).contains_rect(rect));
        let arrow = gallery_arrow(ctx.content_rect(), 1).center();
        preview_frame(&ctx, &mut media, 0.32, pointer(arrow, true));
        preview_frame(&ctx, &mut media, 0.34, pointer(arrow, false));
        assert_eq!(media.preview.as_ref().unwrap().selected, 1);
        assert!(
            !media.preview.as_ref().unwrap().closing,
            "arrow clicks are not backdrop clicks"
        );
        preview_frame(&ctx, &mut media, 0.36, vec![]);
        preview_frame(&ctx, &mut media, 0.38, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(media.preview.as_ref().unwrap().selected, 2);
        preview_frame(&ctx, &mut media, 0.40, vec![]);
        preview_frame(&ctx, &mut media, 0.42, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(media.preview.as_ref().unwrap().selected, 2);
        preview_frame(&ctx, &mut media, 0.44, vec![]);
        preview_frame(
            &ctx,
            &mut media,
            0.46,
            pointer(egui::pos2(2.0, 590.0), true),
        );
        preview_frame(
            &ctx,
            &mut media,
            0.48,
            pointer(egui::pos2(2.0, 590.0), false),
        );
        assert!(media.preview.as_ref().unwrap().closing);
        assert!(media.close_preview());
        assert!(media.video.is_none() && media.gifs.is_empty());
        preview_frame(&ctx, &mut media, 0.8, vec![]);
        assert!(!media.close_preview());
    }
    #[test]
    fn two_item_gallery_has_one_neighbor_one_arrow_and_clickable_video_surface() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let (opener, _) = preview_frame(&ctx, &mut media, 0.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(opener));
        preview_frame(&ctx, &mut media, 0.02, vec![key(egui::Key::Enter)]);
        let preview = media.preview.as_mut().unwrap();
        preview.items.push(Media {
            kind: MediaKind::Video,
            playback: Some("sample:clip".into()),
            ..preview.items[0].clone()
        });
        for (time, index, arrow, end_key) in [
            (0.4, 0, "›", egui::Key::ArrowLeft),
            (0.9, 1, "‹", egui::Key::ArrowRight),
        ] {
            if index == 1 {
                preview_frame(&ctx, &mut media, 0.5, vec![key(egui::Key::ArrowRight)]);
            }
            preview_frame(&ctx, &mut media, time, vec![]);
            let output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time + 0.02),
                    events: vec![key(end_key)],
                    ..Default::default()
                },
                |_| media.show_preview(&ctx),
            );
            let arrows: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if matches!(t.galley.text(), "‹" | "›") => {
                        Some(t.galley.text())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(arrows, [arrow]);
            let preview = media.preview.as_ref().unwrap();
            assert_eq!(preview.selected, index);
            let viewport = ctx.content_rect();
            let neighbors: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.fill == theme::RAISED && !viewport.contains(r.rect.center()) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(neighbors, [preview.item_rect(viewport, 1 - index)]);
            output.drop_without_applying_deltas();
        }
        let rect = media.preview.as_ref().unwrap().rect(ctx.content_rect());
        let pos = rect.min + egui::vec2(18.0, 18.0);
        preview_frame(&ctx, &mut media, 1.0, pointer(pos, true));
        preview_frame(&ctx, &mut media, 1.02, pointer(pos, false));
        assert!(media.video.is_some());
        assert!(!media.preview.as_ref().unwrap().closing);
        preview_frame(&ctx, &mut media, 1.04, vec![key(egui::Key::ArrowRight)]);
        assert!(media.video.is_some(), "end key must not tear down the clip");
        media.stop();
    }
    #[test]
    fn gallery_switch_cancels_obsolete_originals_and_frees_pending_slots() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let (jobs, queued) = mpsc::sync_channel(2);
        media.jobs = jobs;
        let (opener, _) = preview_frame(&ctx, &mut media, 0.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(opener));
        preview_frame(&ctx, &mut media, 0.02, vec![key(egui::Key::Enter)]);
        let first = queued.try_recv().unwrap();
        let photo = media.preview.as_ref().unwrap().items[0].clone();
        media.preview.as_mut().unwrap().items = ["sample:photo", "sample:b", "sample:c"]
            .into_iter()
            .map(|url| Media {
                preview: Some(url.into()),
                ..photo.clone()
            })
            .collect();
        preview_frame(&ctx, &mut media, 0.3, vec![key(egui::Key::ArrowRight)]);
        assert!(first.cancelled.load(Ordering::Relaxed));
        preview_frame(&ctx, &mut media, 0.32, vec![]);
        let second = queued.try_recv().unwrap();
        assert_eq!(second.url, "sample:b");
        preview_frame(&ctx, &mut media, 0.34, vec![key(egui::Key::ArrowRight)]);
        assert!(second.cancelled.load(Ordering::Relaxed));
        preview_frame(&ctx, &mut media, 0.36, vec![]);
        let third = queued.try_recv().unwrap();
        assert_eq!(third.url, "sample:c");
        assert!(!third.cancelled.load(Ordering::Relaxed));
        assert!(media.pending.len() <= 2);
        assert!(media.cache.contains_key("sample:photo"));
        media.stop();
        assert!(third.cancelled.load(Ordering::Relaxed));
    }
    #[test]
    fn header_avatar_click_previews_but_feed_avatar_navigates() {
        for header in [false, true] {
            let ctx = egui::Context::default();
            let mut media = cached_preview(&ctx);
            let mut profile = crate::sample::page(true).profile.unwrap();
            profile.avatar = Some("sample:photo".into());
            let mut clicked = false;
            for frame in 0..3 {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 600.0),
                        )),
                        events: if frame == 0 {
                            vec![]
                        } else {
                            pointer(
                                if header {
                                    egui::pos2(76.0, 180.0)
                                } else {
                                    egui::pos2(40.0, 40.0)
                                },
                                frame == 1,
                            )
                        },
                        ..Default::default()
                    },
                    |ui| {
                        if header {
                            ui.set_width(520.0);
                            media.profile(ui, &profile);
                        } else {
                            clicked |= media.avatar(ui, Some("sample:photo"), "Profile", 88.0);
                        }
                    },
                )
                .drop_without_applying_deltas();
            }
            assert_eq!(media.preview_open(), header);
            assert_eq!(clicked, !header);
        }
    }
    #[test]
    fn video_surface_focus_controls_and_audio_survive_switching_clips() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        assert_eq!(media.audio(), (true, 100.0));
        media.set_audio(false, f64::NAN);
        assert_eq!(media.audio(), (false, 0.0));
        media.set_audio(true, 37.5);
        let video = Media {
            kind: MediaKind::Video,
            preview: Some("sample:photo".into()),
            playback: Some("sample:clip".into()),
            alt: "Metadata only".into(),
            aspect: 2.0,
        };
        let frame = |media: &mut MediaUi, name: &str, events| {
            let mut rect = egui::Rect::NOTHING;
            let idle = media.video.is_none();
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(1440.0);
                    rect = egui::Rect::from_min_size(
                        ui.cursor().min + egui::vec2(240.0, 0.0),
                        egui::vec2(960.0, 480.0),
                    );
                    media.attachment(ui, name, &video);
                },
            );
            assert!(!output.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(&video.alt))
            ));
            if idle {
                assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.rect == egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(40.0)) && r.fill.a() < 255 && r.stroke.width > 0.0)));
                assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Path(p) if p.closed && p.points.len() == 3 && egui::Rect::from_points(&p.points).height() <= 16.0)));
            }
            output.drop_without_applying_deltas();
            rect
        };
        let rect = frame(&mut media, "first", vec![]);
        let click = |media: &mut MediaUi, pos| {
            for pressed in [true, false] {
                frame(media, "first", pointer(pos, pressed));
            }
        };
        click(&mut media, rect.min + egui::vec2(14.0, 14.0));
        let focus = ctx.memory(|m| m.focused()).unwrap();
        assert_eq!(media.video.as_ref().unwrap().player.audio(), (true, 37.5));
        frame(&mut media, "first", vec![key(egui::Key::Space)]);
        assert!(media.video.as_ref().unwrap().paused);
        let strip = strip_rect(rect);
        click(&mut media, strip.min + egui::vec2(50.0, 34.0));
        assert_eq!(media.audio(), (false, 37.5));
        click(&mut media, strip.min + egui::vec2(114.0, 34.0));
        let audio = media.audio();
        assert!(!audio.0 && audio.1 > 50.0);
        assert!(
            media.video.as_ref().unwrap().paused,
            "audio controls must not toggle playback"
        );
        media.stop();
        ctx.memory_mut(|m| m.request_focus(focus));
        frame(&mut media, "second", vec![key(egui::Key::Enter)]);
        assert_eq!(media.video.as_ref().unwrap().player.audio(), audio);
        for gif in &media.players[1..] {
            assert_eq!(gif.audio(), (true, 100.0));
        }
        media.stop();
    }
    #[test]
    fn gif_click_and_focused_space_pause_without_a_visible_pause_button() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let gif = Media {
            kind: MediaKind::Gif,
            preview: Some("sample:photo".into()),
            playback: Some("sample:gif".into()),
            alt: "Attached media".into(),
            aspect: 1.5,
        };
        let mut focus = None;
        for frame in 0..5 {
            let events = match frame {
                1 => pointer(egui::pos2(100.0, 80.0), true),
                2 => pointer(egui::pos2(100.0, 80.0), false),
                4 => vec![key(egui::Key::Space)],
                _ => vec![],
            };
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(320.0);
                    media.attachment(ui, "gif", &gif);
                    if frame == 2 {
                        focus = ui.memory(|m| m.focused());
                    }
                },
            );
            let text: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            assert!(text.iter().any(|text| text == "GIF"));
            assert!(
                !text
                    .iter()
                    .any(|text| text == "Pause" || text == "Play" || text == "Video")
            );
            output.drop_without_applying_deltas();
            if frame == 2 {
                assert!(media.gifs[0].paused);
                assert!(focus.is_some());
            }
            if frame == 4 {
                assert!(!media.gifs[0].paused);
            }
        }
        media.stop();
    }
    #[test]
    fn compact_strip_and_discreet_gif_geometry() {
        for width in [160.0, 202.0, 299.0, 300.0, 640.0, 860.0] {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 480.0));
            let strip = strip_rect(rect);
            assert_eq!(strip.height(), if width < 300.0 { 68.0 } else { 52.0 });
            assert!(rect.contains_rect(strip));
            let tag = gif_badge(rect);
            assert!(rect.contains_rect(tag));
            assert_eq!(tag.size(), egui::vec2(32.0, 18.0));
            assert!(tag.top() > rect.center().y);
        }
    }
    #[test]
    fn profile_avatar_upgrades_only_valid_thumbnail_filename_suffixes() {
        for suffix in ["normal", "bigger", "mini"] {
            let input =
                format!("https://pbs.twimg.com/profile_images/123/user_{suffix}.jpg?tag=_normal");
            assert_eq!(
                profile_avatar_url(&input),
                "https://pbs.twimg.com/profile_images/123/user_400x400.jpg?tag=_normal"
            );
            assert!(
                input.contains(&format!("user_{suffix}.jpg")),
                "feed URL remains unchanged"
            );
        }
        assert_eq!(
            profile_avatar_url(
                "https://pbs.twimg.com/profile_images/_normal/user%20name_normal.png"
            ),
            "https://pbs.twimg.com/profile_images/_normal/user%20name_400x400.png"
        );
        for unchanged in [
            "sample:avatar",
            "https://pbs.twimg.com/profile_images/123/original.jpg",
            "https://pbs.twimg.com/profile_images/123/user_400x400.jpg",
            "https://pbs.twimg.com/profile_images/123/user_normal_extra.jpg",
            "https://pbs.twimg.com/profile_images/123/user_normal",
            "https://pbs.twimg.com/profile_images/123/_normal.jpg",
            "https://pbs.twimg.com/profile_images/123/user_normal.",
            "https://pbs.twimg.com/profile_images/123/user%5Fnormal.jpg",
            "https://pbs.twimg.com/profile_images/123/normal.jpg?name=user_normal.jpg",
            "https://pbs.twimg.com/media/user_normal.jpg",
            "https://pbs.twimg.com/profile_images_extra/user_normal.jpg",
            "https://pbs.twimg.com/profile_images/../media/user_normal.jpg",
            "https://pbs.twimg.com/profile_images/%2e%2e/media/user_normal.jpg",
            "https://pbs.twimg.com.evil/profile_images/user_normal.jpg",
            "https://user@pbs.twimg.com/profile_images/user_normal.jpg",
            "https://pbs.twimg.com:444/profile_images/user_normal.jpg",
            "https://pbs.twimg.com/profile_images/user_normal.jpg#fragment",
            "http://pbs.twimg.com/profile_images/user_normal.jpg",
            "https://video.twimg.com/profile_images/user_normal.jpg",
        ] {
            assert_eq!(profile_avatar_url(unchanged), unchanged);
        }
    }
    fn preview_frame(
        ctx: &egui::Context,
        media: &mut MediaUi,
        time: f64,
        events: Vec<egui::Event>,
    ) -> (egui::Id, egui::Rect) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut source = (egui::Id::NULL, egui::Rect::NOTHING);
        ctx.run_ui(input, |ui| {
            ui.add_enabled_ui(!media.preview_open(), |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(120.0, 80.0), egui::Sense::click());
                source = (response.id, rect);
                media.photo_click(ui, response, Some("sample:photo"), "Test landscape");
                let _ = ui.button("Underlying button");
            });
            media.show_preview(ctx);
        })
        .drop_without_applying_deltas();
        source
    }
    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn pointer(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }
    fn cached_preview(ctx: &egui::Context) -> MediaUi {
        let mut media = MediaUi::new(ctx.clone(), true);
        media.cache.insert(
            "sample:photo".into(),
            Cached {
                texture: ctx.load_texture(
                    "test landscape",
                    egui::ColorImage::filled([60, 40], theme::BG),
                    Default::default(),
                ),
                touched: 0,
                bytes: 60 * 40 * 4,
            },
        );
        media.bytes = 60 * 40 * 4;
        media
    }
    #[test]
    fn preview_keyboard_pointer_animation_focus_and_navigation() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let (opener, _) = preview_frame(&ctx, &mut media, 0.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(opener));
        preview_frame(&ctx, &mut media, 0.02, vec![key(egui::Key::Enter)]);
        assert!(media.preview_open(), "focused photo opens with Enter");
        preview_frame(&ctx, &mut media, 0.10, vec![]);
        let progress = media.preview.as_ref().unwrap().progress;
        assert!(progress > 0.0 && progress < 1.0);
        preview_frame(&ctx, &mut media, 0.10, vec![key(egui::Key::Escape)]);
        assert!(media.preview.as_ref().unwrap().closing);
        assert_eq!(
            media.preview.as_ref().unwrap().progress,
            progress,
            "early close must reverse without jumping"
        );
        preview_frame(&ctx, &mut media, 0.12, vec![]);
        assert!(media.preview.as_ref().unwrap().progress < progress);
        preview_frame(&ctx, &mut media, 0.4, vec![]);
        assert!(!media.preview_open());
        preview_frame(&ctx, &mut media, 0.42, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(opener));
        let (_, source) = preview_frame(&ctx, &mut media, 0.44, vec![]);
        preview_frame(&ctx, &mut media, 0.46, pointer(source.center(), true));
        preview_frame(&ctx, &mut media, 0.48, pointer(source.center(), false));
        assert!(media.preview_open());
        preview_frame(&ctx, &mut media, 0.8, vec![]);
        let preview = media.preview.as_ref().unwrap();
        let rect = preview.rect(ctx.content_rect());
        assert!((rect.aspect_ratio() - 1.5).abs() < 0.001);
        assert!(ctx.content_rect().contains_rect(rect));
        let modal_focus = ctx.memory(|m| m.focused());
        for n in 0..3 {
            preview_frame(
                &ctx,
                &mut media,
                0.82 + n as f64 * 0.02,
                vec![key(egui::Key::Tab)],
            );
            assert_ne!(ctx.memory(|m| m.focused()), Some(opener));
        }
        assert!(modal_focus.is_some());
        preview_frame(&ctx, &mut media, 0.9, pointer(rect.center(), true));
        preview_frame(&ctx, &mut media, 0.92, pointer(rect.center(), false));
        assert!(
            media.preview.as_ref().unwrap().closing,
            "clicking the image closes without a Close button"
        );
        preview_frame(
            &ctx,
            &mut media,
            0.94,
            pointer(egui::pos2(2.0, 590.0), true),
        );
        preview_frame(
            &ctx,
            &mut media,
            0.96,
            pointer(egui::pos2(2.0, 590.0), false),
        );
        assert!(
            media.preview.as_ref().unwrap().closing,
            "outside click closes"
        );
        preview_frame(&ctx, &mut media, 1.2, vec![]);
        preview_frame(&ctx, &mut media, 1.22, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(opener));
        preview_frame(&ctx, &mut media, 1.24, vec![key(egui::Key::Enter)]);
        preview_frame(&ctx, &mut media, 1.5, vec![]);
        let rect = media.preview.as_ref().unwrap().rect(ctx.content_rect());
        let close = egui::pos2(rect.right() - 48.0, rect.top() + 22.0);
        preview_frame(&ctx, &mut media, 1.52, pointer(close, true));
        preview_frame(&ctx, &mut media, 1.54, pointer(close, false));
        assert!(media.preview.as_ref().unwrap().closing);
        media.stop();
        assert!(!media.preview_open());
        assert!(media.restore_focus.is_none());
        assert!(
            media.pending.is_empty(),
            "preview reuses texture without fetching"
        );
        media.clear();
        assert!(media.cache.is_empty());
    }
    #[test]
    fn wide_header_and_grid_fit_without_visual_descriptions() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let profile = crate::sample::page(true).profile.unwrap();
        let photo = Media {
            kind: MediaKind::Photo,
            preview: None,
            playback: None,
            alt: "Metadata only".into(),
            aspect: 1.5,
        };
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(2200.0, 1800.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(2000.0);
                media.profile(ui, &profile);
                media.attachments(ui, "grid", &[photo.clone(), photo.clone()]);
                media.attachment(ui, "single", &photo);
                assert!(ui.min_rect().width() <= 2000.0);
            },
        );
        let mut cells = 0;
        let mut banner = false;
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Text(t) => assert!(!matches!(
                    t.galley.text(),
                    "Metadata only" | "No image" | "Profile banner"
                )),
                egui::Shape::Rect(r) if r.fill == theme::RAISED => {
                    if r.rect.size() == egui::vec2(720.0, 480.0) {
                        cells += 1;
                    }
                    banner |= r.rect.size() == egui::vec2(1960.0, 480.0);
                }
                _ => {}
            }
        }
        output.drop_without_applying_deltas();
        assert!(banner);
        assert_eq!(cells, 3);
    }
    #[test]
    fn wide_grid_preserves_full_texture_and_centers_square_cells() {
        let ctx = egui::Context::default();
        let mut media = cached_preview(&ctx);
        let mut photo = crate::sample::page(false).posts[1].media[0].clone();
        photo.aspect = 1.;
        let mut center = 0.;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1500., 900.),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(1360.);
                center = ui.cursor().min.x + 680.;
                media.attachments(ui, "square", &vec![photo.clone(); 4]);
            },
        );
        let images: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) => r.brush.as_ref().map(|b| (r.rect, b.uv)),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        assert_eq!(images.len(), 4);
        for (rect, uv) in &images {
            assert_eq!(
                *uv,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.))
            );
            assert!((rect.aspect_ratio() - 1.5).abs() < 0.01);
        }
        assert!(((images[0].0.right() + images[1].0.left()) / 2. - center).abs() < 1.);
    }
    #[test]
    fn single_and_every_grid_photo_are_clickable() {
        for count in 1..=4 {
            for index in 0..count {
                let ctx = egui::Context::default();
                let mut media = cached_preview(&ctx);
                let photos = vec![
                    Media {
                        kind: MediaKind::Photo,
                        preview: Some("sample:photo".into()),
                        playback: None,
                        alt: "Attached media".into(),
                        aspect: 1.5
                    };
                    count
                ];
                let mut origin = egui::Pos2::ZERO;
                for frame in 0..3 {
                    let position = origin
                        + if count == 1 {
                            egui::vec2(60.0, 60.0)
                        } else {
                            egui::vec2(
                                if count == 3 && index == 2 {
                                    320.
                                } else {
                                    (index % 2) as f32 * 324.0 + 60.0
                                },
                                (index / 2) as f32 * (316.0 / 1.5 + 8.) + 60.0,
                            )
                        };
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 600.0),
                        )),
                        time: Some(frame as f64 * 0.02),
                        events: if frame == 0 {
                            vec![]
                        } else {
                            pointer(position, frame == 1)
                        },
                        ..Default::default()
                    };
                    ctx.run_ui(input, |ui| {
                        ui.set_width(640.0);
                        origin = ui.cursor().min;
                        media.attachments(ui, "post", &photos);
                        media.show_preview(&ctx);
                    })
                    .drop_without_applying_deltas();
                }
                assert!(media.preview_open(), "photo {index} of {count} must open");
                assert_eq!(media.preview.as_ref().unwrap().selected, index);
                assert_eq!(media.preview.as_ref().unwrap().items.len(), count);
                assert!(media.pending.keys().all(|(original, _)| *original));
                media.stop();
                if count > 1 {
                    for frame in 0..3 {
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(800.0, 600.0),
                            )),
                            time: Some(0.1 + frame as f64 * 0.02),
                            events: if frame == 2 {
                                vec![key(egui::Key::Space)]
                            } else {
                                vec![]
                            },
                            ..Default::default()
                        };
                        ctx.run_ui(input, |ui| {
                            ui.set_width(640.0);
                            if frame == 1 {
                                ui.ctx().memory_mut(|m| {
                                    m.request_focus(ui.scope_id().with(("post", index)))
                                });
                            }
                            media.attachments(ui, "post", &photos);
                            media.show_preview(&ctx);
                        })
                        .drop_without_applying_deltas();
                    }
                    assert!(
                        media.preview_open(),
                        "grid photo {index} of {count} must open with Space"
                    );
                }
                media.clear();
            }
        }
    }
    #[test]
    fn narrow_video_controls_and_letterboxing_stay_inside_clip() {
        for width in [160.0, 202.0, 237.0, 300.0, 640.0, 860.0] {
            for aspect in [3.0, 9.0 / 16.0] {
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let mut media = cached_preview(&ctx);
                let clip = Media {
                    kind: MediaKind::Video,
                    preview: Some("sample:photo".into()),
                    playback: Some("sample:clip".into()),
                    alt: "Attached media".into(),
                    aspect,
                };
                media.video = Some(Playing {
                    key: "narrow".into(),
                    player: media.players[0].clone(),
                    texture: Some(ctx.load_texture(
                        "local frame",
                        egui::ColorImage::filled([300, 100], theme::BG),
                        Default::default(),
                    )),
                    status: String::new(),
                    paused: false,
                    position: Some(36001.0),
                    duration: Some(72002.0),
                    ended: false,
                    failed: false,
                    seen: true,
                    last_activity: 0.0,
                    pointer_inside: false,
                    controls_focused: false,
                    keyboard_controls: false,
                });
                for state in 0..4 {
                    let playing = media.video.as_mut().unwrap();
                    playing.paused = state == 1;
                    playing.ended = state == 2;
                    if state == 3 {
                        playing.duration = None;
                        playing.texture = None;
                    }
                    ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(700.0, 800.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            ui.set_width(width);
                            let mut narrow = ui.new_child(egui::UiBuilder::new().max_rect(
                                egui::Rect::from_min_size(
                                    ui.cursor().min,
                                    egui::vec2(width, 700.0),
                                ),
                            ));
                            media.attachment(&mut narrow, "narrow", &clip);
                            assert!(
                                narrow.min_rect().width() <= width + 0.1,
                                "overlay widened its parent"
                            );
                        },
                    )
                    .drop_without_applying_deltas();
                }
                assert!(
                    media.pending.is_empty(),
                    "cached thumbnail requires no fetch"
                );
                let frame = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 196.0));
                let image = fit_image(frame, egui::vec2(aspect, 1.0));
                assert!(frame.contains_rect(image));
                assert!((image.aspect_ratio() - aspect).abs() < 0.001);
            }
        }
    }
    #[test]
    fn time_labels_and_preview_fit_are_safe() {
        assert_eq!(time_label(None), "--:--");
        assert_eq!(time_label(Some(f64::NAN)), "--:--");
        assert_eq!(time_label(Some(-1.0)), "--:--");
        assert_eq!(time_label(Some(65.9)), "1:05");
        assert_eq!(time_label(Some(3661.0)), "1:01:01");
        let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        for size in [egui::vec2(60.0, 40.0), egui::vec2(40.0, 90.0)] {
            let rect = fit_image(bounds, size);
            assert!(bounds.contains_rect(rect));
            assert!((rect.aspect_ratio() - size.x / size.y).abs() < 0.001);
        }
    }
    #[test]
    fn visible_gifs_autoplay_pause_stop_cache_and_fail_without_retry() {
        let ctx = egui::Context::default();
        let mut media_ui = MediaUi::new(ctx.clone(), true);
        let media = Media {
            kind: MediaKind::Gif,
            preview: None,
            playback: Some("sample:gif".into()),
            alt: "Attached media".into(),
            aspect: 16.0 / 9.0,
        };
        fn frame(
            ctx: &egui::Context,
            media_ui: &mut MediaUi,
            media: &Media,
            keys: &[&str],
            offscreen: bool,
            minimized: bool,
        ) {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 900.0),
                )),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(minimized);
            let output = ctx.run_ui(input, |ui| {
                media_ui.begin(ctx);
                if offscreen {
                    ui.add_space(1000.0);
                }
                ui.set_width(240.0);
                for key in keys {
                    ui.push_id(key, |ui| media_ui.attachment(ui, key, media));
                }
                media_ui.end(ctx);
            });
            output.drop_without_applying_deltas();
        }
        frame(&ctx, &mut media_ui, &media, &["first"], true, false);
        assert!(media_ui.gifs.is_empty());
        frame(
            &ctx,
            &mut media_ui,
            &media,
            &["first", "second", "third"],
            false,
            false,
        );
        assert_eq!(media_ui.gifs.len(), 2);
        assert!(media_ui.video.is_none());
        assert!(!Arc::ptr_eq(
            &media_ui.gifs[0].player,
            &media_ui.gifs[1].player
        ));
        media_ui.gifs[0].paused = true;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !media_ui.clip_cache.has("sample:gif") && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(media_ui.clip_cache.has("sample:gif"));
        frame(
            &ctx,
            &mut media_ui,
            &media,
            &["first", "second"],
            false,
            false,
        );
        assert!(
            media_ui.gifs[0].paused,
            "autoplay must not reset user pause"
        );
        let loads = media_ui.clip_cache.loads();
        frame(
            &ctx,
            &mut media_ui,
            &media,
            &["first", "second"],
            true,
            false,
        );
        assert!(media_ui.gifs.is_empty(), "offscreen clips must stop");
        frame(&ctx, &mut media_ui, &media, &["first"], false, false);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            media_ui.clip_cache.loads(),
            loads,
            "scroll back must reuse cached clip"
        );
        frame(&ctx, &mut media_ui, &media, &["first"], false, true);
        assert!(
            media_ui.gifs.is_empty(),
            "minimized viewport must stop playback"
        );
        let bad = Media {
            playback: Some("sample:missing".into()),
            ..media.clone()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !media_ui.clip_failures.contains_key("bad") && std::time::Instant::now() < deadline {
            frame(&ctx, &mut media_ui, &bad, &["bad"], false, false);
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(
            media_ui.clip_failures.contains_key("bad"),
            "failed GIF must surface its error"
        );
        let loads = media_ui.clip_cache.loads();
        frame(&ctx, &mut media_ui, &bad, &["bad"], true, false);
        frame(&ctx, &mut media_ui, &bad, &["bad"], false, false);
        assert!(media_ui.gifs.is_empty());
        assert_eq!(
            media_ui.clip_cache.loads(),
            loads,
            "failed autoplay must not retry"
        );
        let video = Media {
            kind: MediaKind::Video,
            ..media
        };
        frame(&ctx, &mut media_ui, &video, &["video"], false, false);
        assert!(
            media_ui.video.is_none(),
            "video requires explicit activation"
        );
        media_ui.stop();
    }
    #[test]
    fn media_boundaries_are_offline_and_exact() {
        assert!(valid_url(
            "https://pbs.twimg.com/media/a.jpg?name=small",
            false
        ));
        assert!(valid_url("https://video.twimg.com/a.mp4", true));
        for url in [
            "http://pbs.twimg.com/a",
            "https://pbs.twimg.com.evil/a",
            "https://pbs.twimg.com@evil/a",
            "https://user@pbs.twimg.com/a",
            "https://pbs.twimg.com:444/a",
            "https://pbs.twimg.com/a#frag",
            "https://pbs.twimg.com\\@evil/a",
            "https://127.0.0.1/a",
            "file:///etc/passwd",
            "https://video.twimg.com/a",
        ] {
            assert!(!valid_url(url, false), "{url}");
        }
        assert!(fetch("https://pbs.twimg.com/a", false, true).is_err());
        assert!(fetch("https://evil.invalid/a", false, false).is_err());
        assert!(clip_file(b"#EXTM3U\nhttps://evil.invalid/").is_err());
        assert!(decode(vec![0; 32]).is_err());
        assert!(decode(fetch("sample:avatar", false, true).unwrap()).is_ok());
        assert!(fetch_cancellable("sample:clip", true, true, || true).is_err());

        // Only this private localhost server is contacted, never an X/CDN endpoint.
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        fn response(status: &str, body: Vec<u8>) -> (String, std::thread::JoinHandle<String>) {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/fixture", server.local_addr().unwrap());
            let status = status.to_string();
            let worker = std::thread::spawn(move || {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 8192);
                }
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes());
                let _ = socket.write_all(&body);
                String::from_utf8(request).unwrap().to_ascii_lowercase()
            });
            (url, worker)
        }
        let (url, server) = response("200 OK", b"local image bytes".to_vec());
        assert_eq!(
            download(&url, false, || false).unwrap(),
            b"local image bytes"
        );
        let request = server.join().unwrap();
        for forbidden in ["cookie:", "authorization:", "x-csrf", "referer:"] {
            assert!(!request.contains(forbidden));
        }
        let (url, server) = response("302 Found\r\nLocation: http://127.0.0.1:1/never", vec![]);
        assert!(
            download(&url, false, || false)
                .unwrap_err()
                .contains("redirects")
        );
        server.join().unwrap();
        let (url, server) = response("200 OK", vec![0; (8 << 20) + 1]);
        assert!(
            download(&url, false, || false)
                .unwrap_err()
                .contains("size limit")
        );
        server.join().unwrap();
    }
}
