//! Small libmpv software-render bridge. Every native call stays on one worker thread.
use eframe::egui;
use std::{
    collections::HashMap,
    ffi::{CString, c_char, c_int, c_void},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
struct EventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}
#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    playlist_id: i64,
    insert_id: i64,
    insert_count: c_int,
}
#[link(name = "mpv")]
unsafe extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_initialize(mpv: *mut c_void) -> c_int;
    fn mpv_set_option_string(mpv: *mut c_void, name: *const c_char, value: *const c_char) -> c_int;
    fn mpv_set_property_async(
        mpv: *mut c_void,
        userdata: u64,
        name: *const c_char,
        format: c_int,
        value: *mut c_void,
    ) -> c_int;
    fn mpv_observe_property(
        mpv: *mut c_void,
        userdata: u64,
        name: *const c_char,
        format: c_int,
    ) -> c_int;
    fn mpv_command_async(mpv: *mut c_void, userdata: u64, args: *const *const c_char) -> c_int;
    fn mpv_wait_event(mpv: *mut c_void, timeout: f64) -> *const Event;
    fn mpv_terminate_destroy(mpv: *mut c_void);
    fn mpv_render_context_create(
        ctx: *mut *mut c_void,
        mpv: *mut c_void,
        params: *mut Param,
    ) -> c_int;
    fn mpv_render_context_update(ctx: *mut c_void) -> u64;
    fn mpv_render_context_render(ctx: *mut c_void, params: *mut Param) -> c_int;
    fn mpv_render_context_free(ctx: *mut c_void);
}
struct Native {
    mpv: *mut c_void,
    render: *mut c_void,
    pixels: Vec<u32>,
    size: [usize; 2],
    position: Option<f64>,
    duration: Option<f64>,
    ended: bool,
}

