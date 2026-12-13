use std::{ops::Range, sync::LazyLock};

use eframe::egui::{self, FontId, Rect, Role, Sense, Stroke, TextFormat, WidgetInfo};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::ACCENT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Profile(String),
    Url(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TextResponse {
    pub action: Option<Action>,
    /// Only non-link body clicks; link activation never also opens the post.
    pub clicked: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Link {
    range: Range<usize>,
    action: Action,
}

fn trim_url_end(mut text: &str) -> &str {
    let mut excess = [0isize; 3];
    for byte in text.bytes() {
        match byte {
            b'(' => excess[0] -= 1,
            b')' => excess[0] += 1,
            b'[' => excess[1] -= 1,
            b']' => excess[1] += 1,
            b'{' => excess[2] -= 1,
            b'}' => excess[2] += 1,
            _ => {}
        }
    }
    loop {
        let Some(last) = text.chars().next_back() else {
            return text;
        };
        let bracket = match last {
            ')' => Some(0),
            ']' => Some(1),
            '}' => Some(2),
            _ => None,
        };
        let unmatched = bracket.is_some_and(|index| {
            if excess[index] > 0 {
                excess[index] -= 1;
                true
            } else {
                false
            }
        });
        if unmatched || ".,!?;:\"'’”>".contains(last) {
            text = &text[..text.len() - last.len_utf8()];
        } else {
            return text;
        }
    }
}

fn url_target(text: &str) -> Option<String> {
    if text
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let explicit = text
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || text
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    let target = if explicit {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let parsed = url::Url::parse(&target).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || text
            .split_once("://")
            .map_or(text, |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()?
            .contains('@')
    {
        return None;
    }
    let host = parsed.host_str()?;
    if !explicit {
        let raw_host = text.split(['/', '?', '#']).next()?;
        // shortcut: bare code filenames are ambiguous; use an explicit scheme for these domains.
        let suffix = host.rsplit('.').next()?;
        if !raw_host.eq_ignore_ascii_case(host)
            || !host.contains('.')
            || !suffix.bytes().all(|b| b.is_ascii_alphabetic())
            || suffix.len() < 2
            || matches!(
                suffix,
                "rs" | "js" | "ts" | "py" | "json" | "toml" | "css" | "md"
            )
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
    }
    Some(target)
}

fn links(text: &str) -> Vec<Link> {
    let mut result = Vec::new();
    let mut offset = 0;
    for token in text.split_inclusive(char::is_whitespace) {
        let raw = token.trim_end_matches(char::is_whitespace);
        let candidate = raw.trim_start_matches(['(', '[', '{', '<', '"', '\'', '“', '‘']);
        let start = offset + raw.len() - candidate.len();
        let candidate = trim_url_end(candidate);
        if let Some(target) = url_target(candidate) {
            result.push(Link {
                range: start..start + candidate.len(),
                action: Action::Url(target),
            });
        } else if !candidate.split_once(':').is_some_and(|(scheme, _)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
        }) && !raw.contains('/')
            && !raw.contains('\\')
            && !raw.chars().any(char::is_control)
        {
            for (index, ch) in raw.char_indices() {
                if ch != '@'
                    || raw[..index]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || "_@.+-%".contains(c))
                {
                    continue;
                }
                let rest = &raw[index + 1..];
                let len = rest
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count();
                if (1..=15).contains(&len)
                    && !rest[len..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '@')
                {
                    result.push(Link {
                        range: offset + index..offset + index + 1 + len,
                        action: Action::Profile(rest[..len].to_owned()),
                    });
                }
            }
        }
        offset += token.len();
    }
    result
}

const EMOJI: &str = "Noto Color Emoji";
static EMOJI_FONT: LazyLock<Option<egui::FontData>> = LazyLock::new(|| {
    [
        "/usr/share/fonts/noto/NotoColorEmoji.ttf",
        "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    ]
    .iter()
    .find_map(|path| std::fs::read(path).ok().map(egui::FontData::from_owned))
});

fn emoji_family(ctx: &egui::Context) -> Option<egui::FontFamily> {
    let data = EMOJI_FONT.as_ref()?;
    let family = egui::FontFamily::Name(EMOJI.into());
    let installed = || ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family));
    if installed() {
        return Some(family);
    }
    if ctx.will_discard() {
        return None;
    }
    ctx.add_font(egui::FontInsert::new(
        EMOJI,
        data.clone(),
        vec![egui::InsertFontFamily {
            family: family.clone(),
            priority: egui::FontPriority::Highest,
        }],
    ));
    // egui defers font installation if anything was laid out earlier this pass.
    if !installed() {
        ctx.request_discard("install color emoji font");
        return None;
    }
    Some(family)
}

fn layout(ui: &egui::Ui, text: &str, size: f32, links: &[Link]) -> std::sync::Arc<egui::Galley> {
    let job = layout_job(ui, text, size, links);
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

pub fn single_line(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = layout_job(ui, text, size, &[]);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

fn layout_job(ui: &egui::Ui, text: &str, size: f32, links: &[Link]) -> egui::text::LayoutJob {
    let plain = TextFormat {
        font_id: FontId::proportional(size),
        color: ui.visuals().text_color(),
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = ui.available_width().max(1.0);
    let family = LazyLock::new(|| emoji_family(ui.ctx()));
    let mut append = |span: &str, format: TextFormat| {
        let mut start = 0;
        for (i, cluster) in span.grapheme_indices(true) {
            if !egui::has_emoji_presentation(cluster) && !matches!(cluster, "❤" | "♥") {
                continue;
            }
            let Some(family) = family.as_ref() else { break };
            job.append(&span[start..i], 0.0, format.clone());
            let mut emoji = format.clone();
            emoji.font_id.family = family.clone();
            job.append(cluster, 0.0, emoji);
            start = i + cluster.len();
        }
        job.append(&span[start..], 0.0, format);
    };
    let mut end = 0;
    for link in links {
        append(&text[end..link.range.start], plain.clone());
        append(
            &text[link.range.clone()],
            TextFormat {
                color: ACCENT,
                ..plain.clone()
            },
        );
        end = link.range.end;
    }
    append(&text[end..], plain);
    job
}

fn link_rects(galley: &egui::Galley, links: &[Link], origin: egui::Pos2) -> Vec<Vec<Rect>> {
    let mut regions = vec![Vec::new(); links.len()];
    // egui keeps a slot per source char, including zero-width ligature continuations.
    let mut source = galley.text().char_indices();
    let mut index = 0;
    for row in &galley.rows {
        let mut row_regions = vec![Rect::NOTHING; links.len()];
        for (glyph, (byte, _)) in row.glyphs.iter().zip(&mut source) {
            while index < links.len() && byte >= links[index].range.end {
                index += 1;
            }
            if index < links.len() && links[index].range.contains(&byte) {
                let rect = Rect::from_min_max(
                    origin + row.pos.to_vec2() + egui::vec2(glyph.pos.x, 0.0),
                    origin + row.pos.to_vec2() + egui::vec2(glyph.max_x(), row.size.y),
                );
                row_regions[index] = row_regions[index].union(rect);
            }
        }
        for (regions, rect) in regions.iter_mut().zip(row_regions) {
            if rect.is_positive() {
                regions.push(rect);
            }
        }
        if row.ends_with_newline {
            source.next();
        }
    }
    regions
}

/// Renders inline links without opening a browser or doing any network work.
pub fn show(ui: &mut egui::Ui, text: &str, size: f32, enabled: bool) -> TextResponse {
    let links = links(text);
    let galley = layout(ui, text, size, &links);
    let (id, rect) = ui.allocate_space(galley.size());
    let enabled = enabled && ui.is_enabled();
    let body = ui.interact(
        rect,
        id,
        if enabled {
            Sense::CLICK
        } else {
            Sense::hover()
        },
    );
    body.widget_info(|| WidgetInfo::labeled(Role::Label, enabled, text));
    ui.painter()
        .galley(rect.min, galley.clone(), ui.visuals().text_color());
    let mut result = TextResponse {
        action: None,
        clicked: enabled && body.clicked(),
    };
    for (link, regions) in links.iter().zip(link_rects(&galley, &links, rect.min)) {
        let mut hovered = false;
        let mut focused = false;
        for (row, region) in regions.iter().enumerate() {
            let sense = if !enabled {
                Sense::hover()
            } else if row == 0 {
                Sense::click()
            } else {
                Sense::CLICK
            };
            let response = ui.interact(*region, id.with((link.range.start, row)), sense);
            if row == 0 {
                response.widget_info(|| {
                    WidgetInfo::labeled(Role::Link, enabled, &text[link.range.clone()])
                });
                focused = response.has_focus();
            }
            hovered |= response.hovered();
            if enabled && response.clicked() {
                result.action = Some(link.action.clone());
            }
        }
        if enabled && hovered {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let amount = ui.ctx().animate_bool_with_time(
            id.with(("underline", link.range.start)),
            enabled && (hovered || focused),
            ui.style().animation_time,
        );
        if amount > 0.0 {
            for region in regions {
                ui.painter().line_segment(
                    [region.left_bottom(), region.right_bottom()],
                    Stroke::new(amount, ACCENT),
                );
            }
        }
    }
    if result.action.is_some() {
        result.clicked = false;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        text: &str,
        width: f32,
        enabled: bool,
        events: Vec<egui::Event>,
    ) -> (TextResponse, Vec<Vec<Rect>>, egui::Pos2) {
        let mut result = TextResponse::default();
        let mut regions = Vec::new();
        let mut body = egui::Pos2::ZERO;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(width);
                let found = links(text);
                let galley = layout(ui, text, 16.0, &found);
                assert_eq!(galley.text(), text);
                assert!(galley.rows.iter().all(|row| row.size.x <= width + 1.0));
                let origin = ui.cursor().min;
                regions = link_rects(&galley, &found, origin);
                body = origin + egui::vec2(3.0, 8.0);
                result = show(ui, text, 16.0, enabled);
            },
        );
        output.textures_delta.clear();
        assert!(
            output.platform_output.commands.is_empty(),
            "text renderer must never open URLs"
        );
        (result, regions, body)
    }

    fn click(
        ctx: &egui::Context,
        text: &str,
        width: f32,
        enabled: bool,
        position: egui::Pos2,
    ) -> TextResponse {
        frame(
            ctx,
            text,
            width,
            enabled,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        frame(
            ctx,
            text,
            width,
            enabled,
            vec![egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .0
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

    #[test]
    fn headless_color_emoji_are_single_glyphs() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.label("Profile"); // Force deferred font installation as in an existing feed.
            let name = layout(ui, "Your sample account 🏳️‍⚧️", 16.0, &[]);
            if ui.ctx().will_discard() {
                return;
            }
            assert_eq!(name.rows[0].glyphs.iter().filter(|g| g.is_color).count(), 1);
            for cluster in ["🏳️‍⚧️", "❤️", "❤", "♥", "😀", "👍🏽", "👩🏾‍💻", "👨‍👩‍👧", "🏳️‍🌈"]
            {
                let galley = layout(ui, cluster, 26.0, &[]);
                assert_eq!(galley.text(), cluster);
                let glyphs = &galley.rows[0].glyphs;
                assert_eq!(glyphs.len(), cluster.chars().count());
                assert!(
                    glyphs[0].is_color && glyphs[0].advance_width > 0.0,
                    "{cluster}"
                );
                assert!(
                    glyphs[1..]
                        .iter()
                        .all(|g| g.advance_width == 0.0 && !g.is_color),
                    "{cluster}"
                );
                if cluster == "🏳️‍⚧️" {
                    let atlas = ui.fonts(|fonts| fonts.image());
                    let uv = &glyphs[0].uv_rect;
                    let (mut blue, mut pink, mut white) = (false, false, false);
                    for y in uv.min[1]..uv.max[1] {
                        for x in uv.min[0]..uv.max[0] {
                            let [r, g, b, a] = atlas[(x as usize, y as usize)].to_array();
                            blue |= a > 220 && b > 200 && r < 160;
                            pink |= a > 220 && r > 200 && b > 140 && g < 200;
                            white |= a > 220 && r.min(g).min(b) > 230;
                        }
                    }
                    assert!(blue && pink && white, "expected trans flag stripes");
                }
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn headless_emoji_preserve_wrapped_link_targets() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let text = "🏳️‍⚧️@alice ❤️👩🏾‍💻\nhttps://example.com/😀/🏳️‍⚧️ @bob";
        let (_, regions, body) = frame(&ctx, text, 86.0, true, vec![]);
        assert!(click(&ctx, text, 86.0, true, body).clicked);
        assert!(regions[1].len() > 1);
        for (i, action) in [
            Action::Profile("alice".into()),
            Action::Url("https://example.com/😀/🏳️‍⚧️".into()),
            Action::Profile("bob".into()),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(!regions[i].is_empty());
            for rect in &regions[i] {
                let result = click(&ctx, text, 86.0, true, rect.center());
                assert_eq!(result.action.as_ref(), Some(&action));
                assert!(!result.clicked);
            }
        }
    }

    #[test]
    fn headless_links_body_disabled_wrapping_and_keyboard() {
        let ctx = egui::Context::default();
        let text = "Hé 🙂  @alice\nhttps://example.com/a_very_long_path_with_no_spaces  fin";
        let (_, regions, body) = frame(&ctx, text, 80.0, true, vec![]);
        assert!(regions[1].len() > 2);
        assert_eq!(
            click(&ctx, text, 80.0, true, regions[0][0].center()),
            TextResponse {
                action: Some(Action::Profile("alice".into())),
                clicked: false
            }
        );
        assert_eq!(
            click(&ctx, text, 80.0, true, regions[1].last().unwrap().center()),
            TextResponse {
                action: Some(Action::Url(
                    "https://example.com/a_very_long_path_with_no_spaces".into()
                )),
                clicked: false
            }
        );
        assert_eq!(
            click(&ctx, text, 80.0, true, body),
            TextResponse {
                action: None,
                clicked: true
            }
        );
        frame(&ctx, text, 80.0, false, vec![]);
        assert_eq!(
            click(&ctx, text, 80.0, false, regions[0][0].center()),
            TextResponse::default()
        );
        assert_eq!(
            click(&ctx, text, 80.0, false, body),
            TextResponse::default()
        );

        let ctx = egui::Context::default();
        frame(&ctx, text, 80.0, true, vec![]);
        frame(&ctx, text, 80.0, true, vec![key(egui::Key::Tab)]);
        assert_eq!(
            frame(&ctx, text, 80.0, true, vec![key(egui::Key::Enter)])
                .0
                .action,
            Some(Action::Profile("alice".into()))
        );
        frame(&ctx, text, 80.0, true, vec![key(egui::Key::Tab)]);
        assert_eq!(
            frame(&ctx, text, 80.0, true, vec![key(egui::Key::Space)])
                .0
                .action,
            Some(Action::Url(
                "https://example.com/a_very_long_path_with_no_spaces".into()
            ))
        );
    }

    #[test]
    fn long_punctuation_and_colon_mentions() {
        let url = "https://example.com/a(b)[c]{d}";
        let text = format!("{url}{}", ")]}.!?".repeat(20_000));
        assert_eq!(trim_url_end(&text), url);
        assert_eq!(
            links(&text),
            vec![Link {
                range: 0..url.len(),
                action: Action::Url(url.into())
            }]
        );
        let text = "@alice: (@alice): @bob:hello";
        let found = links(text);
        assert_eq!(
            found
                .iter()
                .map(|link| &text[link.range.clone()])
                .collect::<Vec<_>>(),
            ["@alice", "@alice", "@bob"]
        );
        for text in [
            "(javascript:alert(@alice)):",
            "data:text,@alice:",
            "mailto:me@example.com:",
            "file:@alice:",
            "custom+foo.bar-baz:@alice:",
            "relative/@alice:",
        ] {
            assert!(links(text).is_empty(), "unexpected link in {text:?}");
        }
    }

    #[test]
    fn parsing_preserves_ranges_and_rejects_unsafe_or_partial_links() {
        let text = "Hé 🙂 @alice,\n(linktr.ee/été). https://example.com/a(b))! www.example.com; @a_1234567890123";
        let found = links(text);
        assert_eq!(
            found
                .iter()
                .map(|l| &text[l.range.clone()])
                .collect::<Vec<_>>(),
            [
                "@alice",
                "linktr.ee/été",
                "https://example.com/a(b)",
                "www.example.com",
                "@a_1234567890123"
            ]
        );
        assert_eq!(found[0].action, Action::Profile("alice".into()));
        assert_eq!(found[1].action, Action::Url("https://linktr.ee/été".into()));
        assert_eq!(
            links("https://example.com/a%29?q=1&b=2.")[0].action,
            Action::Url("https://example.com/a%29?q=1&b=2".into())
        );
        for text in [
            "me@example.com",
            "a+b@example.com",
            "@abcdefghijklmnop",
            "@aliceé",
            "foo@alice",
            "javascript:alert(@alice)",
            "data:text/plain,@alice",
            "file:///example.com",
            "custom://example.com/@alice",
            "https://user:pass@example.com",
            "https://@example.com",
            "https://example.com/\u{7}bad",
            "https:\\example.com",
            "/example.com",
            "src/example.com",
            "example.rs",
            "just.words_",
            "a..com",
            "-bad.com",
        ] {
            assert!(links(text).is_empty(), "unexpected link in {text:?}");
        }
        assert_eq!(links("(@alice),@bob").len(), 2);
        assert_eq!(links("https://example.com/@alice").len(), 1);
        assert!(links("\n\t ").is_empty());
    }
}
