use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use eframe::egui::{
    self, Button, RichText, TextBuffer, TextEdit, Ui,
    text::{CCursor, CCursorRange},
};
use image::AnimationDecoder;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    api::Post,
    social::{Attachment, Draft, PostKind},
    text_links, theme,
};

pub enum Action {
    Close,
    Send(Draft),
}

#[derive(Clone, Copy, PartialEq)]
enum Picker {
    None,
    Emoji,
    Gif,
    Path,
}

const GIFS: &[(&str, &str, &[u8])] = &[
    (
        "love.gif",
        "love heart cute",
        include_bytes!("fixtures/love.gif"),
    ),
    (
        "yay.gif",
        "yay happy party celebrate",
        include_bytes!("fixtures/yay.gif"),
    ),
    (
        "wow.gif",
        "wow surprised amazed",
        include_bytes!("fixtures/wow.gif"),
    ),
    (
        "sleepy.gif",
        "sleepy tired good night",
        include_bytes!("fixtures/sleepy.gif"),
    ),
];
const MEDIA_RULE: &str = "Attach up to four photos, one GIF, or one MP4 video.";

pub struct Composer {
    id: egui::Id,
    draft: Draft,
    target: Option<String>,
    picker: Picker,
    chooser: Option<mpsc::Receiver<Option<PathBuf>>>,
    path: String,
    search: String,
    frames: Vec<Vec<egui::TextureHandle>>,
    paused: bool,
    warning: Option<&'static str>,
    discard: bool,
}

// Check the whole batch before accepting it. The upload worker checks the actual bytes.
fn validate(files: &[Attachment]) -> Result<(), &'static str> {
    if files.len() > 4 {
        return Err(MEDIA_RULE);
    }
    for file in files {
        let ext = match file {
            Attachment::Path(path) => path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase(),
            Attachment::BuiltIn(..) => "gif".into(),
        };
        match ext.as_str() {
            "jpg" | "jpeg" | "png" | "webp" => (),
            "gif" | "mp4" if files.len() == 1 => (),
            "gif" | "mp4" => return Err(MEDIA_RULE),
            _ => return Err("Choose a JPEG, PNG, WebP, GIF, or MP4 file."),
        }
    }
    Ok(())
}

