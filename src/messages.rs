//! OAuth user-context v2 DMs only. X Chat requires separate keys and encrypted payloads.
use crate::{
    api::{Profile, valid_handle},
    social, theme,
};
use eframe::egui;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Target {
    Conversation(String),
    Handle(String),
}

pub enum Request {
    Inbox,
    Send { to: Target, text: String },
}

pub enum Update {
    Inbox(Vec<Conversation>),
    Sent {
        to: Target,
        id: String,
        text: String,
    },
}

pub struct Conversation {
    id: String,
    title: String,
    messages: Vec<Message>,
}

struct Message {
    author: String,
    date: String,
    text: String,
}

fn numeric(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn valid_thread(id: &str) -> bool {
    numeric(id)
        || id
            .split_once('-')
            .is_some_and(|(a, b)| numeric(a) && numeric(b))
}

pub fn run(token: &str, me: &Profile, request: Request) -> Result<Update, String> {
    let Request::Send { to, text } = request else {
        // ponytail: one page per refresh; use pagination_token if older history is needed.
        let response = social::get(
            token,
            "/2/dm_events",
            &[
                ("event_types", "MessageCreate"),
                (
                    "dm_event.fields",
                    "dm_conversation_id,created_at,sender_id,text",
                ),
                ("expansions", "sender_id,participant_ids"),
                ("user.fields", "username"),
                ("max_results", "100"),
            ],
        )?;
        return parse_inbox(&response, &me.id).map(Update::Inbox);
    };
    if text.trim().is_empty() {
        return Err("Write a message first.".into());
    }
    let destination = match &to {
        Target::Conversation(id) if valid_thread(id) => id.clone(),
        Target::Handle(handle) if valid_handle(handle) => {
            let user = social::get(token, &format!("/2/users/by/username/{handle}"), &[])?;
            let data = &user["data"];
            let id = data["id"]
                .as_str()
                .filter(|id| numeric(id))
                .filter(|_| {
                    data["username"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(handle))
                })
                .ok_or("X could not confirm that handle. Check the recipient.")?;
            format!("with/{id}")
        }
        _ => return Err("Invalid message recipient.".into()),
    };
    let path = format!("/2/dm_conversations/{destination}/messages");
    let response = social::post(token, &path, &json!({"text": text}))?;
    let data = &response["data"];
    let id = data["dm_conversation_id"]
        .as_str()
        .filter(|id| valid_thread(id))
        .filter(|_| data["dm_event_id"].as_str().is_some_and(numeric))
        .ok_or("X did not confirm the send. Refresh before retrying.")?;
    Ok(Update::Sent {
        to,
        id: id.into(),
        text,
    })
}

fn parse_inbox(value: &Value, own_id: &str) -> Result<Vec<Conversation>, String> {
    let Some(events) = value["data"].as_array() else {
        if value["meta"]["result_count"] == 0 && value["errors"].is_null() {
            return Ok(vec![]);
        }
        return Err("X did not return an inbox. Check DM access and refresh.".into());
    };
    let handles: HashMap<_, _> = value["includes"]["users"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|user| {
            Some((
                user["id"].as_str()?,
                user["username"].as_str().filter(|s| valid_handle(s))?,
            ))
        })
        .collect();
    let name = |id: &str| {
        handles
            .get(id)
            .map_or_else(|| format!("User {id}"), |handle| format!("@{handle}"))
    };
    let mut inbox: Vec<Conversation> = Vec::new();
    for event in events {
        let id = event["dm_conversation_id"]
            .as_str()
            .filter(|id| valid_thread(id))
            .ok_or("Missing or invalid DM conversation ID.")?;
        let sender = event["sender_id"]
            .as_str()
            .filter(|id| numeric(id))
            .ok_or("Missing DM sender.")?;
        let message = Message {
            author: if sender == own_id {
                "You".into()
            } else {
                name(sender)
            },
            date: event["created_at"].as_str().unwrap_or_default().into(),
            text: event["text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("[Non-text message]")
                .into(),
        };
        if let Some(thread) = inbox.iter_mut().find(|c| c.id == id) {
            thread.messages.push(message);
        } else {
            // Never infer a group's recipient from its last sender.
            let title = match id.split_once('-') {
                Some((a, b)) if a == own_id => name(b),
                Some((a, b)) if b == own_id => name(a),
                _ => format!("Group {id}"),
            };
            inbox.push(Conversation {
                id: id.into(),
                title,
                messages: vec![message],
            });
        }
    }
    // The global feed is newest first; keep that thread order but read each chat top-down.
    for thread in &mut inbox {
        thread.messages.reverse();
    }
    Ok(inbox)
}

#[derive(Default)]
pub struct Messages {
    inbox: Vec<Conversation>,
    selected: Option<String>,
    recipient: String,
    drafts: HashMap<Target, String>,
    error: Option<String>,
    loaded: bool,
}

impl Messages {
    pub fn apply(&mut self, result: Result<Update, String>) {
        self.error = None;
        match result {
            Err(error) => self.error = Some(error),
            Ok(Update::Inbox(inbox)) => {
                self.inbox = inbox;
                self.loaded = true;
                self.selected = self
                    .selected
                    .take()
                    .filter(|id| self.inbox.iter().any(|c| &c.id == id));
            }
            Ok(Update::Sent { to, id, text }) => {
                if self.drafts.get(&to) == Some(&text) {
                    self.drafts.remove(&to);
                }
                let mut thread = if let Some(i) = self.inbox.iter().position(|c| c.id == id) {
                    self.inbox.remove(i)
                } else {
                    let title = match &to {
                        Target::Handle(name) => format!("@{name}"),
                        Target::Conversation(id) => format!("Conversation {id}"),
                    };
                    Conversation {
                        id: id.clone(),
                        title,
                        messages: vec![],
                    }
                };
                thread.messages.push(Message {
                    author: "You".into(),
                    date: "Sent".into(),
                    text,
                });
                self.inbox.insert(0, thread);
                self.selected = Some(id);
                if matches!(to, Target::Handle(_)) {
                    self.recipient.clear();
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, me: &Profile, busy: bool) -> Option<Request> {
        let mut request = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Messages");
            ui.colored_label(theme::ACCENT, format!("Sending as @{}", me.handle));
            let refresh = if self.loaded {
                "Refresh inbox"
            } else {
                "Load inbox"
            };
            if ui.add_enabled(!busy, egui::Button::new(refresh)).clicked() {
                request = Some(Request::Inbox);
            }
            if busy {
                ui.label("Working…");
            }
        });
        ui.colored_label(
            theme::DIM,
            "Legacy DMs only · Latest 100 messages within 30 days · No encrypted X Chat",
        );
        if let Some(error) = &self.error {
            ui.colored_label(theme::ACCENT, format!("Messages: {error}"));
        }
        if self.loaded && self.inbox.is_empty() {
            ui.label("No recent direct messages.");
        }
        egui::ScrollArea::vertical()
            .id_salt(("dm-list", &me.id))
            .max_height(140.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new("New message").selected(self.selected.is_none()),
                        )
                        .clicked()
                    {
                        self.selected = None;
                    }
                    for thread in &self.inbox {
                        let active = self.selected.as_ref() == Some(&thread.id);
                        if ui
                            .add_enabled(!busy, egui::Button::new(&thread.title).selected(active))
                            .clicked()
                        {
                            self.selected = Some(thread.id.clone());
                        }
                    }
                });
            });
        ui.separator();
        let (to, title) = if let Some(thread) = self
            .inbox
            .iter()
            .find(|c| Some(&c.id) == self.selected.as_ref())
        {
            ui.strong(&thread.title);
            egui::ScrollArea::vertical()
                .id_salt(("dm-history", &me.id, &thread.id))
                .stick_to_bottom(true)
                .max_height((ui.available_height() - 190.0).clamp(140.0, 480.0))
                .show(ui, |ui| {
                    for message in &thread.messages {
                        ui.colored_label(
                            theme::DIM,
                            format!("{}  ·  {}", message.author, message.date),
                        );
                        ui.label(&message.text);
                        ui.add_space(6.0);
                    }
                });
            (
                Target::Conversation(thread.id.clone()),
                thread.title.clone(),
            )
        } else {
            let label = ui.label("Recipient");
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.recipient)
                    .id_salt(("dm-recipient", &me.id))
                    .hint_text("@handle"),
            )
            .labelled_by(label.id);
            let input = self.recipient.trim();
            let handle = input.strip_prefix('@').unwrap_or(input);
            if !valid_handle(handle) {
                if !input.is_empty() {
                    ui.label("Use 1–15 letters, digits or underscores after @.");
                }
                return request;
            }
            (
                Target::Handle(handle.to_ascii_lowercase()),
                format!("@{handle}"),
            )
        };
        let label = ui.label(format!("Message to {title}"));
        let draft = self.drafts.entry(to.clone()).or_default();
        ui.add_enabled(
            !busy,
            egui::TextEdit::multiline(draft)
                .id_salt(("dm-draft", &me.id, &to))
                .desired_width(f32::INFINITY)
                .desired_rows(3),
        )
        .labelled_by(label.id);
        let send = ui.add_enabled(
            !busy && !draft.trim().is_empty(),
            egui::Button::new(format!("Send to {title}")),
        );
        if send.clicked() {
            return Some(Request::Send {
                to,
                text: draft.clone(),
            });
        }
        if draft.is_empty() {
            self.drafts.remove(&to);
        }
        request
    }

    pub fn simulate(&mut self, me: &Profile, request: Request) {
        let update = match request {
            Request::Inbox if !self.loaded => {
                let fixture = json!({"data": [
                    {"dm_conversation_id":format!("{}-202", me.id), "sender_id":"202", "text":"Did you see the new sketches?", "created_at":"Today"},
                    {"dm_conversation_id":format!("{}-203", me.id), "sender_id":"203", "text":"The print is ready!", "created_at":"Yesterday"}
                ], "includes":{"users":[{"id":"202","username":"sample_friend"},{"id":"203","username":"sample_artist"}]}});
                parse_inbox(&fixture, &me.id).map(Update::Inbox)
            }
            Request::Inbox => {
                self.error = None;
                return;
            }
            Request::Send { to, text } => {
                let id = match &to {
                    Target::Conversation(id) => id.clone(),
                    Target::Handle(name) => self
                        .inbox
                        .iter()
                        .find(|c| c.title.eq_ignore_ascii_case(&format!("@{name}")))
                        .map_or_else(|| format!("sample:{name}"), |c| c.id.clone()),
                };
                Ok(Update::Sent { to, id, text })
            }
        };
        self.apply(update);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Profile {
        Profile {
            id: "101".into(),
            handle: "sample_self".into(),
            ..Default::default()
        }
    }

    #[test]
    fn newest_first_feed_keeps_groups_separate_and_orders_replies() {
        let response = json!({"data":[
            {"dm_conversation_id":"101-202","sender_id":"101","text":"reply"},
            {"dm_conversation_id":"303","sender_id":"202"},
            {"dm_conversation_id":"101-202","sender_id":"202","text":"hello"}
        ],"includes":{"users":[{"id":"202","username":"friend"}]}});
        let inbox = parse_inbox(&response, "101").unwrap();
        assert_eq!(inbox[0].title, "@friend");
        assert_eq!(inbox[0].messages[0].text, "hello");
        assert_eq!(inbox[0].messages[1].author, "You");
        assert_eq!(inbox[1].title, "Group 303");
        assert!(parse_inbox(&json!({"errors":[{}]}), "101").is_err());
        assert!(!valid_thread("1-2?extra"));
    }

    #[test]
    fn failure_preserves_draft_then_local_send_survives_refresh() {
        let mut state = Messages::default();
        state.simulate(&me(), Request::Inbox);
        let to = Target::Handle("sample_neighbor".into());
        let text = "hello".to_owned();
        state.drafts.insert(to.clone(), text.clone());
        state.apply(Err("Unavailable".into()));
        assert_eq!(state.drafts[&to], text);
        state.simulate(&me(), Request::Send { to, text });
        assert!(state.drafts.is_empty());
        let to = Target::Conversation(state.selected.clone().unwrap());
        state.simulate(
            &me(),
            Request::Send {
                to,
                text: "https://example.com".into(),
            },
        );
        state.simulate(&me(), Request::Inbox);
        assert_eq!(state.inbox.len(), 3);
        assert_eq!(state.inbox[0].messages.len(), 2);
        let output = egui::Context::default().run_ui(Default::default(), |ui| {
            assert!(state.show(ui, &me(), false).is_none());
        });
        assert!(output.platform_output.commands.is_empty());
        output.drop_without_applying_deltas();
    }
}
