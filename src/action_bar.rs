use crate::{PostAction, PostKind, Reaction, api::Post, theme};
use eframe::egui::{self, Color32, Popup, Pos2, Shape, Stroke, WidgetInfo, vec2};

use std::sync::LazyLock;

static MUTED: LazyLock<Color32> = LazyLock::new(|| Color32::from_hex("#b8ac94").unwrap());
static GREEN: LazyLock<Color32> = LazyLock::new(|| Color32::from_hex("#a8b665").unwrap());

pub(super) fn show(ui: &mut egui::Ui, post: &Post, enabled: bool) -> Option<PostAction> {
    ui.add_enabled_ui(enabled, |ui| {
        let (id, row) = ui.allocate_space(vec2(ui.available_width(), 44.0));
        let width = row.width() / 3.0;
        let button = |column: usize, icon, count, label, selected, accent| {
            let min = row.min + vec2(column as f32 * width, 0.0);
            let rect = egui::Rect::from_min_size(min, vec2(width, row.height()));
            let response = ui.interact(rect, id.with((&post.id, column)), egui::Sense::click());
            response.widget_info(|| {
                let label = format!("{label} · {count}");
                let role = egui::Role::Button;
                match selected {
                    Some(on) => WidgetInfo::selected(role, ui.is_enabled(), on, label),
                    None => WidgetInfo::labeled(role, ui.is_enabled(), label),
                }
            });
            if ui.is_rect_visible(rect) {
                paint(
                    ui,
                    &response,
                    icon,
                    count,
                    selected.unwrap_or(false),
                    accent,
                );
            }
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(label)
        };
        let reply = button(0, Icon::Reply, post.replies, "Reply", None, theme::TEXT);
        let repost = button(
            1,
            Icon::Repost,
            post.reposts,
            "Repost or quote",
            Some(post.reposted),
            *GREEN,
        );
        let like = button(
            2,
            Icon::Heart,
            post.likes,
            if post.liked { "Unlike" } else { "Like" },
            Some(post.liked),
            theme::ACCENT,
        );

        debug_assert!(reply.rect.right() <= repost.rect.left() + 0.01);
        debug_assert!(repost.rect.right() <= like.rect.left() + 0.01);
        if !ui.is_enabled() {
            Popup::close_id(ui.ctx(), Popup::default_response_id(&repost));
            return None;
        }
        let mut action = None;
        Popup::menu(&repost)
            .accessible_name("Repost or quote")
            .show(|ui| {
                ui.spacing_mut().button_padding = vec2(12., 8.);
                ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1., theme::ACCENT);
                let label = if post.reposted {
                    "Undo repost"
                } else {
                    "Repost"
                };
                let toggle = ui.button(label);
                if repost.clicked() && repost.has_focus() {
                    toggle.request_focus();
                }
                if toggle.clicked() {
                    action = Some(PostAction::React(
                        post.id.clone(),
                        Reaction::Repost,
                        !post.reposted,
                    ));
                    ui.close();
                }
                if ui.button("Quote").clicked() {
                    action = Some(PostAction::Compose(
                        PostKind::Quote(post.id.clone()),
                        Box::new(post.clone()),
                    ));
                    ui.close();
                }
            });
        if reply.clicked() {
            action = Some(PostAction::Compose(
                PostKind::Reply(post.id.clone()),
                Box::new(post.clone()),
            ));
        } else if like.clicked() {
            action = Some(PostAction::React(
                post.id.clone(),
                Reaction::Like,
                !post.liked,
            ));
        }
        action
    })
    .inner
}

enum Icon {
    Reply,
    Repost,
    Heart,
}

fn paint(
    ui: &egui::Ui,
    response: &egui::Response,
    icon: Icon,
    count: u64,
    selected: bool,
    accent: Color32,
) {
    let rect = response.rect;
    let p = ui.painter().with_clip_rect(rect);
    let animate = |key, on| {
        ui.ctx()
            .animate_bool_with_time(response.id.with(key), on, ui.style().animation_time)
    };
    let hover = animate("hover", response.hovered() || response.has_focus());
    let press = animate("press", response.is_pointer_button_down_on());
    let active = animate("active", selected);
    let color = MUTED.lerp_to_gamma(accent, hover.max(active));
    let inset = (rect.width() - 60.).clamp(0., 6.);
    let center = rect.left_center() + vec2(inset + 9., 0.);
    let mut text = egui::text::LayoutJob::simple_singleline(
        count.to_string(),
        egui::FontId::proportional(14.),
        color,
    );
    text.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - inset - 26.).max(0.));
    let galley = p.layout_job(text);
    let bounds = egui::Rect::from_center_size(center, vec2(18., 18.));
    let mut highlight = bounds.expand(6.);
    highlight.max.x += 8. + galley.size().x;
    highlight = highlight.intersect(rect).shrink(press);
    if hover > 0. {
        p.rect_filled(
            highlight,
            8,
            accent.gamma_multiply(hover * 0.1 + press * 0.1),
        );
    }
    if response.has_focus() {
        p.rect_stroke(
            highlight,
            8,
            Stroke::new(1., accent),
            egui::StrokeKind::Inside,
        );
    }
    p.galley(center + vec2(17., -galley.size().y * 0.5), galley, color);
    icon.draw(&p, center, Stroke::new(1.5, color), active);
}

impl Icon {
    fn draw(self, p: &egui::Painter, center: Pos2, stroke: Stroke, active: f32) {
        let at = |x, y| center + vec2(x, y);
        match self {
            Self::Reply => {
                p.add(Shape::closed_line(
                    vec![
                        at(-5., 8.),
                        at(-5., 4.),
                        at(-7., 2.),
                        at(-8., 0.),
                        at(-8., -2.),
                        at(-7., -4.5),
                        at(-5., -6.5),
                        at(-2., -7.5),
                        at(2., -7.5),
                        at(5., -6.5),
                        at(7., -4.5),
                        at(8., -2.),
                        at(8., 0.),
                        at(7., 2.5),
                        at(5., 4.5),
                        at(2., 5.5),
                        at(-1., 5.5),
                    ],
                    stroke,
                ));
            }
            Self::Repost => {
                for sign in [-1., 1.] {
                    let point = |x: f32, y: f32| at(x * sign, y * sign);
                    p.add(Shape::line(
                        vec![point(-8., -2.), point(-5., -5.5), point(-2., -2.)],
                        stroke,
                    ));
                    p.add(Shape::line(
                        vec![
                            point(-5., -5.),
                            point(-5., 3.5),
                            point(-4.5, 5.),
                            point(-3., 5.5),
                            point(1., 5.5),
                        ],
                        stroke,
                    ));
                }
            }
            Self::Heart => {
                // Each half is convex, unlike the whole heart.
                for sign in [-1., 1.] {
                    let half = vec![
                        at(0., -4.),
                        at(2. * sign, -6.),
                        at(4. * sign, -6.5),
                        at(6. * sign, -6.),
                        at(7.5 * sign, -4.5),
                        at(8. * sign, -2.5),
                        at(7.5 * sign, 0.),
                        at(5.5 * sign, 3.),
                        at(0., 7.5),
                    ];
                    if active > 0. {
                        p.add(Shape::convex_polygon(
                            half.clone(),
                            stroke.color.gamma_multiply(active),
                            Stroke::NONE,
                        ));
                    }
                    p.add(Shape::line(half, stroke));
                }
            }
        }
    }
}