impl Composer {
    pub fn new(kind: PostKind, target: Option<&Post>) -> Self {
        // Never reuse egui's text-edit undo history between drafts or accounts.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            id: egui::Id::unique(("composer", NEXT.fetch_add(1, Ordering::Relaxed))),
            draft: Draft {
                text: String::new(),
                kind: kind.clone(),
                files: Vec::new(),
            },
            target: target
                .map(|post| {
                    let mut text: String = post.text.graphemes(true).take(160).collect();
                    if text.len() < post.text.len() {
                        text.push('…');
                    }
                    if text.trim().is_empty() {
                        text = format!("Post {}", post.id);
                    }
                    format!("@{} · {text}", post.handle.trim_start_matches('@'))
                })
                .or_else(|| match &kind {
                    PostKind::New => None,
                    PostKind::Reply(id) | PostKind::Quote(id) => {
                        Some(format!("Original post: https://x.com/i/status/{id}"))
                    }
                }),
            picker: Picker::None,
            chooser: None,
            path: String::new(),
            search: String::new(),
            frames: Vec::new(),
            paused: false,
            warning: None,
            discard: false,
        }
    }

    fn attach(&mut self, files: impl IntoIterator<Item = Attachment>) {
        let previous = self.draft.files.len();
        self.draft.files.extend(files);
        self.warning = validate(&self.draft.files).err();
        if self.warning.is_some() {
            self.draft.files.truncate(previous);
        } else {
            self.picker = Picker::None;
            self.path.clear();
        }
    }

    fn choose(&mut self, ctx: &egui::Context, gif: bool) {
        let (tx, rx) = mpsc::channel();
        self.chooser = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = choose_file(gif);
            if let Ok(path) = result {
                let _ = tx.send(path);
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn receive_files(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.chooser {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.picker = Picker::Path;
                    self.warning = Some("File chooser unavailable. Drop a file or enter its path.");
                }
                Ok(Some(path)) => self.attach([Attachment::Path(path)]),
                Ok(None) => (),
            }
            self.chooser = None;
        }
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if !dropped.is_empty() {
            self.attach(
                dropped
                    .iter()
                    .map(|f| Attachment::Path(f.path().to_owned())),
            );
        }
    }

    fn emoji_picker(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for emoji in [
                "😀",
                "😂",
                "🥰",
                "😭",
                "🥹",
                "😎",
                "🤔",
                "😴",
                "😻",
                "❤️",
                "💜",
                "👍🏽",
                "👏",
                "🙏",
                "🎉",
                "🔥",
                "✨",
                "🌙",
                "🐈",
                "🏳️‍🌈",
                "🏳️‍⚧️",
                "🇫🇷",
            ] {
                let button = egui::Frame::new()
                    .inner_margin(8)
                    .corner_radius(8)
                    .fill(theme::RAISED)
                    .show(ui, |ui| text_links::show(ui, emoji, 23.0, false))
                    .response
                    .interact(egui::Sense::click());
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), emoji)
                });
                if button.hovered() || button.has_focus() {
                    ui.painter().rect_stroke(
                        button.rect,
                        8,
                        (1.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                if button.clicked() {
                    let id = self.id.with("text");
                    let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    let text = &mut self.draft.text;
                    let mut cursor = match state.cursor.char_range() {
                        Some(range) => text.delete_selected(&range),
                        None => CCursor::new(text.chars().count()),
                    };
                    text.insert_text_at(&mut cursor, emoji, usize::MAX);
                    state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
                    state.store(ui.ctx(), id);
                    ui.memory_mut(|m| m.request_focus(id));
                    self.picker = Picker::None;
                }
            }
        });
    }

    fn gif_picker(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Search GIFs");
            ui.add(
                TextEdit::singleline(&mut self.search)
                    .id(self.id.with("search"))
                    .desired_width(170.0),
            )
            .labelled_by(label.id);
            if ui.button("Choose GIF…").clicked() {
                self.choose(ui.ctx(), true);
            }
            ui.checkbox(&mut self.paused, "Pause");
        });
        let query = self.search.trim().to_lowercase();
        let tick = if self.paused {
            0
        } else {
            ui.input(|i| (i.time * 10.0) as usize)
        };
        ui.horizontal_wrapped(|ui| {
            let mut found = false;
            for (index, &(name, tags, bytes)) in GIFS.iter().enumerate() {
                if !tags.contains(&query) {
                    continue;
                }
                found = true;
                self.frames.resize_with(GIFS.len(), Vec::new);
                let frames = &mut self.frames[index];
                if frames.is_empty() {
                    // Only the tiny, bundled 100 ms/frame animations are decoded here.
                    let gif =
                        image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).unwrap();
                    for frame in gif.into_frames() {
                        let rgba = frame.unwrap().into_buffer();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        frames.push(ui.ctx().load_texture(name, pixels, Default::default()));
                    }
                }
                let texture = &frames[tick % frames.len()];
                let image =
                    egui::Image::new((texture.id(), egui::vec2(100.0, 75.0))).alt_text(tags);
                if ui.button(image).on_hover_text(tags).clicked() {
                    self.attach([Attachment::BuiltIn(name, bytes)]);
                }
            }
            if !found {
                ui.label("No local matches. Try ‘love’ or choose a GIF file.");
            } else if !self.paused {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        });
    }

    fn editor(&mut self, ui: &mut Ui, browser: bool) {
        if let Some(target) = &self.target {
            egui::Frame::new()
                .fill(theme::BG)
                .corner_radius(8)
                .inner_margin(10)
                .show(ui, |ui| text_links::show(ui, target, 15.0, false));
        }
        let label = ui.label("Post text");
        let edit = ui
            .add(
                TextEdit::multiline(&mut self.draft.text)
                    .id(self.id.with("text"))
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        if self
            .draft
            .text
            .graphemes(true)
            .any(egui::has_emoji_presentation)
        {
            text_links::show(ui, &self.draft.text, 16.0, false);
        }
        if browser {
            if ui.button("Emoji").clicked() {
                self.picker = if self.picker == Picker::Emoji {
                    Picker::None
                } else {
                    Picker::Emoji
                };
            }
            if self.picker == Picker::Emoji {
                self.emoji_picker(ui);
            }
            ui.colored_label(theme::DIM, "Add photos, videos or GIFs on X. Only text and the original post link can transfer. The draft is included in the link.");
            return;
        }
        self.draft.files.retain(|file| {
            ui.horizontal(|ui| {
                let remove = ui.button("Remove");
                let name = match file {
                    Attachment::Path(path) => {
                        path.file_name().unwrap_or_default().to_string_lossy()
                    }
                    Attachment::BuiltIn(name, _) => (*name).into(),
                };
                let label = ui.add(egui::Label::new(name.as_ref()).truncate());
                !remove.labelled_by(label.id).clicked()
            })
            .inner
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Add media…").clicked() {
                self.choose(ui.ctx(), false);
            }
            for (picker, label) in [
                (Picker::Emoji, "Emoji"),
                (Picker::Gif, "GIF"),
                (Picker::Path, "File path"),
            ] {
                let active = self.picker == picker;
                if ui.add(Button::new(label).selected(active)).clicked() {
                    self.picker = if active { Picker::None } else { picker };
                }
            }
        });
        match self.picker {
            Picker::None => {
                let hover = ui.input(|i| !i.raw.hovered_files.is_empty());
                ui.colored_label(
                    if hover { theme::ACCENT } else { theme::DIM },
                    "Drop up to four photos, one GIF, or one MP4 here.",
                );
            }
            Picker::Emoji => self.emoji_picker(ui),
            Picker::Gif => self.gif_picker(ui),
            Picker::Path => {
                ui.horizontal(|ui| {
                    let label = ui.label("File path");
                    ui.add(TextEdit::singleline(&mut self.path).id(self.id.with("path")))
                        .labelled_by(label.id);
                    if ui
                        .add_enabled(!self.path.trim().is_empty(), Button::new("Attach"))
                        .clicked()
                    {
                        self.attach([Attachment::Path(self.path.clone().into())]);
                    }
                });
            }
        }
        if edit.changed() {
            self.discard = false;
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        handle: Option<&str>,
        busy: bool,
        error: Option<&str>,
    ) -> Option<Action> {
        let browser = handle.is_none();
        if !browser && !busy && !self.discard {
            self.receive_files(ctx);
        }
        let (title, send) = match self.draft.kind {
            PostKind::New => ("New post", "Post"),
            PostKind::Reply(_) => ("Reply", "Reply"),
            PostKind::Quote(_) => ("Quote post", "Quote"),
        };
        let mut action = None;
        let modal = egui::Modal::new(self.id)
            .frame(
                egui::Frame::new()
                    .fill(theme::SURFACE)
                    .corner_radius(16)
                    .inner_margin(20),
            )
            .show(ctx, |ui| {
                ui.set_width(580.0_f32.min(ctx.content_rect().width() - 56.0));
                ui.horizontal_wrapped(|ui| {
                    ui.heading(title);
                    if let Some(handle) = handle {
                        ui.colored_label(theme::ACCENT, format!("Posting as @{handle}"));
                    } else {
                        ui.colored_label(theme::ACCENT, "Check your account and confirm on X");
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() - 210.0)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy && !self.discard && self.chooser.is_none(), |ui| {
                            self.editor(ui, browser)
                        });
                    });
                if let Some(message) = self.warning.or(error) {
                    ui.horizontal(|ui| {
                        if self.warning.is_some() && ui.button("Dismiss").clicked() {
                            self.warning = None;
                        }
                        ui.colored_label(theme::ACCENT, message);
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if busy {
                        ui.spinner();
                        ui.label(if browser {
                            "Opening X…"
                        } else {
                            "Sending…"
                        });
                    } else if self.discard {
                        ui.label("Discard this draft?");
                        if ui.button("Keep editing").clicked() {
                            self.discard = false;
                        }
                        if ui.button("Discard").clicked() {
                            action = Some(Action::Close);
                        }
                    } else {
                        let empty =
                            self.draft.files.is_empty() && self.draft.text.trim().is_empty();
                        if ui.button("Cancel").clicked() {
                            if empty {
                                action = Some(Action::Close);
                            } else {
                                self.discard = true;
                            }
                        }
                        if self.chooser.is_some() {
                            ui.label("Choosing a file…");
                        }
                        let ready = (browser || !empty)
                            && handle.is_none_or(|h| !h.is_empty())
                            && self.warning.is_none()
                            && self.chooser.is_none();
                        let send = if browser { "Continue on X" } else { send };
                        let button = Button::new(RichText::new(send).color(theme::BG).strong())
                            .fill(theme::ACCENT);
                        if ui.add_enabled(ready, button).clicked() {
                            action = Some(Action::Send(self.draft.clone()));
                        }
                    }
                });
            });
        if !busy && action.is_none() && modal.should_close() {
            if self.picker != Picker::None {
                self.picker = Picker::None;
            } else if self.draft.files.is_empty() && self.draft.text.is_empty() {
                return Some(Action::Close);
            } else {
                self.discard = !self.discard;
            }
        }
        action
    }
}

