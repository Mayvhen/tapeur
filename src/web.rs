//! Public links only. The browser owns sign-in and the final confirmation.
use crate::{Command, PostKind, Reaction, Tapeur, social::check_id};
use url::Url;

pub enum Destination<'a> {
    Home,
    Messages,
    Compose(&'a PostKind, &'a str),
    React(&'a str, Reaction, bool),
}

impl Destination<'_> {
    fn url(self) -> Result<String, String> {
        let mut url = Url::parse("https://x.com/").unwrap();
        match self {
            Self::Home => url.set_path("home"),
            Self::Messages => url.set_path("messages"),
            Self::Compose(kind, text) => {
                url.set_path("intent/tweet");
                if !text.is_empty() {
                    url.query_pairs_mut().append_pair("text", text);
                }
                match kind {
                    PostKind::New => (),
                    PostKind::Reply(id) => {
                        check_id(id)?;
                        url.query_pairs_mut().append_pair("in_reply_to", id);
                    }
                    PostKind::Quote(id) => {
                        check_id(id)?;
                        url.query_pairs_mut()
                            .append_pair("url", &format!("https://x.com/i/status/{id}"));
                    }
                }
            }
            Self::React(id, reaction, on) => {
                check_id(id)?;
                if on {
                    url.set_path(match reaction {
                        Reaction::Like => "intent/like",
                        Reaction::Repost => "intent/retweet",
                    });
                    url.query_pairs_mut().append_pair("tweet_id", id);
                } else {
                    url.set_path(&format!("i/status/{id}"));
                }
            }
        }
        if url.as_str().len() > 8192 {
            return Err("Draft too long for a browser link. Shorten it or copy it to X.".into());
        }
        Ok(url.into())
    }
}

// Only use the numeric ID from a pasted link. Never launch the pasted URL itself.
fn post_id(input: &str) -> Option<String> {
    let url = Url::parse(input.trim()).ok()?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str()?,
            "x.com" | "www.x.com" | "twitter.com" | "www.twitter.com"
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let (author, id) = path.strip_prefix('/')?.split_once("/status/")?;
    if !crate::api::valid_handle(author) && author != "i/web" {
        return None;
    }
    check_id(id).ok()?;
    Some(id.to_owned())
}

impl Tapeur {
    pub fn browser_home(&mut self, ui: &mut eframe::egui::Ui) {
        use eframe::egui;
        ui.heading(if self.workspace.external {
            "Browser mode"
        } else {
            "X in Tapeur"
        });
        ui.label("Draft here, then confirm on X. No developer credits needed.");
        if !self.workspace.external {
            self.web_sign_in(ui);
        }
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Write a post").clicked() {
                    self.start_compose(PostKind::New, None);
                }
                if ui
                    .button(if self.workspace.external {
                        "Open X in browser"
                    } else {
                        "Open X in Tapeur"
                    })
                    .clicked()
                {
                    self.browser_action(Destination::Home);
                }
            });
            ui.add_space(16.);
            let label = ui.label("Paste a post link to interact");
            ui.add(
                egui::TextEdit::singleline(&mut self.workspace.post_link)
                    .desired_width(520.)
                    .hint_text("https://x.com/username/status/…"),
            )
            .labelled_by(label.id);
            if let Some(id) = post_id(&self.workspace.post_link) {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Reply").clicked() {
                        self.start_compose(PostKind::Reply(id.clone()), None);
                    }
                    if ui.button("Quote with link").clicked() {
                        self.start_compose(PostKind::Quote(id.clone()), None);
                    }
                    for (title, kind) in [
                        ("Like on X", Reaction::Like),
                        ("Repost on X", Reaction::Repost),
                    ] {
                        if ui.button(title).clicked() {
                            self.browser_action(Destination::React(&id, kind, true));
                        }
                    }
                });
            } else if !self.workspace.post_link.trim().is_empty() {
                ui.colored_label(
                    crate::theme::DIM,
                    "Use the full X or Twitter link to a single post.",
                );
            }
        });
    }

    pub fn browser_action(&mut self, destination: Destination<'_>) {
        if let Err(error) = self.open_web(destination) {
            self.workspace.notice = error;
        }
    }

    pub fn open_web(&mut self, destination: Destination<'_>) -> Result<(), String> {
        if self.sample || self.busy || self.workspace.active.is_some() {
            return Err("Browser actions are unavailable in this mode.".into());
        }
        let url = destination.url()?;
        self.tx
            .send(if self.workspace.external {
                Command::Browser(url)
            } else {
                Command::XWindow(url, self.remember_web)
            })
            .map_err(|_| "Could not open X. Restart Tapeur.")?;
        self.busy = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pasted_links_only_supply_the_post_id() {
        for link in [
            "https://x.com/alice/status/123?s=20",
            "https://twitter.com/i/web/status/123/",
            "https://x.com/i/status/123#fragment",
        ] {
            assert_eq!(post_id(link).as_deref(), Some("123"));
        }
        for link in [
            "https://x.com.example.org/alice/status/123",
            "https://user@x.com/alice/status/123",
            "https://x.com/alice/status/123/extra",
            "https://x.com/a/status/bad",
            "http://x.com/a/status/1",
        ] {
            assert_eq!(post_id(link), None);
        }
    }
    #[test]
    fn browser_links_keep_drafts_and_targets_separate() {
        let text = "🏳️‍⚧️ &in_reply_to=99 + #hello\n100%";
        let link = Destination::Compose(&PostKind::Reply("42".into()), text)
            .url()
            .unwrap();
        let url = Url::parse(&link).unwrap();
        assert_eq!(url.host_str(), Some("x.com"));
        assert_eq!(url.path(), "/intent/tweet");
        let pairs: Vec<_> = url.query_pairs().collect();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].1, text);
        assert_eq!(pairs[1].1, "42");
        let quote = Destination::Compose(&PostKind::Quote("123".into()), "")
            .url()
            .unwrap();
        assert_eq!(
            Url::parse(&quote).unwrap().query_pairs().next().unwrap().1,
            "https://x.com/i/status/123"
        );
        assert_eq!(
            Destination::React("1", Reaction::Like, true).url().unwrap(),
            "https://x.com/intent/like?tweet_id=1"
        );
        assert_eq!(
            Destination::React("2", Reaction::Repost, true)
                .url()
                .unwrap(),
            "https://x.com/intent/retweet?tweet_id=2"
        );
        assert_eq!(
            Destination::React("2", Reaction::Repost, false)
                .url()
                .unwrap(),
            "https://x.com/i/status/2"
        );
        assert!(
            Destination::React("../bad", Reaction::Like, false)
                .url()
                .is_err()
        );
        assert!(
            Destination::Compose(&PostKind::Reply("".into()), "hi")
                .url()
                .is_err()
        );
    }
}