pub(crate) fn duration(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}
pub(crate) fn seek_position(value: f64, length: Option<f64>) -> Option<f64> {
    let length = length.and_then(duration)?;
    value.is_finite().then(|| value.clamp(0.0, length))
}
fn volume(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}
impl Native {
    fn new(
        path: &str,
        looping: bool,
        aspect: f32,
        (muted, level): (bool, f64),
    ) -> Result<Self, String> {
        // SAFETY: handles are checked, owned here and destroyed render-before-core on this thread.
        unsafe {
            let aspect = if aspect.is_finite() {
                aspect.clamp(0.5, 3.0)
            } else {
                16.0 / 9.0
            };
            let width = 640.0f32.min(360.0 * aspect);
            let size = [width as usize, (width / aspect) as usize];
            let mut player = Self {
                mpv: mpv_create(),
                render: ptr::null_mut(),
                pixels: vec![0; size[0] * size[1]],
                size,
                position: None,
                duration: None,
                ended: false,
            };
            if player.mpv.is_null() {
                return Err("libmpv initialization failed".into());
            }
            for (key, value) in [
                ("config", "no"),
                ("load-scripts", "no"),
                ("ytdl", "no"),
                ("terminal", "no"),
                ("vo", "libmpv"),
                ("hwdec", "no"),
                ("vd-lavc-threads", "2"),
                ("vd-lavc-o", "max_pixels=2073600"),
                ("demuxer-max-bytes", "8388608"),
                ("demuxer-max-back-bytes", "0"),
                ("cache", "no"),
                ("autoload-files", "no"),
                ("audio-file-auto", "no"),
                ("sub-auto", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("access-references", "no"),
                ("demuxer-lavf-o", "protocol_whitelist=file"),
                ("mute", if muted { "yes" } else { "no" }),
                ("volume", level.to_string().as_str()),
                ("volume-max", "100"),
                ("keep-open", "yes"),
                // Preserve the user's pause intent when seeking back from EOF.
                ("keep-open-pause", "no"),
                ("loop-file", if looping { "inf" } else { "no" }),
            ] {
                let key = CString::new(key).unwrap();
                let value = CString::new(value).unwrap();
                if mpv_set_option_string(player.mpv, key.as_ptr(), value.as_ptr()) < 0 {
                    return Err(format!(
                        "Installed libmpv does not support required option {}",
                        key.to_string_lossy()
                    ));
                }
            }
            if mpv_initialize(player.mpv) < 0 {
                return Err("libmpv initialization failed".into());
            }
            let mut params = [
                Param {
                    kind: 1,
                    data: c"sw".as_ptr().cast_mut().cast(),
                },
                Param {
                    kind: 0,
                    data: ptr::null_mut(),
                },
            ];
            if mpv_render_context_create(&mut player.render, player.mpv, params.as_mut_ptr()) < 0 {
                return Err("libmpv software renderer unavailable".into());
            }
            for (id, name, format) in [
                (1, c"time-pos", 5),
                (2, c"duration", 5),
                (3, c"eof-reached", 3),
            ] {
                if mpv_observe_property(player.mpv, id, name.as_ptr(), format) < 0 {
                    return Err("Could not observe playback timing".into());
                }
            }
            let path = CString::new(path).map_err(|_| "Invalid local clip path")?;
            let args = [c"loadfile".as_ptr(), path.as_ptr(), ptr::null()];
            if mpv_command_async(player.mpv, 0, args.as_ptr()) < 0 {
                return Err("Could not open local clip".into());
            }
            Ok(player)
        }
    }
    fn controls(&mut self, paused: bool, muted: bool, level: f64) -> Result<(), String> {
        for (name, flag) in [(c"pause", paused), (c"mute", muted)] {
            let mut value = c_int::from(flag);
            // Async core calls are required on the libmpv render thread; the value is copied.
            if unsafe {
                mpv_set_property_async(
                    self.mpv,
                    0,
                    name.as_ptr(),
                    3,
                    (&mut value as *mut c_int).cast(),
                )
            } < 0
            {
                return Err("Could not update playback controls".into());
            }
        }
        let mut level = volume(level);
        if unsafe {
            mpv_set_property_async(
                self.mpv,
                0,
                c"volume".as_ptr(),
                5,
                (&mut level as *mut f64).cast(),
            )
        } < 0
        {
            return Err("Could not update volume".into());
        }
        Ok(())
    }
    fn seek(&mut self, position: f64) -> Result<(), String> {
        let Some(position) = seek_position(position, self.duration) else {
            return Ok(());
        };
        let position = CString::new(position.to_string()).unwrap();
        let args = [
            c"seek".as_ptr(),
            position.as_ptr(),
            c"absolute+exact".as_ptr(),
            ptr::null(),
        ];
        if unsafe { mpv_command_async(self.mpv, 0, args.as_ptr()) } < 0 {
            return Err("Could not seek clip".into());
        }
        Ok(())
    }
    fn frame(&mut self) -> Result<Option<egui::ColorImage>, String> {
        unsafe {
            loop {
                let event = &*mpv_wait_event(self.mpv, 0.0);
                if event.id == 0 {
                    break;
                }
                if event.error < 0 {
                    return Err("Playback command failed".into());
                }
                if event.id == 7 && !event.data.is_null() {
                    let end = &*event.data.cast::<EndFile>();
                    if end.error < 0 {
                        return Err("Clip decoding failed or format is unsupported".into());
                    }
                    self.ended = true;
                }
                if event.id == 22 && !event.data.is_null() {
                    let property = &*event.data.cast::<EventProperty>();
                    // Unavailable properties have format NONE and an invalid data pointer.
                    let number = if property.format == 5 && !property.data.is_null() {
                        Some(*property.data.cast::<f64>()).filter(|v| v.is_finite() && *v >= 0.0)
                    } else {
                        None
                    };
                    match event.userdata {
                        1 => self.position = number,
                        2 => self.duration = number.and_then(duration),
                        3 => {
                            self.ended = property.format == 3
                                && !property.data.is_null()
                                && *property.data.cast::<c_int>() != 0
                        }
                        _ => {}
                    }
                }
            }
            if mpv_render_context_update(self.render) & 1 == 0 {
                return Ok(None);
            }
            let mut size = [self.size[0] as i32, self.size[1] as i32];
            let mut stride = self.size[0] * 4;
            let mut block = 0i32;
            let mut params = [
                Param {
                    kind: 17,
                    data: size.as_mut_ptr().cast(),
                },
                Param {
                    kind: 18,
                    data: c"rgb0".as_ptr().cast_mut().cast(),
                },
                Param {
                    kind: 19,
                    data: (&mut stride as *mut usize).cast(),
                },
                Param {
                    kind: 20,
                    data: self.pixels.as_mut_ptr().cast(),
                },
                Param {
                    kind: 12,
                    data: (&mut block as *mut i32).cast(),
                },
                Param {
                    kind: 0,
                    data: ptr::null_mut(),
                },
            ];
            if mpv_render_context_render(self.render, params.as_mut_ptr()) < 0 {
                return Err("Video rendering failed".into());
            }
            // u32 storage supplies the alignment required by libmpv's rgb0 surface.
            let bytes = std::slice::from_raw_parts_mut(
                self.pixels.as_mut_ptr().cast::<u8>(),
                self.pixels.len() * 4,
            );
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            Ok(Some(egui::ColorImage::from_rgba_unmultiplied(
                self.size, bytes,
            )))
        }
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        unsafe {
            if !self.render.is_null() {
                mpv_render_context_free(self.render);
            }
            if !self.mpv.is_null() {
                mpv_terminate_destroy(self.mpv);
            }
        }
    }
}
#[derive(Default)]
pub struct Snapshot {
    pub frame: Option<egui::ColorImage>,
    pub status: String,
    pub ended: bool,
    pub failed: bool,
    pub frames: u64,
    pub position: Option<f64>,
    pub duration: Option<f64>,
}
struct CachedClip {
    file: Arc<std::fs::File>,
    bytes: usize,
    touched: u64,
}
#[derive(Default)]
pub struct ClipCache {
    files: Mutex<HashMap<String, CachedClip>>,
    tick: AtomicU64,
    failures: Mutex<HashMap<String, String>>,
    #[cfg(test)]
    downloads: AtomicU64,
}
impl ClipCache {
    fn get(
        &self,
        url: &str,
        offline: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Arc<std::fs::File>, String> {
        if let Some(error) = self.failures.lock().unwrap().get(url).cloned() {
            return Err(error);
        }
        let tick = self.tick.fetch_add(1, Ordering::Relaxed);
        {
            let mut files = self.files.lock().unwrap();
            if let Some(clip) = files.get_mut(url) {
                clip.touched = tick;
                return Ok(clip.file.clone());
            }
        }
        #[cfg(test)]
        self.downloads.fetch_add(1, Ordering::Relaxed);
        let fetched =
            crate::media::fetch_cancellable(url, true, offline, &cancelled).and_then(|bytes| {
                crate::media::clip_file(&bytes).map(|file| (bytes.len(), Arc::new(file)))
            });
        let (bytes, file) = match fetched {
            Ok(clip) => clip,
            Err(error) => {
                if !cancelled() {
                    self.failed(url, &error);
                }
                return Err(error);
            }
        };
        if cancelled() {
            return Err("Media cancelled".into());
        }
        let mut files = self.files.lock().unwrap();
        if cancelled() {
            return Err("Media cancelled".into());
        }
        while files.len() >= 8 || files.values().map(|v| v.bytes).sum::<usize>() + bytes > 128 << 20
        {
            let Some(oldest) = files
                .iter()
                .min_by_key(|(_, v)| v.touched)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            files.remove(&oldest);
        }
        files.insert(
            url.into(),
            CachedClip {
                file: file.clone(),
                bytes,
                touched: tick,
            },
        );
        Ok(file)
    }
    pub fn retry(&self, url: &str) {
        self.failures.lock().unwrap().remove(url);
    }
    fn failed(&self, url: &str, error: &str) {
        let mut failures = self.failures.lock().unwrap();
        if failures.len() < 2048 {
            failures.insert(url.into(), error.into());
        }
    }
    pub fn clear(&self) {
        self.files.lock().unwrap().clear();
        self.failures.lock().unwrap().clear();
    }
    #[cfg(test)]
    pub fn loads(&self) -> u64 {
        self.downloads.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    pub fn has(&self, url: &str) -> bool {
        self.files.lock().unwrap().contains_key(url)
    }
}
struct Request {
    generation: u64,
    url: String,
    looping: bool,
    aspect: f32,
}
struct Shared {
    generation: AtomicU64,
    shutdown: AtomicBool,
    paused: AtomicBool,
    audio: Mutex<(bool, f64)>,
    seek: Mutex<Option<(u64, f64)>>,
    started: std::time::Instant,
    visible_until: AtomicU64,
    request: Mutex<Option<Request>>,
    snapshot: Mutex<Snapshot>,
}
pub struct Player {
    shared: Arc<Shared>,
    wake: mpsc::SyncSender<()>,
}
impl Player {
    pub fn new(ctx: egui::Context, offline: bool, cache: Arc<ClipCache>) -> Self {
        let shared = Arc::new(Shared {
            generation: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            audio: Mutex::new((true, 100.0)),
            seek: Mutex::new(None),
            started: std::time::Instant::now(),
            visible_until: AtomicU64::new(u64::MAX),
            request: Mutex::new(None),
            snapshot: Mutex::new(Snapshot::default()),
        });
        let (wake, rx) = mpsc::sync_channel(1);
        let state = shared.clone();
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                if state.shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let Some(request) = state.request.lock().unwrap().take() else {
                    continue;
                };
                let generation = request.generation;
                let current = || {
                    state.generation.load(Ordering::Relaxed) == generation
                        && !state.shutdown.load(Ordering::Relaxed)
                };
                let result = (|| {
                    let file = cache.get(&request.url, offline, || !current())?;
                    if !current() {
                        return Ok(());
                    }
                    use std::os::fd::AsRawFd;
                    let audio = *state.audio.lock().unwrap();
                    let mut native = Native::new(
                        &format!("/proc/self/fd/{}", file.as_raw_fd()),
                        request.looping,
                        request.aspect,
                        audio,
                    )?;
                    let mut controls = None;
                    while current() {
                        // Missing UI frames while hidden/minimized suspend decode even on compositors without occlusion events.
                        let hidden = state.started.elapsed().as_millis() as u64
                            > state.visible_until.load(Ordering::Relaxed);
                        let (muted, level) = *state.audio.lock().unwrap();
                        let next = (hidden || state.paused.load(Ordering::Relaxed), muted, level);
                        if controls != Some(next) {
                            native.controls(next.0, next.1, next.2)?;
                            controls = Some(next);
                        }
                        if let Some((seek_generation, position)) = state.seek.lock().unwrap().take()
                            && seek_generation == generation
                            && current()
                        {
                            native.seek(position)?;
                        }
                        let frame = native.frame()?;
                        let ended = native.ended;
                        if !current() {
                            break;
                        }
                        {
                            let mut snapshot = state.snapshot.lock().unwrap();
                            if !current() {
                                break;
                            }
                            let position = native
                                .position
                                .map(|p| seek_position(p, native.duration).unwrap_or(p));
                            let changed = frame.is_some()
                                || snapshot.ended != ended
                                || snapshot.position != position
                                || snapshot.duration != native.duration;
                            if let Some(frame) = frame {
                                snapshot.frame = Some(frame);
                                snapshot.frames += 1;
                            }
                            snapshot.status = if ended {
                                "Finished · Seek or replay"
                            } else {
                                "Playing locally"
                            }
                            .into();
                            snapshot.ended = ended;
                            snapshot.position = position;
                            snapshot.duration = native.duration;
                            if changed {
                                ctx.request_repaint();
                            }
                        }
                        std::thread::sleep(Duration::from_millis(33));
                    }
                    Ok::<(), String>(())
                })();
                if let Err(error) = result
                    && current()
                {
                    let mut snapshot = state.snapshot.lock().unwrap();
                    if current() {
                        cache.failed(&request.url, &error);
                        snapshot.status = error;
                        snapshot.ended = true;
                        snapshot.failed = true;
                        ctx.request_repaint();
                    }
                }
            }
        });
        Self { shared, wake }
    }
    pub fn play(&self, url: &str, looping: bool, aspect: f32) {
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.shared.paused.store(false, Ordering::Relaxed);
        *self.shared.seek.lock().unwrap() = None;
        *self.shared.snapshot.lock().unwrap() = Snapshot {
            status: "Loading clip (maximum 64 MiB)…".into(),
            ..Default::default()
        };
        *self.shared.request.lock().unwrap() = Some(Request {
            generation,
            url: url.into(),
            looping,
            aspect,
        });
        let _ = self.wake.try_send(());
    }
    pub fn stop(&self) {
        self.shared.generation.fetch_add(1, Ordering::Relaxed);
        *self.shared.request.lock().unwrap() = None;
        *self.shared.seek.lock().unwrap() = None;
        *self.shared.snapshot.lock().unwrap() = Snapshot::default();
        let _ = self.wake.try_send(());
    }
    pub fn touch(&self) {
        self.shared.visible_until.store(
            self.shared.started.elapsed().as_millis() as u64 + 1000,
            Ordering::Relaxed,
        );
    }
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }
    pub fn audio(&self) -> (bool, f64) {
        *self.shared.audio.lock().unwrap()
    }
    pub fn set_audio(&self, muted: bool, level: f64) {
        *self.shared.audio.lock().unwrap() = (muted, volume(level));
    }
    pub fn seek(&self, position: f64) {
        let generation = self.shared.generation.load(Ordering::Relaxed);
        let length = self.shared.snapshot.lock().unwrap().duration;
        if let Some(position) = seek_position(position, length) {
            // Coalesce slider drags instead of growing a command queue.
            *self.shared.seek.lock().unwrap() = Some((generation, position));
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        let mut snapshot = self.shared.snapshot.lock().unwrap();
        Snapshot {
            frame: snapshot.frame.take(),
            status: snapshot.status.clone(),
            ended: snapshot.ended,
            failed: snapshot.failed,
            frames: snapshot.frames,
            position: snapshot.position,
            duration: snapshot.duration,
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Relaxed);
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timing_seek_and_volume_are_bounded() {
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0] {
            assert_eq!(duration(invalid), None);
        }
        assert_eq!(seek_position(4.0, None), None);
        assert_eq!(seek_position(f64::NAN, Some(10.0)), None);
        assert_eq!(seek_position(-2.0, Some(10.0)), Some(0.0));
        assert_eq!(seek_position(20.0, Some(10.0)), Some(10.0));
        assert_eq!(seek_position(2.5, Some(10.0)), Some(2.5));
        for (input, expected) in [
            (f64::NAN, 0.0),
            (f64::INFINITY, 0.0),
            (-1.0, 0.0),
            (140.0, 100.0),
            (42.5, 42.5),
        ] {
            assert_eq!(volume(input), expected);
        }
    }
    #[test]
    fn local_video_observes_seek_pause_eof_and_resume() {
        let player = Player::new(
            egui::Context::default(),
            true,
            Arc::new(ClipCache::default()),
        );
        fn wait(player: &Player, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            loop {
                player.touch();
                let snapshot = player.snapshot();
                assert!(!snapshot.failed, "{}", snapshot.status);
                if ready(&snapshot) {
                    return snapshot;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out: position={:?}, duration={:?}, ended={}, frames={}",
                    snapshot.position,
                    snapshot.duration,
                    snapshot.ended,
                    snapshot.frames
                );
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        player.set_audio(true, 42.5);
        player.play("sample:clip", false, 16.0 / 9.0);
        assert_eq!(player.audio(), (true, 42.5));
        let initial = wait(&player, |s| {
            s.duration.is_some() && s.position.is_some() && s.frames > 0
        });
        let length = initial.duration.unwrap();
        player.set_paused(true);
        player.set_audio(true, 32.0);
        player.seek(length * 0.5);
        let paused = wait(&player, |s| {
            s.position.is_some_and(|p| (p - length * 0.5).abs() < 0.12)
        });
        std::thread::sleep(Duration::from_millis(200));
        let after = player.snapshot();
        assert!((after.position.unwrap() - paused.position.unwrap()).abs() < 0.08);
        assert_eq!(player.audio(), (true, 32.0));
        player.seek(length + 50.0);
        player.set_paused(false);
        wait(&player, |s| s.ended);
        player.set_paused(true);
        player.seek(length * 0.25);
        wait(&player, |s| {
            !s.ended && s.position.is_some_and(|p| (p - length * 0.25).abs() < 0.12)
        });
        player.set_paused(false);
        wait(&player, |s| {
            s.position.is_some_and(|p| p > length * 0.25 + 0.15)
        });
        player.stop();
        assert!(player.snapshot().duration.is_none());
    }
    #[test]
    fn local_video_has_changing_embedded_frames() {
        let cache = Arc::new(ClipCache::default());
        let player = Player::new(egui::Context::default(), true, cache.clone());
        player.play("sample:clip", true, 16.0 / 9.0);
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let mut first = None;
        let mut changed = false;
        while std::time::Instant::now() < deadline {
            let snapshot = player.snapshot();
            assert!(!snapshot.ended, "{}", snapshot.status);
            if let Some(frame) = snapshot.frame {
                if let Some(previous) = &first {
                    if previous != frame.pixels() {
                        changed = true;
                        break;
                    }
                } else {
                    first = Some(frame.pixels().to_vec());
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(changed, "local libmpv frames did not change");
        player.set_paused(true);
        // Async pause may arrive behind a render already in flight under parallel test load.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut paused_frames = player.snapshot().frames;
        let mut stable_since = std::time::Instant::now();
        loop {
            player.touch();
            std::thread::sleep(Duration::from_millis(40));
            let snapshot = player.snapshot();
            assert!(!snapshot.failed, "{}", snapshot.status);
            if snapshot.frames != paused_frames {
                paused_frames = snapshot.frames;
                stable_since = std::time::Instant::now();
            }
            if stable_since.elapsed() >= Duration::from_millis(240) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pause never settled: {paused_frames} frames"
            );
        }
        player.touch();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            player.snapshot().frames,
            paused_frames,
            "settled paused playback must not render"
        );
        player.play("sample:gif", true, 16.0 / 9.0);
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_millis(2600) {
            player.touch();
            std::thread::sleep(Duration::from_millis(40));
        }
        let gif = player.snapshot();
        assert!(
            !gif.ended && gif.frames > 20,
            "GIF should loop beyond its 2-second duration: {}",
            gif.status
        );
        player.touch();
        std::thread::sleep(Duration::from_millis(1300));
        let hidden_frames = player.snapshot().frames;
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            player.snapshot().frames <= hidden_frames + 1,
            "no UI heartbeat must suspend hidden playback"
        );
        for _ in 0..6 {
            player.set_paused(true);
            player.set_paused(false);
            player.stop();
            player.play("sample:clip", true, 16.0 / 9.0);
            player.touch();
        }
        std::thread::sleep(Duration::from_millis(400));
        let replay = player.snapshot();
        assert!(
            !replay.failed && replay.frames > 0,
            "rapid controls/stop/replay must not deadlock: {}",
            replay.status
        );
        assert_eq!(
            cache.loads(),
            2,
            "replay should reuse both locally cached files"
        );
        player.stop();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(player.snapshot().frames, 0);
        player.play("sample:portrait", true, 9.0 / 16.0);
        player.touch();
        std::thread::sleep(Duration::from_millis(400));
        let portrait = player.snapshot();
        assert!(!portrait.failed, "{}", portrait.status);
        let portrait = portrait.frame.expect("portrait frame");
        assert_eq!(
            portrait.pixels().len(),
            202 * 360,
            "portrait render must preserve aspect, not force 16:9"
        );
        player.stop();
    }
}