#[cfg(not(test))]
fn choose_file(gif: bool) -> std::io::Result<Option<PathBuf>> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt, process::Command};
    let mut result = Command::new("/usr/bin/zenity")
        .args(["--file-selection", "--title=Attach media", if gif {
            "--file-filter=GIF | *.gif *.GIF"
        } else {
            "--file-filter=Media | *.jpg *.jpeg *.png *.webp *.gif *.mp4 *.JPG *.JPEG *.PNG *.WEBP *.GIF *.MP4"
        }]).output()?;
    if result.status.code() == Some(1) {
        return Ok(None);
    }
    if result.stdout.last() == Some(&b'\n') {
        result.stdout.pop();
    }
    if !result.status.success() || result.stdout.is_empty() {
        return Err(std::io::Error::other("No file selected"));
    }
    Ok(Some(OsString::from_vec(result.stdout).into()))
}

#[cfg(test)]
fn choose_file(_: bool) -> std::io::Result<Option<PathBuf>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_batch_preserves_existing_files() {
        let mut c = Composer::new(PostKind::New, None);
        let photo = Attachment::Path("photo.JPG".into());
        let video = Attachment::Path("video.mp4".into());
        assert!(validate(std::slice::from_ref(&video)).is_ok());
        c.attach(vec![photo.clone(); 4]);
        assert_eq!(c.draft.files.len(), 4);
        c.attach([photo.clone()]);
        assert!(c.warning.is_some());
        c.draft.files.truncate(1);
        c.attach([photo, video]);
        assert_eq!(c.draft.files.len(), 1);
        c.attach([Attachment::BuiltIn(GIFS[0].0, GIFS[0].2)]);
        assert!(c.warning.is_some());
        assert_eq!(c.draft.files.len(), 1);
    }

    #[test]
    fn isolated_drafts_receive_drops_only_when_editable() {
        let ctx = egui::Context::default();
        let mut c = Composer::new(PostKind::New, None);
        assert_ne!(c.id, Composer::new(PostKind::New, None).id);
        #[derive(Debug)]
        struct Drop;
        impl egui::DroppedFile for Drop {
            fn path(&self) -> &std::path::Path {
                std::path::Path::new("/cat.gif")
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                panic!("the UI must not read dropped files")
            }
        }
        for busy in [true, false] {
            let input = egui::RawInput {
                dropped_files: vec![std::sync::Arc::new(Drop)],
                ..Default::default()
            };
            ctx.run_ui(input, |_| {
                assert!(c.show(&ctx, Some("sample_self"), busy, None).is_none())
            })
            .drop_without_applying_deltas();
            assert_eq!(c.draft.files.len(), usize::from(!busy));
        }
    }

    #[test]
    fn local_gifs_animate_and_search_filters_choices() {
        let ctx = egui::Context::default();
        let mut c = Composer::new(PostKind::New, None);
        c.picker = Picker::Gif;
        c.search = "HEART".into();
        ctx.run_ui(Default::default(), |ui| c.gif_picker(ui))
            .drop_without_applying_deltas();
        assert_eq!(c.frames.iter().filter(|v| !v.is_empty()).count(), 1);
        c.search.clear();
        ctx.run_ui(Default::default(), |ui| c.gif_picker(ui))
            .drop_without_applying_deltas();
        assert!(c.frames.iter().all(|v| v.len() > 1));
    }
}
