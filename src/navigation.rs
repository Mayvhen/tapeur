use crate::{Tapeur, View, api, theme};
use eframe::egui::{self, pos2, vec2};

pub fn icon(p: &egui::Painter, view: View, center: egui::Pos2, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.8, color);
    let at = |x: f32, y: f32| center + vec2(x, y);
    let line = |points: &[(i8, i8)]| {
        p.add(egui::Shape::line(
            points
                .iter()
                .map(|&(x, y)| at(x.into(), y.into()))
                .collect(),
            stroke,
        ));
    };
    match view {
        View::Home => {
            line(&[(-11, -2), (0, -10), (11, -2)]);
            line(&[(-8, -4), (-8, 9), (8, 9), (8, -4)]);
            p.circle_stroke(at(0., 2.), 2.8, stroke);
        }
        View::Following => {
            p.circle_stroke(at(-3., -5.), 4., stroke);
            line(&[
                (-10, 9),
                (-10, 6),
                (-8, 3),
                (-5, 2),
                (-1, 2),
                (2, 3),
                (4, 6),
                (4, 9),
            ]);
            line(&[(4, -9), (7, -8), (8, -5), (7, -2), (4, -1)]);
            line(&[(6, 2), (9, 4), (10, 7), (10, 9)]);
        }
        View::Bookmarks => line(&[(-7, 10), (-7, -9), (7, -9), (7, 10), (0, 5), (-7, 10)]),
        View::Profile | View::UserProfile => {
            p.circle_stroke(at(0., -5.5), 4.3, stroke);
            line(&[
                (-8, 9),
                (-8, 7),
                (-7, 4),
                (-4, 2),
                (0, 1),
                (4, 2),
                (7, 4),
                (8, 7),
                (8, 9),
                (-8, 9),
            ]);
        }
        View::Messages => {
            line(&[(-10, -7), (10, -7), (10, 7), (-10, 7), (-10, -7)]);
            line(&[(-10, -6), (0, 1), (10, -6)]);
        }
        View::Account => {
            p.circle_stroke(center, 10., stroke);
            for x in [-4.5, 0., 4.5] {
                p.circle_filled(at(x, 0.), 1.3, color);
            }
        }
        View::Search => {
            p.circle_stroke(at(-2., -2.), 6., stroke);
            line(&[(2, 2), (8, 8)]);
        }
        View::Post => unreachable!("posts are opened from the timeline"),
    }
}

impl Tapeur {
    pub fn forward_wheel(&mut self, ui: &egui::Ui, area: egui::Rect) {
        let delta = ui.input_mut(|i| {
            if i.pointer.hover_pos().is_some_and(|p| area.contains(p)) {
                std::mem::take(&mut i.smooth_scroll_delta.y)
            } else {
                0.0
            }
        });
        if delta != 0.0 && self.scroll_to.is_none() {
            self.scroll_to = Some((self.scroll - delta).max(0.));
        }
    }

    fn submit_search(&mut self) {
        let query = self.search_draft.trim().to_owned();
        if query.is_empty() || self.busy || !(self.connected || self.sample) {
            return;
        }
        if self.view != View::Search || self.query != query {
            self.remember_page();
            self.view = View::Search;
            self.profile_handle.clear();
            self.post_id.clear();
            self.query = query;
        }
        self.scroll_to = Some(0.0);
        self.load(false);
    }

