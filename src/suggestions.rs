//! One instance per active account. Only the worker reads X; sample mode stays local.
use crate::{api, sample, social, theme};
use eframe::egui;
use serde_json::Value;
use std::time::Duration;

#[derive(Clone)]
pub enum Request {
    Following,
    Search(String),
}

struct Person {
    handle: String,
    name: String,
}

pub struct Update(Vec<Person>);

pub fn run(token: &str, id: &str, request: Request) -> Result<Update, String> {
    fetch(id, request, |path, params| social::get(token, path, params))
}

fn fetch(
    id: &str,
    request: Request,
    mut get: impl FnMut(&str, &[(&str, &str)]) -> Result<Value, String>,
) -> Result<Update, String> {
    if !(1..=19).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid signed-in account ID.".into());
    }
    let mut people = Vec::new();
    let mut cursor = None;
    // ponytail: cache the first 2,000 follows; add manual pagination for larger accounts.
    for _ in 0..2 {
        let page = match &request {
            Request::Following => {
                let mut params = vec![("max_results", "1000")];
                if let Some(token) = cursor.as_deref() {
                    params.push(("pagination_token", token));
                }
                get(&format!("/2/users/{id}/following"), &params)?
            }
            Request::Search(query) => get("/2/users/search", &[("query", query)])?,
        };
        if let Some(users) = page["data"].as_array() {
            for user in users {
                if let Some(handle) = user["username"].as_str().filter(|s| api::valid_handle(s)) {
                    people.push(Person {
                        handle: handle.into(),
                        name: user["name"]
                            .as_str()
                            .unwrap_or_default()
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                    });
                }
            }
        } else if page["meta"]["result_count"] != 0 {
            return Err("Account suggestions unavailable.".into());
        }
        cursor = page["meta"]["next_token"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 16384)
            .map(str::to_owned);
        if cursor.is_none() || matches!(request, Request::Search(_)) {
            break;
        }
    }
    Ok(Update(people))
}

#[derive(Default)]
pub struct Suggestions {
    open: bool,
    query: String,
    due: f64,
    pending: Option<Request>,
    following: Option<Vec<Person>>,
    matches: Vec<usize>,
    search: Option<(String, Vec<Person>)>,
    error: Option<String>,
}

impl Suggestions {
    pub fn apply(&mut self, result: Result<Update, String>) {
        let Some(request) = self.pending.take() else {
            return;
        };
        match (request, result) {
            (_, Err(error)) => self.error = Some(error),
            (Request::Following, Ok(Update(people))) => {
                self.following = Some(people);
                self.filter();
            }
            (Request::Search(query), Ok(Update(people))) => {
                if self.query == query {
                    self.search = Some((query, people));
                }
            }
        }
    }

    fn filter(&mut self) {
        self.matches.clear();
        let Some(people) = &self.following else {
            return;
        };
        for (index, person) in people.iter().enumerate() {
            if person.handle.to_ascii_lowercase().contains(&self.query)
                || person.name.to_lowercase().contains(&self.query)
            {
                self.matches.push(index);
            }
        }
        self.matches
            .sort_by_key(|&index| !people[index].handle.eq_ignore_ascii_case(&self.query));
    }

    fn results(&self) -> Option<&[Person]> {
        self.search
            .as_ref()
            .filter(|(q, _)| *q == self.query)
            .map(|(_, people)| people.as_slice())
    }

    fn rows(&self) -> Vec<(&Person, bool)> {
        let mut rows: Vec<(&Person, bool)> = Vec::new();
        let following = self.following.as_deref().unwrap_or_default();
        let local = self.matches.iter().take(4).map(|&i| (&following[i], true));
        let remote = self
            .results()
            .unwrap_or_default()
            .iter()
            .map(|p| (p, false));
        for (person, followed) in local.chain(remote) {
            if rows
                .iter()
                .any(|(p, _)| p.handle.eq_ignore_ascii_case(&person.handle))
            {
                continue;
            }
            rows.push((person, followed));
            if rows.len() == 7 {
                break;
            }
        }
        rows
    }

