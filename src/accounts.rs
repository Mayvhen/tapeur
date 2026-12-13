use crate::{
    Command, ProfileTab, Tapeur, View,
    api::{self, Post, Profile},
    composer, media, messages, oauth, sample,
    social::{self, Draft, PostKind, Reaction},
    theme, timeline,
};
use eframe::egui;
use egui::{Button, vec2};

pub enum Change {
    Restore,
    Add(String),
    Switch(String),
    Remove(String),
}
pub struct Roster {
    pub people: Vec<Profile>,
    pub active: Option<String>,
    pub client_id: String,
}
pub enum Work {
    Read(String, String, Option<String>),
    Publish(Draft),
    React(String, Reaction, bool),
    Mail(messages::Request),
}
pub enum Done {
    Read(bool, Result<api::Page, String>),
    Publish(Draft, Result<String, String>),
    React(String, Reaction, bool, Result<(), String>),
    Mail(Result<messages::Update, String>),
}

pub fn change(
    accounts: &mut oauth::Accounts,
    change: Change,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Roster, String> {
    match change {
        Change::Restore => accounts.restore()?,
        Change::Add(client) => accounts.add(&client, cancel)?,
        Change::Switch(id) => accounts.switch(&id)?,
        Change::Remove(id) => accounts.remove(&id)?,
    }
    Ok(Roster {
        people: accounts.profiles(),
        active: accounts.active(),
        client_id: accounts.client_id(),
    })
}

pub fn run(accounts: &mut oauth::Accounts, id: &str, work: Work) -> Done {
    let auth = accounts.token(id).and_then(|token| {
        let me = accounts
            .profiles()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or("Account no longer available.")?;
        Ok((token, me))
    });
    match work {
        Work::Read(kind, query, cursor) => Done::Read(
            cursor.is_some(),
            auth.and_then(|(token, me)| {
                timeline::feed(&token, &me, &kind, &query, cursor.as_deref())
            }),
        ),
        Work::React(post, kind, on) => {
            let result = auth.and_then(|(token, _)| social::react(&token, id, &post, kind, on));
            Done::React(post, kind, on, result)
        }
        Work::Publish(draft) => {
            let result = auth.and_then(|(token, _)| social::publish(&token, &draft));
            Done::Publish(draft, result)
        }
        Work::Mail(request) => {
            Done::Mail(auth.and_then(|(token, me)| messages::run(&token, &me, request)))
        }
    }
}

#[derive(Default)]
pub struct Workspace {
    pub people: Vec<Profile>,
    pub active: Option<String>,
    allow_api: bool,
    pub external: bool,
    pub windows_started: bool,
    confirm_reset: bool,
    pub reader: Option<Profile>,
    pub composer: Option<composer::Composer>,
    pub inbox: messages::Messages,
    pub suggestions: crate::suggestions::Suggestions,
    pub notice: String,
    pub post_link: String,
    pub fetching: bool,
    pub pending_reaction: Option<(String, bool)>,
    pub prefix: usize,
    client_id: String,
    removing: Option<String>,
    error: Option<String>,
    // The API does not include viewer flags on every timeline. Remember only confirmed actions.
    reactions: std::collections::HashMap<String, (Option<bool>, Option<bool>)>,
    demo_posts: Vec<Post>,
}
impl Workspace {
    pub fn sample() -> Self {
        let people = vec![
            *sample::profile_tab_page(None, "posts").profile.unwrap(),
            *sample::profile_tab_page(Some("sample_artist"), "posts")
                .profile
                .unwrap(),
        ];
        Self {
            active: Some(people[0].id.clone()),
            people,
            ..Default::default()
        }
    }
    pub fn window_result(&mut self, opened: bool) {
        self.windows_started = opened;
        let msg = if opened {
            "Check your account and finish in the Tapeur X window."
        } else {
            "Could not open X. Try the external browser in Account settings."
        };
        if self.composer.is_some() {
            self.error = Some(msg.into());
        } else {
            self.notice = msg.into();
        }
    }
    pub fn browser_result(&mut self, opened: bool) {
        let message = if opened {
            "Check the active account and finish in your browser."
        } else {
            "Could not open X. Check your default browser and try again."
        };
        if self.composer.is_some() {
            self.error = Some(message.into());
        } else {
            self.notice = message.into();
        }
    }
    pub fn me(&self) -> Option<&Profile> {
        let id = self.active.as_ref()?;
        self.people.iter().find(|p| &p.id == id)
    }
    pub fn decorate(&self, posts: &mut [Post]) {
        if self.reactions.is_empty() {
            return;
        }
        for p in posts {
            if let Some(&(like, repost)) = self.reactions.get(&p.id) {
                if let Some(on) = like {
                    p.liked = on;
                }
                if let Some(on) = repost {
                    p.reposted = on;
                }
            }
            if let Some(q) = &mut p.quote {
                self.decorate(std::slice::from_mut(q));
            }
            if let Some(parent) = &mut p.reply_parent
                && self.reactions.contains_key(&parent.id)
            {
                self.decorate(std::slice::from_mut(std::sync::Arc::make_mut(parent)));
            }
        }
    }
    pub fn demo(&self, view: View, query: &str, tab: ProfileTab, post_id: &str) -> api::Page {
        let me = self.me().map_or(sample::OWN_HANDLE, |p| p.handle.as_str());
        let mut page = match view {
            View::Profile => sample::profile_tab_page(Some(me), tab.suffix()),
            View::UserProfile => sample::profile_tab_page(Some(query), tab.suffix()),
            View::Post => sample::thread(post_id),
            _ => sample::page(false),
        };
        if view == View::Post {
            if let Some(post) = self.demo_posts.iter().find(|p| p.id == post_id) {
                page.posts = vec![post.clone()];
            }
            page.posts.extend(
                self.demo_posts
                    .iter()
                    .filter(|p| p.reply_to_id.as_deref() == Some(post_id))
                    .cloned(),
            );
        } else if matches!(view, View::Home | View::Following)
            || page.profile.as_ref().is_some_and(|p| p.handle == me)
        {
            let mut posts = self.demo_posts.clone();
            if page.profile.is_some() {
                api::profile_filter(&mut posts, me, tab.suffix());
            }
            page.posts.splice(..0, posts);
        }
        self.decorate(&mut page.posts);
        page
    }
}

fn identity(
    ui: &mut egui::Ui,
    media: &mut media::MediaUi,
    person: &Profile,
    active: bool,
    footer: bool,
) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 60.), egui::Sense::click());
    let p = ui.painter().clone();
    let fill = if r.hovered() || r.has_focus() {
        theme::RAISED
    } else {
        theme::SURFACE
    };
    p.rect_filled(rect, 10, fill);
    if r.has_focus() {
        p.rect_stroke(
            rect,
            10,
            egui::Stroke::new(1., theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    let avatar = egui::Rect::from_min_size(rect.min + vec2(8., 8.), vec2(44., 44.));
    media.paint(ui, avatar, person.avatar.as_deref(), true);
    let name = crate::text_links::single_line(ui, &person.name, 15., rect.width() - 98.);
    p.galley(rect.min + vec2(62., 9.), name, theme::TEXT);
    p.text(
        rect.min + vec2(62., 32.),
        egui::Align2::LEFT_TOP,
        format!("@{}", person.handle),
        egui::FontId::proportional(14.),
        theme::ACCENT,
    );
    let end = rect.right_center() - vec2(20., 0.);
    if footer {
        for x in [-5., 0., 5.] {
            p.circle_filled(end + vec2(x, 0.), 1.6, theme::TEXT);
        }
    } else if active {
        p.add(egui::Shape::line(
            vec![
                end + vec2(-6., 0.),
                end + vec2(-2., 4.),
                end + vec2(6., -5.),
            ],
            egui::Stroke::new(2., theme::ACCENT),
        ));
    }
    r.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            active,
            format!("{} @{}", person.name, person.handle),
        )
    });
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl Tapeur {
    pub fn switcher(&mut self, ui: &mut egui::Ui) {
        let Some(person) = self.workspace.me().or(self.workspace.reader.as_ref()) else {
            if ui
                .add_enabled(
                    !self.busy,
                    Button::new(if self.connected {
                        "Reader mode · Account"
                    } else {
                        "Connect account"
                    })
                    .min_size(vec2(ui.available_width(), 48.)),
                )
                .clicked()
            {
                self.navigate(View::Account);
            }
            return;
        };
        let r = identity(ui, &mut self.media, person, true, true)
            .on_hover_text("Switch or manage accounts");
        if self.busy || !ui.is_enabled() {
            return;
        }
        egui::Popup::from_toggle_button_response(&r)
            .align(egui::RectAlign::TOP_START)
            .width(r.rect.width())
            .show(|ui| {
                ui.set_width(r.rect.width() - 16.);
                ui.strong("Switch account");
                let mut switch = None;
                egui::ScrollArea::vertical()
                    .max_height(240.)
                    .show(ui, |ui| {
                        for p in &self.workspace.people {
                            let active = self.workspace.active.as_ref() == Some(&p.id);
                            if identity(ui, &mut self.media, p, active, false).clicked() && !active
                            {
                                switch = Some(p.id.clone());
                            }
                        }
                    });
                if let Some(id) = switch {
                    ui.close();
                    self.switch_accounts(Change::Switch(id));
                }
                ui.separator();
                if ui.button("Add or manage accounts").clicked() {
                    ui.close();
                    self.navigate(View::Account);
                }
                if !self.sample
                    && let Some(me) = self.workspace.me()
                    && ui.button(format!("Sign out @{}…", me.handle)).clicked()
                {
                    self.workspace.removing = Some(me.id.clone());
                    ui.close();
                    self.navigate(View::Account);
                }
            });
    }
    pub fn switch_accounts(&mut self, change: Change) {
        if self.busy || self.workspace.composer.is_some() {
            return;
        }
        if self.sample {
            if let Change::Switch(id) = change
                && self.workspace.people.iter().any(|p| p.id == id)
            {
                let people = self.workspace.people.clone();
                self.activate(Roster {
                    people,
                    active: Some(id),
                    client_id: String::new(),
                });
            }
            return;
        }
        if !self.workspace.allow_api {
            return;
        }
        self.workspace.notice.clear();
        self.signing_in = matches!(change, Change::Add(_));
        self.login_cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.busy = true;
        let _ = self.tx.send(Command::Accounts(change));
    }
    pub fn activate(&mut self, roster: Roster) {
        self.media.clear();
        self.history.clear();
        self.future.clear();
        self.posts.clear();
        self.cursor = None;
        self.query.clear();
        self.search_draft.clear();
        self.profile_handle.clear();
        self.post_id.clear();
        self.session.clear();
        self.storage_message.clear();
        self.message.clear();
        self.save_warning = None;
        self.profile = None;
        self.profile_tab = ProfileTab::Posts;
        self.scroll = 0.;
        self.scroll_to = Some(0.);
        self.last_auto = None;
        self.auto_paused = false;
        self.retry_available = false;
        self.verified = false;
        self.workspace = Workspace {
            allow_api: self.workspace.allow_api,
            people: roster.people,
            active: roster.active,
            client_id: roster.client_id,
            ..Default::default()
        };
        self.connected = self.workspace.me().is_some();
        if self.connected {
            self.view = View::Home;
            self.load(false);
        } else {
            self.view = View::Account;
        }
    }
    pub fn web_sign_in(&mut self, ui: &mut egui::Ui) {
        ui.label(
            "X in Tapeur has its own sign-in, separate from the reader and your regular browser.",
        );
        ui.add_enabled_ui(!self.busy,|ui|{
            if self.remember_web {
                ui.label("Using the saved X profile on this device.");
            }else{
                ui.label("Enable before signing in to reopen X Home automatically at launch. Website data is saved on disk outside the keyring.");
            }
            if self.workspace.confirm_reset {
                ui.label("This closes the X window and clears its local data. Unsaved edits will be lost.");
                if ui.button("Clear X sign-in and close window").clicked(){
                    self.workspace.confirm_reset=false;
                    self.busy=self.tx.send(Command::SetWebProfile(self.remember_web.then_some(false))).is_ok();
                }
                if ui.button("Cancel").clicked(){self.workspace.confirm_reset=false;}
            }else if self.remember_web || self.workspace.windows_started {
                if ui.button(if self.remember_web {"Forget saved X sign-in…"}else{"Clear temporary X sign-in…"}).clicked(){self.workspace.confirm_reset=true;}
                if !self.remember_web {ui.label("Clear your temporary sign-in first to switch to a saved profile.");}
            }else if ui.button("Remember X on this device").clicked(){
                self.busy=self.tx.send(Command::SetWebProfile(Some(true))).is_ok();
            }
        });
    }
    pub fn account_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Accounts");
        for person in self.workspace.people.clone() {
            ui.horizontal_wrapped(|ui| {
                if person.id == self.workspace.active.as_deref().unwrap_or_default() {
                    ui.colored_label(theme::ACCENT, format!("Active · @{}", person.handle));
                } else if ui
                    .add_enabled(
                        !self.busy,
                        Button::new(format!("Switch to @{}", person.handle)),
                    )
                    .clicked()
                {
                    self.switch_accounts(Change::Switch(person.id.clone()));
                }
                if self.sample {
                    return;
                }
                if self.workspace.removing.as_ref() == Some(&person.id) {
                    if ui
                        .add_enabled(
                            !self.busy,
                            Button::new(format!("Forget @{} on this device?", person.handle)),
                        )
                        .clicked()
                    {
                        self.workspace.removing = None;
                        self.switch_accounts(Change::Remove(person.id));
                    }
                    if ui.button("Cancel").clicked() {
                        self.workspace.removing = None;
                    }
                } else if ui
                    .add_enabled(!self.busy, Button::new("Sign out"))
                    .clicked()
                {
                    self.workspace.removing = Some(person.id);
                }
            });
        }
        if self.sample {
            return;
        }
        ui.add_space(12.);
        if self.workspace.active.is_none() {
            ui.heading("X windows · No API credits");
            ui.label("Check the active account in the X window before confirming.");
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.checkbox(
                    &mut self.workspace.external,
                    "Use my external browser instead for this run",
                );
            });
            self.web_sign_in(ui);
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.checkbox(
                    &mut self.workspace.allow_api,
                    "Enable potentially billable X API features for this run",
                );
            });
            if self.workspace.windows_started && self.workspace.allow_api {
                ui.label("Connecting an API account closes all Tapeur X windows. Finish any edits first.");
            }
            if !self.workspace.allow_api {
                return;
            }
        }
        ui.heading("Add an X account");
        ui.label("Use a Native App with read, write and direct message access. X may charge your developer project for reads and writes. Quote posts require Enterprise access.");
        ui.label("Register this callback URL:");
        ui.monospace(crate::oauth::REDIRECT);
        let label = ui.label("Public OAuth 2.0 Client ID (never enter a client secret)");
        ui.add_enabled(
            !self.busy,
            egui::TextEdit::singleline(&mut self.workspace.client_id).desired_width(420.),
        )
        .labelled_by(label.id);
        if ui
            .add_enabled(
                !self.busy && !self.workspace.client_id.trim().is_empty(),
                Button::new("Authorize in browser"),
            )
            .clicked()
        {
            self.switch_accounts(Change::Add(self.workspace.client_id.clone()));
        }
        ui.label("Choose the intended account on X. Tapeur stores authorizations in your desktop keyring. Switching clears this window’s drafts and private messages.");
        if self.workspace.active.is_none()
            && ui
                .add_enabled(!self.busy, Button::new("Restore authorized accounts"))
                .clicked()
        {
            self.switch_accounts(Change::Restore);
        }
    }
    pub fn start_compose(&mut self, kind: PostKind, target: Option<&Post>) {
        if self.busy || self.workspace.composer.is_some() {
            return;
        }
        self.workspace.error = if !self.sample
            && self.workspace.active.is_some()
            && matches!(kind, PostKind::Quote(_))
        {
            Some("X requires Enterprise access for quote posts.".into())
        } else {
            None
        };
        self.workspace.composer = Some(composer::Composer::new(kind, target));
    }
    pub fn show_composer(&mut self, ctx: &egui::Context) {
        let Some(composer) = &mut self.workspace.composer else {
            return;
        };
        let handle = self
            .workspace
            .people
            .iter()
            .find(|p| self.workspace.active.as_ref() == Some(&p.id))
            .map(|p| p.handle.as_str());
        if handle.is_none() && (self.sample || self.workspace.active.is_some()) {
            return;
        }
        match composer.show(ctx, handle, self.busy, self.workspace.error.as_deref()) {
            Some(composer::Action::Close) if !self.busy => {
                self.workspace.composer = None;
                self.workspace.error = None;
            }
            Some(composer::Action::Send(draft)) if !self.busy && handle.is_none() => {
                self.workspace.error = self
                    .open_web(crate::web::Destination::Compose(&draft.kind, &draft.text))
                    .err();
            }
            Some(composer::Action::Send(draft)) if !self.busy => {
                self.workspace.error = None;
                self.dispatch(Work::Publish(draft));
            }
            _ => (),
        }
    }
    pub fn dispatch(&mut self, work: Work) {
        if self.busy {
            return;
        }
        let Some(me) = self.workspace.me().cloned() else {
            self.navigate(View::Account);
            self.workspace.notice = "Connect an account to use this action.".into();
            return;
        };
        if !matches!(work, Work::Read(_, _, Some(_))) {
            self.workspace.notice.clear();
        }
        if self.sample {
            match work {
                Work::Mail(request) => self.workspace.inbox.simulate(&me, request),
                Work::Publish(draft) => self.completed(Done::Publish(
                    draft,
                    Ok(format!("{}", 10000 + self.workspace.demo_posts.len())),
                )),
                Work::React(post, kind, on) => self.completed(Done::React(post, kind, on, Ok(()))),
                Work::Read(..) => unreachable!("sample loads use local pages"),
            }
        } else {
            self.busy = true;
            if self.tx.send(Command::Authorized(me.id, work)).is_err() {
                self.busy = false;
                self.workspace.notice = "Worker unavailable. Restart Tapeur.".into();
            }
        }
    }
    pub fn completed(&mut self, done: Done) {
        self.busy = false;
        match done {
            Done::Read(more, page) => self.receive_page(more, page),
            Done::Mail(result) => self.workspace.inbox.apply(result),
            Done::React(id, kind, on, result) => {
                if let Err(e) = result {
                    self.workspace.notice = e;
                    return;
                }
                let values = self.workspace.reactions.entry(id.clone()).or_default();
                match kind {
                    Reaction::Like => values.0 = Some(on),
                    Reaction::Repost => values.1 = Some(on),
                }
                self.update_posts(&id, |p| {
                    let (flag, count) = match kind {
                        Reaction::Like => (&mut p.liked, &mut p.likes),
                        Reaction::Repost => (&mut p.reposted, &mut p.reposts),
                    };
                    if *flag != on {
                        *flag = on;
                        *count = if on {
                            count.saturating_add(1)
                        } else {
                            count.saturating_sub(1)
                        };
                    }
                });
                self.workspace.notice = match (kind, on) {
                    (Reaction::Like, true) => "Liked",
                    (Reaction::Like, false) => "Like removed",
                    (Reaction::Repost, true) => "Reposted",
                    (Reaction::Repost, false) => "Repost undone",
                }
                .into();
            }
            Done::Publish(draft, result) => match result {
                Err(error) => self.workspace.error = Some(error),
                Ok(id) => {
                    self.workspace.composer = None;
                    self.workspace.error = None;
                    self.workspace.notice = if self.sample {
                        "Posted locally · Sample only"
                    } else {
                        "Published on X"
                    }
                    .into();
                    let Some(me) = self.workspace.me() else {
                        return;
                    };
                    let mut post = Post {
                        id,
                        text: draft.text,
                        handle: me.handle.clone(),
                        name: me.name.clone(),
                        avatar: me.avatar.clone(),
                        created: "Just now".into(),
                        ..Default::default()
                    };
                    let mut thread = false;
                    match draft.kind {
                        PostKind::Reply(id) => {
                            thread = self.view == View::Post && self.post_id == id;
                            post.reply_to_id = Some(id.clone());
                            self.update_posts(&id, |p| {
                                p.replies = p.replies.saturating_add(1);
                                post.reply_to = Some(p.handle.clone());
                            });
                        }
                        PostKind::Quote(id) => {
                            post.quote = self
                                .posts
                                .iter()
                                .find(|p| p.id == id)
                                .cloned()
                                .map(Box::new)
                        }
                        PostKind::New => (),
                    }
                    if self.sample {
                        if !draft.files.is_empty() {
                            post.text.push_str(&format!(
                                "\n[{} local attachment(s) · sample only]",
                                draft.files.len()
                            ));
                        }
                        if self.workspace.demo_posts.len() == 100 {
                            self.workspace.demo_posts.pop();
                        }
                        self.workspace.demo_posts.insert(0, post.clone());
                    }
                    if thread && (self.sample || draft.files.is_empty()) {
                        self.posts.push(post);
                    } else if self.sample && matches!(self.view, View::Home | View::Following) {
                        self.posts.insert(0, post);
                        self.scroll_to = Some(0.);
                    }
                }
            },
        }
    }
    pub(crate) fn update_posts(&mut self, id: &str, mut apply: impl FnMut(&mut Post)) {
        for posts in std::iter::once(&mut self.posts).chain(
            self.history
                .iter_mut()
                .chain(&mut self.future)
                .map(|page| &mut page.posts),
        ) {
            for post in posts {
                if post.id == id {
                    apply(post);
                }
                if let Some(q) = &mut post.quote
                    && q.id == id
                {
                    apply(q);
                }
                if let Some(parent) = &mut post.reply_parent
                    && parent.id == id
                {
                    apply(std::sync::Arc::make_mut(parent));
                }
            }
        }
    }
}
