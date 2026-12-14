use crate::{Tapeur, View, api, post_card};
use eframe::egui;
use std::collections::HashSet;

impl Tapeur {
    pub fn check_returned_reaction(&mut self, focused: bool) {
        let Some((_, away)) = &mut self.workspace.pending_reaction else {
            return;
        };
        if !focused {
            *away = true;
            return;
        }
        if !*away || self.busy {
            return;
        }
        let (id, _) = self.workspace.pending_reaction.take().unwrap();
        if self.connected && !self.sample && self.workspace.active.is_none() {
            self.busy = self.tx.send(crate::Command::CheckReaction(id)).is_ok();
        }
    }
    pub fn sync_reactions(&mut self, fresh: &api::Post) {
        self.update_posts(&fresh.id, |post| {
            post.likes = fresh.likes;
            post.reposts = fresh.reposts;
            post.replies = fresh.replies;
            if let Some(flag) = fresh.viewer_like {
                post.liked = flag;
                post.viewer_like = Some(flag);
            }
            if let Some(flag) = fresh.viewer_repost {
                post.reposted = flag;
                post.viewer_repost = Some(flag);
            }
        });
    }
    pub fn sync_reader_page(&mut self, page: &api::Page) {
        if self.sample || self.workspace.active.is_some() {
            return;
        }
        for post in &page.posts {
            self.sync_reactions(post);
            if let Some(parent) = post.reply_parent.as_deref() {
                self.sync_reactions(parent);
            }
            if let Some(quote) = post.quote.as_deref() {
                self.sync_reactions(quote);
            }
        }
    }
    pub fn fetch_new(&mut self) {
        if self.busy
            || self.workspace.fetching
            || self.workspace.composer.is_some()
            || self.media.preview_open()
            || !(self.connected || self.sample)
            || matches!(self.view, View::Account | View::Messages | View::Post)
        {
            return;
        }
        self.workspace.notice.clear();
        if self.posts.len() >= 500 && self.scroll > 0. {
            self.workspace.notice = "Back to top to fetch more at the 500-post limit.".into();
            return;
        }
        self.workspace.fetching = !self.posts.is_empty();
        self.load(false);
    }
    pub fn prepend(&mut self, result: Result<api::Page, String>) {
        self.workspace.fetching = false;
        let mut page = match result {
            Ok(page) => page,
            Err(error) => {
                self.auto_paused = true;
                self.workspace.notice = error;
                return;
            }
        };
        self.sync_reader_page(&page);
        self.workspace.decorate(&mut page.posts);
        let existing: HashSet<_> = self.posts.iter().map(|p| p.id.as_str()).collect();
        let mut seen = HashSet::new();
        let latest = self.posts.iter().filter_map(|p| p.created_unix).max();
        let mut fresh = Vec::new();
        let mut overlap = false;
        for p in page.posts {
            if existing.contains(p.id.as_str()) {
                overlap = true;
                continue;
            }
            if !seen.insert(p.id.clone()) {
                continue;
            }
            // Ranked feeds can shuffle older recommendations below the first overlap.
            if let (Some(time), Some(cutoff)) = (p.created_unix, latest) {
                if time < cutoff && p.reposted_by.is_none() {
                    continue;
                }
            } else if overlap {
                continue;
            }
            fresh.push(p);
        }
        let n = fresh.len();
        if n == 0 {
            self.workspace.notice = "You're up to date".into();
            return;
        }
        self.workspace.prefix = n;
        self.posts.splice(..0, fresh);
        self.workspace.notice = format!("{n} new {} above", if n == 1 { "post" } else { "posts" });
        // Never trim the post being read. Allow one extra page at the retention edge.
        if self.posts.len() > 500 && self.scroll == 0. {
            self.posts.truncate(500);
            self.cursor = None;
        }
    }
    pub fn anchor_prefix(&mut self, ui: &mut egui::Ui) {
        let count = std::mem::take(&mut self.workspace.prefix);
        if count == 0 || self.scroll_to == Some(0.) {
            return;
        }
        // Measure the inserted cards before rendering, without scheduling offscreen downloads.
        let mut measure = ui.new_child(egui::UiBuilder::new().id_salt("prepend").invisible());
        measure.set_width(ui.available_width() - 48.);
        measure.set_clip_rect(egui::Rect::NOTHING);
        let start = measure.next_widget_position().y;
        for post in self.posts.iter().take(count) {
            post_card(&mut measure, &mut self.media, post, false, false);
            measure.add_space(12.);
        }
        self.scroll_to = Some(
            self.scroll_to.unwrap_or(self.scroll) + (measure.next_widget_position().y - start),
        );
    }
}