    fn request(&mut self, ctx: &egui::Context, now: f64) -> Option<Request> {
        if self.pending.is_some() || self.error.is_some() || self.results().is_some() {
            return None;
        }
        if now < self.due {
            ctx.request_repaint_after(Duration::from_secs_f64(self.due - now));
            return None;
        }
        let request = if self.following.is_none() {
            Request::Following
        } else {
            Request::Search(self.query.clone())
        };
        self.pending = Some(request.clone());
        Some(request)
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        field: &egui::Response,
        draft: &str,
        sample: bool,
        enabled: bool,
    ) -> (Option<Request>, Option<String>) {
        let draft = draft.trim().trim_start_matches('@').trim();
        let now = ui.input(|i| i.time);
        if !enabled
            || draft.is_empty()
            || draft.len() > 100
            || ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.open = false;
            return (None, None);
        }
        if !(self.open || field.changed() || field.clicked() || field.gained_focus()) {
            return (None, None);
        }
        let query = draft.to_lowercase();
        if !self.open || field.changed() || self.query != query {
            self.due = now + 0.45;
        }
        self.open = true;
        if self.query != query {
            self.query = query;
            if sample && self.following.is_none() {
                self.following = Some(
                    [
                        ("sample_artist", "Rowan"),
                        ("sample_friend", "River"),
                        (sample::OWN_HANDLE, "Your sample account"),
                    ]
                    .map(|(handle, name)| Person {
                        handle: handle.into(),
                        name: name.into(),
                    })
                    .into(),
                );
            }
            self.filter();
        }
        let mut picked = None;
        let mut retry = false;
        let rows = self.rows();
        let can_search = !sample && self.query.chars().count() >= 2;
        let status = if let Some(error) = &self.error {
            Some(error.as_str())
        } else if can_search && self.pending.is_some() {
            Some("Looking up accounts…")
        } else if rows.is_empty() && (sample || self.results().is_some()) {
            Some("No accounts found. Enter searches posts.")
        } else {
            None
        };
        // Keep rendering through pointer release: pressing a row can blur the text field.
        if !rows.is_empty() || status.is_some() {
            let width = field.rect.width().max(260.0);
            egui::Popup::from_response(field)
                .accessible_name("Account suggestions")
                .gap(4.0)
                .width(width)
                .show(|ui| {
                    ui.set_width(width - 16.0);
                    for (person, followed) in rows {
                        let tag = if followed && !sample {
                            "Following · "
                        } else {
                            ""
                        };
                        let text = format!("{tag}@{}   {}", person.handle, person.name);
                        let button = egui::Button::new(text)
                            .truncate()
                            .min_size(egui::vec2(ui.available_width(), 44.0));
                        if ui.add(button).clicked() {
                            picked = Some(person.handle.clone());
                        }
                    }
                    if let Some(text) = status {
                        ui.colored_label(theme::DIM, text);
                        if self.error.is_some() && can_search {
                            retry = ui.button("Retry suggestions").clicked();
                        }
                    }
                });
        }
        if retry {
            self.error = None;
            self.due = now;
            field.request_focus();
            return (self.request(ui.ctx(), now), None);
        }
        if picked.is_some() || field.clicked_elsewhere() {
            self.open = false;
            return (None, picked);
        }
        if can_search && field.has_focus() {
            let request = self.request(ui.ctx(), now);
            if request.is_some() {
                ui.ctx().request_repaint();
            }
            return (request, None);
        }
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paged_following_first_then_distinct_handles_from_search() {
        let ctx = egui::Context::default();
        let mut state = Suggestions {
            query: "row".into(),
            due: 0.45,
            ..Default::default()
        };
        assert!(state.request(&ctx, 0.4).is_none());
        let first = state.request(&ctx, 0.5).unwrap();
        assert!(state.request(&ctx, 2.).is_none());
        let mut pages = 0;
        state.apply(fetch("12", first, |path, params| {
            assert_eq!(path, "/2/users/12/following");
            assert_eq!(params.contains(&("pagination_token", "next")), pages > 0);
            pages += 1;
            Ok(json!({"data":[{"username":"Artist","name":"Rowan"},{"username":"Other"}],"meta":{"next_token":"next"}}))
        }));
        assert_eq!(pages, 2);
        let second = state.request(&ctx, 3.).unwrap();
        state.apply(fetch("12", second, |path, params| {
            assert_eq!(path, "/2/users/search");
            assert_eq!(params, &[("query", "row")]);
            Ok(json!({"data":[{"username":"artist"},{"username":"row2"},{"username":"ROW2"},{"username":"bad/id"}]}))
        }));
        assert_eq!(
            state
                .rows()
                .iter()
                .map(|(p, f)| (p.handle.as_str(), *f))
                .collect::<Vec<_>>(),
            [("Artist", true), ("row2", false)]
        );
        assert!(state.request(&ctx, 4.).is_none());
        state.query = "another".into();
        assert!(matches!(state.request(&ctx, 5.), Some(Request::Search(_))));
        state.query = "new".into();
        state.apply(Ok(Update(vec![])));
        assert!(state.results().is_none());
        assert!(matches!(state.request(&ctx, 6.), Some(Request::Search(_))));
        state.apply(Err("X rate limit reached.".into()));
        state.query = "changed".into();
        assert!(state.request(&ctx, 10.).is_none());
    }

    #[test]
    fn sample_row_click_opens_handle_without_a_request() {
        let ctx = egui::Context::default();
        let mut state = Suggestions::default();
        let mut draft = "@SAM".to_owned();
        let mut frame = |events, focus| {
            let mut picked = None;
            let output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let field = ui.text_edit_singleline(&mut draft);
                    if focus {
                        field.request_focus();
                    }
                    let (request, handle) = state.show(ui, &field, &draft, true, true);
                    assert!(request.is_none());
                    picked = picked.take().or(handle);
                },
            );
            let row = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().contains("sample_artist") => {
                    Some(text.pos + egui::vec2(12., 6.))
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            (picked, row)
        };
        frame(vec![], true);
        let pos = frame(vec![], false).1.unwrap();
        let click = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        frame(click(true), false);
        assert_eq!(
            frame(click(false), false).0.as_deref(),
            Some("sample_artist")
        );
        assert!(frame(vec![], false).1.is_none());
    }
}