    pub fn top_bar(&mut self, ui: &mut egui::Ui, preview_open: bool) {
        egui::Panel::top("toolbar")
            .exact_size(64.)
            .frame(
                egui::Frame::new()
                    .fill(theme::SURFACE)
                    .inner_margin(egui::Margin::symmetric(20, 12)),
            )
            .show(ui, |ui| {
                if preview_open {
                    ui.disable();
                } else {
                    self.forward_wheel(ui, ui.max_rect().expand2(vec2(20., 12.)));
                }
                ui.spacing_mut().item_spacing.x = 8.;
                if ui.available_width() < 950. {
                    ui.spacing_mut().button_padding.x = 5.;
                    ui.spacing_mut().item_spacing.x = 5.;
                }
                ui.horizontal_centered(|ui| {
                    if !self.history.is_empty()
                        && ui
                            .add_enabled(!self.busy, egui::Button::new("←"))
                            .on_hover_text("Back (Alt+Left)")
                            .clicked()
                    {
                        self.back();
                    }
                    if !self.future.is_empty()
                        && ui
                            .add_enabled(!self.busy, egui::Button::new("→"))
                            .on_hover_text("Forward (Alt+Right)")
                            .clicked()
                    {
                        self.forward();
                    }
                    ui.heading(self.view.title());
                    let ready = ui.is_enabled() && (self.connected || self.sample) && !self.busy;
                    let center = ui.max_rect().center();
                    let compact = ui.max_rect().width() < 940.
                        && !self.history.is_empty()
                        && !self.future.is_empty();
                    let can_fetch = !self.signing_in
                        && !matches!(self.view, View::Account | View::Messages | View::Post);
                    if can_fetch {
                        let rect = egui::Rect::from_center_size(center, vec2(156., 40.));
                        let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                        if button_ui
                            .add_enabled(
                                ready,
                                egui::Button::new(
                                    egui::RichText::new("Fetch new tweets").color(theme::ACCENT),
                                )
                                .min_size(rect.size()),
                            )
                            .clicked()
                        {
                            self.fetch_new();
                        }
                    }
                    if ui
                        .button(if compact { "↑ Top" } else { "Back to top" })
                        .on_hover_text("Back to top")
                        .clicked()
                    {
                        self.scroll_to = Some(0.);
                    }
                    if self.busy {
                        ui.spinner().on_hover_text(if self.signing_in {
                            "Sign-in window open…"
                        } else {
                            "Working…"
                        });
                        if self.signing_in && ui.button("Cancel sign-in").clicked() {
                            self.login_cancel
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let width = (ui.max_rect().right() - center.x - 220.).clamp(90., 360.);
                        let field = ui.add_enabled(
                            ready,
                            egui::TextEdit::singleline(&mut self.search_draft)
                                .id_salt("global search")
                                .hint_text(if width < 190. {
                                    "Search"
                                } else {
                                    "Search posts or @username"
                                })
                                .margin(egui::Margin {
                                    left: 38,
                                    right: 12,
                                    top: 9,
                                    bottom: 9,
                                })
                                .desired_width(width),
                        );
                        icon(
                            ui.painter(),
                            View::Search,
                            pos2(field.rect.left() + 19., field.rect.center().y),
                            theme::DIM,
                        );
                        let enter =
                            field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let (request, picked) = self.workspace.suggestions.show(
                            ui,
                            &field,
                            &self.search_draft,
                            self.sample,
                            ready && !enter && (self.sample || self.workspace.me().is_some()),
                        );
                        if let Some(handle) = picked {
                            field.surrender_focus();
                            self.search_draft = format!("@{handle}");
                            self.open_profile(handle);
                            return;
                        }
                        if !self.sample
                            && let (Some(request), Some(id)) =
                                (request, self.workspace.active.clone())
                        {
                            let _ = self.tx.send(crate::Command::Suggest(id, request));
                        }
                        if !field.has_focus() {
                            field.on_hover_text(
                                "Enter searches posts. Select a suggestion to open a profile.",
                            );
                        }
                        if ready && enter {
                            self.submit_search();
                        }
                        if ready
                            && !enter
                            && let Some(handle) = self
                                .search_draft
                                .trim()
                                .strip_prefix('@')
                                .filter(|s| api::valid_handle(s))
                            && ui
                                .add_enabled(
                                    ready,
                                    egui::Button::new(
                                        egui::RichText::new("Profile").color(theme::ACCENT),
                                    ),
                                )
                                .on_hover_text(format!("Open @{handle}"))
                                .clicked()
                        {
                            self.open_profile(handle.to_owned());
                        }
                    });
                });
            });
    }
}
