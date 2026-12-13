mod action_bar;
mod api;
use accounts::{Change, Work, Workspace};
mod accounts;
mod audio;
mod composer;
mod messages;
mod oauth;
mod social;
mod suggestions;
mod timeline;
mod updates;
mod upload;
mod web;
mod x_window;
use social::{PostKind, Reaction};
mod discovery;
mod login;
mod media;
mod navigation;
mod player;
mod sample;
mod session_store;
mod signing;
mod text_links;
mod theme;
use eframe::egui::{self, RichText};
use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum View {
    Home,
    Following,
    Search,
    Bookmarks,
    Profile,
    UserProfile,
    Post,
    Messages,
    Account,
}
impl View {
    fn title(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Following => "Following",
            Self::Search => "Search",
            Self::Bookmarks => "Bookmarks",
            Self::Profile | Self::UserProfile => "Profile",
            Self::Post => "Post",
            Self::Messages => "Messages",
            Self::Account => "Account",
        }
    }
    fn kind(self) -> &'static str {
        match self {
            Self::Following => "following",
            Self::Search => "search",
            Self::Bookmarks => "bookmarks",
            Self::Profile => "me",
            Self::UserProfile => "profile",
            Self::Post => "thread",
            _ => "home",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum ProfileTab {
    #[default]
    Posts,
    Answer,
    Repost,
    Media,
}
impl ProfileTab {
    const ALL: [Self; 4] = [Self::Posts, Self::Answer, Self::Repost, Self::Media];
    fn label(self) -> &'static str {
        match self {
            Self::Posts => "Posts",
            Self::Answer => "Answer",
            Self::Repost => "Repost",
            Self::Media => "Media",
        }
    }
    fn suffix(self) -> &'static str {
        match self {
            Self::Posts => "posts",
            Self::Answer => "answer",
            Self::Repost => "repost",
            Self::Media => "media",
        }
    }
}
enum Command {
    CheckReaction(String),
    Browser(String),
    XWindow(String, bool),
    SetWebProfile(Option<bool>),
    Suggest(String, suggestions::Request),
    Accounts(Change),
    Authorized(String, Work),
    Connect(String),
    Login,
    Restore,
    Remember,
    RetryConnection,
    Disconnect,
    Feed {
        kind: String,
        query: String,
        cursor: Option<String>,
    },
}
struct PageState {
    view: View,
    profile_tab: ProfileTab,
    auto_paused: bool,
    query: String,
    profile_handle: String,
    post_id: String,
    posts: Vec<api::Post>,
    cursor: Option<String>,
    profile: Option<Box<api::Profile>>,
    message: String,
    scroll: f32,
}
enum Event {
    ReactionChecked(Result<Box<api::Post>, String>),
    Browser(bool),
    XWindow(bool),
    WebProfile(Option<bool>, bool),
    Suggested(String, Result<suggestions::Update, String>),
    Accounts(bool, Result<accounts::Roster, String>),
    Authorized(String, Box<accounts::Done>),
    Connected(Result<String, String>),
    LoginFinished,
    RetryAvailable(bool),
    Saved(Result<(), String>),
    Remembered(Result<(), String>),
    NoSavedSession,
    RestoreFailed(String),
    Disconnected(Result<(), String>),
    Feed(bool, Result<api::Page, String>),
}
struct Tapeur {
    tx: Sender<Command>,
    rx: Receiver<Event>,
    workspace: Workspace,
    remember_web: bool,
    view: View,
    profile_tab: ProfileTab,
    auto_paused: bool,
    last_auto: Option<std::time::Instant>,
    page_started: Option<f64>,
    connected: bool,
    busy: bool,
    session: String,
    login_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    signing_in: bool,
    verified: bool,
    retry_available: bool,
    search_draft: String,
    query: String,
    profile_handle: String,
    post_id: String,
    history: Vec<PageState>,
    future: Vec<PageState>,
    scroll: f32,
    scroll_to: Option<f32>,
    posts: Vec<api::Post>,
    cursor: Option<String>,
    message: String,
    profile: Option<Box<api::Profile>>,
    media: media::MediaUi,
    initial_audio: (bool, f64),
    sample: bool,
    save_warning: Option<String>,
    storage_message: String,
}
impl Tapeur {
    fn new(ctx: egui::Context, sample: bool, initial_audio: (bool, f64)) -> Self {
        let mut media = media::MediaUi::new(ctx.clone(), sample);
        media.set_audio(initial_audio.0, initial_audio.1);
        theme::install(&ctx);
        let (tx, commands) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let login_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = login_cancel.clone();
        std::thread::spawn(move || {
            let mut windows = None;
            let mut accounts = oauth::Accounts::default();
            let mut client: Option<api::Client> = None;
            let mut pending: Option<api::Session> = None;
            while let Ok(command) = commands.recv() {
                if sample {
                    continue;
                } // Sample mode cannot invoke login, discovery or authenticated API calls.
                let event = match command {
                    Command::XWindow(url, saved) => {
                        Event::XWindow(x_window::Host::open(&mut windows, &url, saved).is_ok())
                    }
                    Command::SetWebProfile(mode) => {
                        windows = None;
                        Event::WebProfile(mode, mode.is_none_or(x_window::remember))
                    }
                    Command::Browser(url) => {
                        use gtk4::gio;
                        Event::Browser(
                            gio::AppInfo::launch_default_for_uri(
                                &url,
                                None::<&gio::AppLaunchContext>,
                            )
                            .is_ok(),
                        )
                    }
                    Command::Accounts(change) => {
                        let restoring = matches!(change, Change::Restore);
                        let result = accounts::change(&mut accounts, change, &cancel);
                        if result.as_ref().is_ok_and(|r| r.active.is_some()) {
                            windows = None;
                            client = None;
                            pending = None;
                        }
                        Event::Accounts(restoring, result)
                    }
                    Command::Authorized(id, work) => {
                        let done = accounts::run(&mut accounts, &id, work);
                        Event::Authorized(id, Box::new(done))
                    }
                    Command::Suggest(id, request) => {
                        let result = accounts
                            .token(&id)
                            .and_then(|token| suggestions::run(&token, &id, request));
                        Event::Suggested(id, result)
                    }
                    Command::Connect(_)
                    | Command::Login
                    | Command::Restore
                    | Command::RetryConnection => {
                        let remember = matches!(&command, Command::Connect(_) | Command::Login);
                        let session = match command {
                            Command::Connect(input) => {
                                client = None;
                                pending = None;
                                api::Session::parse(&input)
                            }
                            Command::Login => {
                                client = None;
                                pending = None;
                                let result = login::connect(cancel.clone());
                                let _ = events.send(Event::LoginFinished);
                                ctx.request_repaint();
                                result
                            }
                            Command::Restore => match session_store::load() {
                                Ok(Some(session)) => {
                                    let _ = events.send(Event::Saved(Ok(())));
                                    Ok(session)
                                }
                                Ok(None) => {
                                    let _ = events.send(Event::NoSavedSession);
                                    ctx.request_repaint();
                                    continue;
                                }
                                Err(error) => {
                                    let _ = events.send(Event::RestoreFailed(error));
                                    ctx.request_repaint();
                                    continue;
                                }
                            },
                            Command::RetryConnection => pending
                                .clone()
                                .ok_or_else(|| "No pending session. Sign in to X first.".into()),
                            _ => unreachable!(),
                        };
                        Event::Connected(session.and_then(|session| {
                            client = None;
                            pending = Some(session.clone());
                            if remember {
                                let _ = events.send(Event::Saved(session_store::save(&session)));
                                ctx.request_repaint();
                            }
                            let c = api::Client::new(session).map_err(|_| "Session acquired, but X's API setup failed. Retry connection without signing in again.".to_string())?;
                            let status = c.status.clone();
                            client = Some(c);
                            Ok(status)
                        }))
                    }
                    Command::Remember => Event::Remembered(
                        pending
                            .as_ref()
                            .ok_or_else(|| "No session to remember. Sign in to X first.".into())
                            .and_then(session_store::save),
                    ),
                    Command::Disconnect => {
                        windows = None;
                        pending = None;
                        client = None;
                        Event::Disconnected(session_store::clear())
                    }
                    Command::CheckReaction(id) => Event::ReactionChecked(
                        client
                            .as_mut()
                            .ok_or_else(|| "Reader disconnected.".to_owned())
                            .and_then(|c| c.feed("thread", &id, None))
                            .and_then(|page| {
                                page.posts
                                    .into_iter()
                                    .find(|p| p.id == id)
                                    .map(Box::new)
                                    .ok_or_else(|| "Post unavailable.".into())
                            }),
                    ),
                    Command::Feed {
                        kind,
                        query,
                        cursor,
                    } => Event::Feed(
                        cursor.is_some(),
                        client
                            .as_mut()
                            .ok_or_else(|| "Sign in to X first.".to_string())
                            .and_then(|c| c.feed(&kind, &query, cursor.as_deref())),
                    ),
                };
                if matches!(event, Event::Connected(_)) {
                    let _ =
                        events.send(Event::RetryAvailable(client.is_none() && pending.is_some()));
                }
                if events.send(event).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        let mut app = Self {
            tx,
            rx,
            remember_web: !sample && x_window::remembered(),
            workspace: if sample {
                Workspace::sample()
            } else {
                Workspace::default()
            },
            view: View::Home,
            profile_tab: ProfileTab::Posts,
            auto_paused: false,
            last_auto: None,
            page_started: None,
            connected: false,
            busy: false,
            session: String::new(),
            login_cancel,
            signing_in: false,
            verified: false,
            retry_available: false,
            search_draft: String::new(),
            query: String::new(),
            profile_handle: String::new(),
            post_id: String::new(),
            history: Vec::new(),
            future: Vec::new(),
            scroll: 0.0,
            scroll_to: None,
            posts: if sample {
                sample::page(false).posts
            } else {
                vec![]
            },
            cursor: None,
            message: String::new(),
            profile: None,
            media,
            initial_audio,
            sample,
            save_warning: None,
            storage_message: String::new(),
        };
        app.restore_web_on_launch();
        app
    }
    fn restore_web_on_launch(&mut self) {
        // Resume only the opted-in web profile. Never auto-activate a billable account.
        if self.remember_web && !self.sample {
            self.browser_action(web::Destination::Home);
        }
    }
    fn load(&mut self, more: bool) {
        if !self.sample && (!self.connected || self.busy) {
            return;
        }
        if self.view == View::Messages {
            if self.workspace.me().is_some() {
                self.dispatch(Work::Mail(messages::Request::Inbox));
            }
            return;
        }
        if !self.workspace.fetching {
            if !more {
                self.media.stop();
            }
            self.message.clear();
            self.auto_paused = false;
        }
        if self.sample {
            let page = self.workspace.demo(
                self.view,
                &self.profile_handle,
                self.profile_tab,
                &self.post_id,
            );
            if self.workspace.fetching {
                self.prepend(Ok(page));
            } else {
                self.posts = page.posts;
                self.profile = page.profile;
                self.cursor = None;
            }
            return;
        }
        let kind = if matches!(self.view, View::Profile | View::UserProfile) {
            format!(
                "{}_{}",
                if self.view == View::Profile {
                    "me"
                } else {
                    "profile"
                },
                self.profile_tab.suffix()
            )
        } else {
            self.view.kind().into()
        };
        let query = match self.view {
            View::UserProfile => self.profile_handle.clone(),
            View::Post => self.post_id.clone(),
            View::Search => self.query.clone(),
            _ => String::new(),
        };
        let cursor = if more { self.cursor.clone() } else { None };
        if self.workspace.active.is_some() {
            self.dispatch(Work::Read(kind, query, cursor));
        } else {
            self.busy = true;
            let _ = self.tx.send(Command::Feed {
                kind,
                query,
                cursor,
            });
        }
    }
    fn maybe_load_more(&mut self, ctx: &egui::Context, remaining: f32, visible: bool) {
        if self.sample
            || !visible
            || matches!(self.view, View::Account | View::Messages)
            || self.workspace.composer.is_some()
            || self.scroll_to.is_some()
            || self.busy
            || !self.connected
            || self.auto_paused
            || self.cursor.is_none()
            || !self.message.is_empty()
            || self.media.preview_open()
            || remaining > 360.0
        {
            return;
        }
        let wait = std::time::Duration::from_millis(900);
        if let Some(at) = self.last_auto
            && at.elapsed() < wait
        {
            ctx.request_repaint_after(wait.saturating_sub(at.elapsed()));
            return;
        }
        self.last_auto = Some(std::time::Instant::now());
        self.load(true);
    }
    fn change_profile_tab(&mut self, tab: ProfileTab) {
        if self.busy || self.profile_tab == tab {
            return;
        }
        self.media.stop();
        self.profile_tab = tab;
        self.scroll_to = Some(0.0);
        self.posts.clear();
        self.cursor = None;
        self.auto_paused = false;
        self.last_auto = None;
        self.page_started = Some(-1.0);
        self.load(false);
    }
    fn navigate(&mut self, view: View) {
        if self.busy {
            return;
        }
        if view == self.view {
            return;
        }
        self.remember_page();
        self.view = view;
        self.profile_tab = ProfileTab::Posts;
        self.profile_handle.clear();
        self.post_id.clear();
        if (self.sample && view != View::Account) || !matches!(view, View::Account | View::Search) {
            self.load(false);
        }
    }
    fn take_page(&mut self) -> PageState {
        PageState {
            view: self.view,
            profile_tab: self.profile_tab,
            auto_paused: self.auto_paused,
            query: self.query.clone(),
            profile_handle: self.profile_handle.clone(),
            post_id: self.post_id.clone(),
            posts: std::mem::take(&mut self.posts),
            cursor: self.cursor.take(),
            profile: self.profile.take(),
            message: std::mem::take(&mut self.message),
            scroll: self.scroll,
        }
    }
    fn restore_page(&mut self, page: PageState) {
        self.media.stop();
        self.view = page.view;
        self.profile_tab = page.profile_tab;
        self.auto_paused = page.auto_paused;
        self.last_auto = None;
        self.page_started = Some(-1.0);
        self.query = page.query;
        self.search_draft.clone_from(&self.query);
        self.profile_handle = page.profile_handle;
        self.post_id = page.post_id;
        self.posts = page.posts;
        self.cursor = page.cursor;
        self.profile = page.profile;
        self.message = page.message;
        self.scroll = page.scroll;
        self.scroll_to = Some(page.scroll);
    }
    fn remember_page(&mut self) {
        // shortcut: eight cached pages per direction; use a shared post cache for deeper history.
        if self.history.len() == 8 {
            self.history.remove(0);
        }
        let page = self.take_page();
        self.history.push(page);
        self.future.clear();
        self.media.stop();
        self.auto_paused = false;
        self.last_auto = None;
        self.page_started = Some(-1.0);
        self.scroll = 0.0;
        self.scroll_to = Some(0.0);
    }
    fn open_profile(&mut self, handle: String) {
        if self.busy {
            return;
        }
        self.remember_page();
        self.profile_handle = handle;
        self.profile_tab = ProfileTab::Posts;
        self.view = View::UserProfile;
        self.load(false);
    }
    fn open_post(&mut self, post: api::Post) {
        if self.busy || (self.view == View::Post && self.post_id == post.id) {
            return;
        }
        self.remember_page();
        self.post_id = post.id.clone();
        self.posts.push(post);
        self.view = View::Post;
        self.load(false);
    }
    fn open_post_id(&mut self, id: String) {
        if self.busy || (self.view == View::Post && self.post_id == id) {
            return;
        }
        self.remember_page();
        self.post_id = id;
        self.view = View::Post;
        self.load(false);
    }
    fn back(&mut self) {
        if self.media.close_preview() || self.busy {
            return;
        }
        if let Some(page) = self.history.pop() {
            let current = self.take_page();
            if self.future.len() == 8 {
                self.future.remove(0);
            }
            self.future.push(current);
            self.restore_page(page);
        }
    }
    fn forward(&mut self) {
        if self.busy || self.media.preview_open() {
            return;
        }
        if let Some(page) = self.future.pop() {
            let current = self.take_page();
            if self.history.len() == 8 {
                self.history.remove(0);
            }
            self.history.push(current);
            self.restore_page(page);
        }
    }
    fn handle_link(&mut self, ctx: &egui::Context, action: text_links::Action) {
        match action {
            text_links::Action::Profile(handle) => self.open_profile(handle),
            text_links::Action::Url(url) => {
                if !self.sample
                    && let Ok(parsed) = url::Url::parse(&url)
                    && matches!(parsed.scheme(), "http" | "https")
                    && parsed.host_str().is_some()
                    && parsed.username().is_empty()
                    && parsed.password().is_none()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
        }
    }
    fn navigation_input(&mut self, ctx: &egui::Context) {
        let (back, forward) = ctx.input_mut(|input| {
            (
                input.pointer.button_released(egui::PointerButton::Extra1)
                    || input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft),
                input.pointer.button_released(egui::PointerButton::Extra2)
                    || input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight),
            )
        });
        if back {
            self.back();
        } else if forward {
            self.forward();
        }
    }
    fn events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            if matches!(
                event,
                Event::Connected(_)
                    | Event::Feed(_, _)
                    | Event::Remembered(_)
                    | Event::NoSavedSession
                    | Event::RestoreFailed(_)
                    | Event::Disconnected(_)
            ) {
                self.busy = false;
            }
            match event {
                Event::ReactionChecked(result) => {
                    self.busy = false;
                    if self.sample || !self.connected || self.workspace.active.is_some() {
                        continue;
                    }
                    match result {
                        Ok(post) => {
                            self.sync_reactions(&post);
                            self.workspace.notice = "Updated from reader account".into();
                        }
                        Err(error) => {
                            self.auto_paused = true;
                            self.workspace.notice = error;
                        }
                    }
                }
                Event::XWindow(opened) => {
                    if !opened {
                        self.workspace.pending_reaction = None;
                    }
                    self.busy = false;
                    self.workspace.window_result(opened);
                }
                Event::WebProfile(mode, ok) => {
                    self.busy = false;
                    self.workspace.windows_started = false;
                    if ok && let Some(saved) = mode {
                        self.remember_web = saved;
                    }
                    self.workspace.notice = if !ok {
                        "Could not change X storage. Close other Tapeur instances and check permissions."
                    } else if self.remember_web {
                        "Profile ready · Sign in on X"
                    } else {
                        "Local X sign-in cleared"
                    }.into();
                }
                Event::Browser(opened) => {
                    if !opened {
                        self.workspace.pending_reaction = None;
                    }
                    self.busy = false;
                    self.workspace.browser_result(opened);
                }
                Event::Saved(result) | Event::Remembered(result) => match result {
                    Ok(()) => {
                        self.save_warning = None;
                        self.storage_message = "Sign-in remembered in your desktop keyring.".into();
                    }
                    Err(error) => {
                        self.save_warning = Some(format!(
                            "Could not remember the new sign-in. {error} Any previously saved sign-in may still be present; use Sign out to remove it."
                        ));
                        self.storage_message.clear();
                    }
                },
                Event::NoSavedSession => {
                    self.save_warning = None;
                    self.storage_message.clear();
                    self.message =
                        "No saved sign-in. Use Sign in to X once to remember this account.".into();
                }
                Event::RestoreFailed(error) => {
                    self.view = View::Account;
                    self.save_warning =
                        Some(format!("Could not restore your saved sign-in. {error}"));
                    self.message = "You can sign in for this run, restore again after unlocking your keyring, or forget the saved sign-in.".into();
                }
                Event::Disconnected(result) => {
                    self.storage_message.clear();
                    match result {
                        Ok(()) => {
                            self.save_warning = None;
                            self.message =
                                "Signed out. Saved sign-in and loaded feed cleared.".into();
                        }
                        Err(error) => {
                            self.save_warning = Some(format!(
                                "Signed out of this run, but the saved sign-in could not be removed. {error}"
                            ));
                            self.message = "The saved sign-in may still be on this device. Unlock the keyring and use Sign out again.".into();
                        }
                    }
                }
                Event::RetryAvailable(available) => {
                    self.retry_available = available;
                }
                Event::LoginFinished => {
                    self.signing_in = false;
                    self.busy = true;
                    self.message = "Preparing your X session…".into();
                }
                Event::Connected(result) => {
                    self.workspace.reader = None;
                    self.workspace.pending_reaction = None;
                    self.workspace.notice.clear();
                    match result {
                        Ok(status) => {
                            self.media.clear();
                            self.history.clear();
                            self.future.clear();
                            self.post_id.clear();
                            self.scroll_to = Some(0.0);
                            self.profile = None;
                            self.connected = true;
                            self.session.clear();
                            self.posts.clear();
                            self.cursor = None;
                            self.query.clear();
                            self.search_draft.clear();
                            self.profile_handle.clear();
                            self.profile_tab = ProfileTab::Posts;
                            self.auto_paused = false;
                            self.page_started = Some(-1.0);
                            self.verified = false;
                            self.view = View::Home;
                            self.load(false);
                            self.message = status;
                        }
                        Err(e) => {
                            self.media.clear();
                            self.history.clear();
                            self.future.clear();
                            self.post_id.clear();
                            self.profile = None;
                            self.connected = false;
                            self.verified = false;
                            if self.retry_available {
                                self.view = View::Account;
                            }
                            self.posts.clear();
                            self.cursor = None;
                            self.message = e;
                        }
                    }
                }
                Event::Suggested(id, result) => {
                    if self.workspace.active.as_ref() == Some(&id) {
                        self.workspace.suggestions.apply(result);
                    }
                }
                Event::Authorized(id, done) => {
                    if self.workspace.active.as_ref() == Some(&id) {
                        self.completed(*done);
                    }
                }
                Event::Accounts(restoring, result) => {
                    self.busy = false;
                    self.signing_in = false;
                    match result {
                        Ok(roster) if restoring && roster.active.is_none() => {
                            self.workspace.notice = "No authorized accounts saved.".into();
                        }
                        Ok(roster) => self.activate(roster),
                        Err(error) => {
                            if restoring {
                                self.view = View::Account;
                                self.message.clear();
                            }
                            self.workspace.notice = error;
                        }
                    }
                }
                Event::Feed(more, result) => self.receive_page(more, result),
            }
        }
    }
    fn receive_page(&mut self, more: bool, result: Result<api::Page, String>) {
        if self.workspace.fetching {
            self.prepend(result);
            return;
        }
        match result {
            Ok(mut page) => {
                self.sync_reader_page(&page);
                self.workspace.decorate(&mut page.posts);
                if self.view == View::Profile
                    && self.workspace.active.is_none()
                    && page.profile.is_some()
                {
                    self.workspace.reader = page.profile.as_deref().cloned();
                }
                self.verified = true;
                self.message.clear();
                if !more {
                    self.posts.clear();
                    self.profile = page.profile.clone();
                }
                let before = self.posts.len();
                for p in page.posts {
                    if !self.posts.iter().any(|old| old.id == p.id) {
                        self.posts.push(p);
                    }
                }
                self.auto_paused =
                    more && (self.posts.len() == before || page.cursor == self.cursor);
                self.cursor = if more && page.cursor == self.cursor {
                    None
                } else {
                    page.cursor
                };
                if !more {
                    self.page_started = Some(-1.0);
                }
                // shortcut: keep the latest 500 loaded posts; add a virtualized persistent feed if deeper browsing is needed.
                if self.posts.len() > 500 {
                    self.auto_paused = true;
                    let start = usize::from(self.view == View::Post);
                    self.posts.drain(start..start + self.posts.len() - 500);
                }
                if self.posts.is_empty() {
                    self.message = "No posts returned by X.".into();
                }
            }
            Err(e) => {
                self.auto_paused = true;
                self.message = e;
            }
        }
    }
    fn account(&mut self, ui: &mut egui::Ui) {
        self.account_settings(ui);
        if self.sample {
            ui.heading("Offline sample only");
            ui.label("Login, API calls, CDN requests and external post links are disabled. Restart without --sample to leave the demo.");
            return;
        }
        if self.workspace.active.is_some() {
            return;
        }
        ui.separator();
        ui.heading("Legacy reader · Read only");
        ui.add_space(12.0);
        ui.label("Sign in on X's own page in a private Tapeur window. Use your X username, password and verification code — no Zen, cookies or exports needed.");
        ui.label("Your password stays on X's page. Tapeur remembers the session in your desktop keyring and restores it on launch. Sign out removes it.");
        self.sign_in_button(ui);
        if !self.storage_message.is_empty() {
            ui.label(&self.storage_message);
        }
        if !self.connected
            && !self.retry_available
            && ui
                .add_enabled(!self.busy, egui::Button::new("Restore saved sign-in"))
                .clicked()
        {
            self.busy = true;
            self.message = "Restoring saved sign-in…".into();
            let _ = self.tx.send(Command::Restore);
        }
        if self.retry_available
            && ui
                .add_enabled(
                    !self.busy,
                    egui::Button::new("Retry connection with acquired session"),
                )
                .clicked()
        {
            self.busy = true;
            let _ = self.tx.send(Command::RetryConnection);
        }
        ui.colored_label(
            theme::DIM,
            "Unofficial access may violate X's terms and affect your account.",
        );
        ui.collapsing("Advanced: Cookie header or HAR fallback", |ui| {
            ui.label("Use a Cookie header containing auth_token and ct0, or a HAR exported with sensitive headers. Only the session cookies and user agent are remembered in your desktop keyring, not the HAR or its request history.");
            ui.label("Private Cookie header or HAR JSON (masked)");
            ui.add(
                egui::TextEdit::singleline(&mut self.session)
                    .password(true)
                    .desired_width(f32::INFINITY)
                    .hint_text("Paste Cookie header or HAR JSON…"),
            );
            if ui
                .add_enabled(!self.busy && !self.session.trim().is_empty(), egui::Button::new("Import session"))
                .clicked()
            {
                self.busy = true;
                let input = std::mem::take(&mut self.session);
                let _ = self.tx.send(Command::Connect(input));
            }
        });
        ui.add_space(16.0);
        if ui
            .add_enabled(
                !self.busy,
                egui::Button::new("Sign out and forget saved sign-in"),
            )
            .clicked()
        {
            self.sign_out();
        }
        ui.add_space(24.0);
        ui.label("Read-only: no posting, likes, DMs or notifications. Images, click-to-play videos and visible autoplay GIFs are embedded. Uses discovered or imported legacy GraphQL reads, not newer Relay operations.");
    }
    fn sign_out(&mut self) {
        self.workspace = Workspace::default();
        self.busy = true;
        self.connected = false;
        self.media.clear();
        self.history.clear();
        self.future.clear();
        self.post_id.clear();
        self.profile = None;
        self.posts.clear();
        self.cursor = None;
        self.session.clear();
        self.query.clear();
        self.search_draft.clear();
        self.profile_handle.clear();
        self.verified = false;
        self.retry_available = false;
        self.storage_message.clear();
        self.message = "Signing out and removing saved sign-in…".into();
        let _ = self.tx.send(Command::Disconnect);
    }
    fn sign_in_button(&mut self, ui: &mut egui::Ui) {
        if ui
            .add_enabled(
                !self.busy,
                egui::Button::new("Sign in to X").min_size(egui::vec2(180.0, 44.0)),
            )
            .clicked()
        {
            self.media.clear();
            self.history.clear();
            self.future.clear();
            self.post_id.clear();
            self.profile = None;
            self.posts.clear();
            self.cursor = None;
            self.login_cancel
                .store(false, std::sync::atomic::Ordering::Relaxed);
            self.signing_in = true;
            self.busy = true;
            self.verified = false;
            self.connected = false;
            self.message = "Opening the X sign-in window…".into();
            let _ = self.tx.send(Command::Login);
        }
    }
    fn feed(&mut self, ui: &mut egui::Ui) {
        if !self.connected && !self.sample {
            ui.add_space(48.0);
            self.browser_home(ui);
            return;
        }
        if let Some(profile) = &self.profile
            && let Some(link) = self.media.profile(ui, profile)
        {
            self.handle_link(ui.ctx(), link);
            return;
        }
        if matches!(self.view, View::Profile | View::UserProfile) {
            let mut selected = self.profile_tab;
            ui.horizontal(|ui| {
                let width =
                    ((ui.available_width() - 3.0 * ui.spacing().item_spacing.x) / 4.0).max(50.0);
                for tab in ProfileTab::ALL {
                    if motion_button(
                        ui,
                        tab.label(),
                        None,
                        self.profile_tab == tab,
                        !self.busy,
                        egui::vec2(width, 44.0),
                    )
                    .clicked()
                    {
                        selected = tab;
                    }
                }
            });
            if selected != self.profile_tab {
                self.change_profile_tab(selected);
            }
            ui.add_space(12.0);
        }
        let mut action = None;
        if self.view == View::Post {
            egui::Frame::new()
                .fill(theme::SURFACE)
                .corner_radius(12)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    for (index, post) in self.posts.iter().enumerate() {
                        if index > 0 {
                            reply_connector(ui);
                        } else if let Some(parent) = &post.reply_parent {
                            action = post_row(ui, &mut self.media, parent, false, !self.busy);
                            reply_connector(ui);
                        } else if let Some(parent_id) = &post.reply_to_id {
                            if ui
                                .add_enabled(
                                    !self.busy,
                                    egui::Button::new("View original post").frame(false),
                                )
                                .clicked()
                            {
                                action = Some(PostAction::OpenId(parent_id.clone()));
                            }
                            reply_connector(ui);
                        }
                        if let Some(next) = post_row(
                            ui,
                            &mut self.media,
                            post,
                            post.id == self.post_id,
                            !self.busy,
                        ) {
                            action = Some(next);
                        }
                    }
                });
        } else {
            for post in &self.posts {
                if let Some(next) = post_card(ui, &mut self.media, post, false, !self.busy) {
                    action = Some(next);
                }
                ui.add_space(12.0);
            }
        }
        if let Some(action) = action {
            match action {
                PostAction::Profile(handle) => self.open_profile(handle),
                PostAction::Open(post) => self.open_post(*post),
                PostAction::OpenId(id) => self.open_post_id(id),
                PostAction::Link(link) => self.handle_link(ui.ctx(), link),
                PostAction::React(id, kind, on)
                    if !self.sample && self.workspace.active.is_none() =>
                {
                    match self.open_web(web::Destination::React(&id, kind, on)) {
                        Ok(()) => self.workspace.pending_reaction = Some((id, false)),
                        Err(error) => self.workspace.notice = error,
                    }
                }
                PostAction::React(id, kind, on) => self.dispatch(Work::React(id, kind, on)),
                PostAction::Compose(kind, target) => self.start_compose(kind, Some(&target)),
            }
        }
        if self.view == View::Post && !self.busy && self.posts.len() == 1 && self.message.is_empty()
        {
            ui.label(if self.cursor.is_some() {
                "More replies may be available below."
            } else {
                "No available replies returned by X."
            });
        }
        if self.cursor.is_some()
            && ui
                .add_enabled(
                    !self.busy,
                    egui::Button::new(if self.view == View::Post {
                        "Load more replies"
                    } else {
                        "Load more posts"
                    }),
                )
                .clicked()
        {
            self.load(true);
        }
    }
}
#[derive(Debug)]
enum PostAction {
    React(String, Reaction, bool),
    Compose(PostKind, Box<api::Post>),
    Open(Box<api::Post>),
    OpenId(String),
    Profile(String),
    Link(text_links::Action),
}
fn post_card(
    ui: &mut egui::Ui,
    media: &mut media::MediaUi,
    post: &api::Post,
    focal: bool,
    enabled: bool,
) -> Option<PostAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(theme::SURFACE)
        .corner_radius(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(parent) = &post.reply_parent {
                action = post_row(ui, media, parent, false, enabled);
                reply_connector(ui);
            } else if let Some(parent_id) = &post.reply_to_id {
                let label = post.reply_to.as_deref().map_or_else(
                    || "View original post".to_owned(),
                    |handle| format!("Reply to @{handle} · View original post"),
                );
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(RichText::new(label).color(theme::ACCENT))
                                .frame(false),
                        )
                        .clicked()
                    {
                        action = Some(PostAction::OpenId(parent_id.clone()));
                    }
                });
                reply_connector(ui);
            }
            if let Some(next) = post_row(ui, media, post, focal, enabled) {
                action = Some(next);
            }
        });
    action
}
fn reply_connector(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
    ui.painter().line_segment(
        [
            rect.left_top() + egui::vec2(44.0, 0.0),
            rect.left_bottom() + egui::vec2(44.0, 0.0),
        ],
        egui::Stroke::new(2.0, theme::DIM),
    );
}
fn post_row(
    ui: &mut egui::Ui,
    media: &mut media::MediaUi,
    post: &api::Post,
    focal: bool,
    enabled: bool,
) -> Option<PostAction> {
    let mut action = None;
    ui.push_id((&post.id, ui.next_auto_id()), |ui| {
        ui.style_mut().interaction.selectable_labels = false;
        let card = ui
            .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                egui::Frame::new().inner_margin(20).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if let Some(handle) = &post.reposted_by {
                        let credit =
                            text_links::show(ui, &format!("@{handle} reposted"), 14.0, enabled);
                        if let Some(link) = credit.action {
                            action = Some(PostAction::Link(link));
                        } else if enabled && !focal && credit.clicked {
                            action = Some(PostAction::Open(Box::new(post.clone())));
                        }
                    }
                    let body_width = (ui.available_width() - 60.0).max(120.0);
                    ui.horizontal_top(|ui| {
                        ui.add_enabled_ui(enabled, |ui| {
                            if media.avatar(ui, post.avatar.as_deref(), &post.name, 48.0) {
                                action = Some(PostAction::Profile(post.handle.clone()));
                            }
                        });
                        ui.vertical(|ui| {
                            ui.set_width(body_width);
                            ui.horizontal_wrapped(|ui| {
                                let name = text_links::show(ui, &post.name, 16.0, enabled);
                                if let Some(link) = name.action {
                                    action = Some(PostAction::Link(link));
                                } else if name.clicked {
                                    action = Some(PostAction::Profile(post.handle.clone()));
                                }
                                if ui
                                    .add_enabled(
                                        enabled,
                                        egui::Button::new(
                                            RichText::new(format!("@{}", post.handle))
                                                .color(theme::ACCENT),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                                {
                                    action = Some(PostAction::Profile(post.handle.clone()));
                                }
                                let mut date = short_timestamp(&post.created);
                                let mut refresh = None;
                                if let Some(created) = post.created_unix
                                    && let Ok(now) = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                {
                                    let (age, delay) = post_age(now.as_secs() as i64 - created);
                                    date.push_str(" · ");
                                    date.push_str(&age);
                                    refresh = Some(std::time::Duration::new(
                                        delay - 1,
                                        1_000_000_000 - now.subsec_nanos(),
                                    ));
                                }
                                let label = ui
                                    .colored_label(theme::DIM, date)
                                    .on_hover_text(&post.created);
                                if let Some(delay) = refresh
                                    && ui.is_rect_visible(label.rect)
                                {
                                    ui.ctx().request_repaint_after(delay);
                                }
                            });
                            if let Some(handle) = &post.reply_to
                                && ui
                                    .add_enabled(
                                        enabled,
                                        egui::Button::new(
                                            RichText::new(format!("Replying to @{handle}"))
                                                .color(theme::ACCENT),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                            {
                                action = Some(PostAction::Profile(handle.clone()));
                            }
                            ui.add_space(8.0);
                            let text = text_links::show(
                                ui,
                                &post.text,
                                if focal { 20.0 } else { 16.0 },
                                enabled,
                            );
                            if let Some(link) = text.action {
                                action = Some(PostAction::Link(link));
                            } else if enabled && !focal && text.clicked {
                                action = Some(PostAction::Open(Box::new(post.clone())));
                            }
                            ui.add_space(12.0);
                            media.attachments(ui, &post.id, &post.media);
                            if let Some(quote) = &post.quote {
                                ui.colored_label(theme::DIM, "Quoted post");
                                egui::Frame::new().fill(theme::BG).corner_radius(8).show(
                                    ui,
                                    |ui| {
                                        if let Some(next) =
                                            post_row(ui, media, quote, false, enabled)
                                        {
                                            action = Some(next);
                                        }
                                    },
                                );
                            }
                            if focal {
                                ui.colored_label(theme::DIM, &post.created);
                                ui.separator();
                            }
                            if let Some(next) = action_bar::show(ui, post, enabled) {
                                action = Some(next);
                            }
                        });
                    });
                });
            })
            .response;
        card.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled() && enabled && !focal,
                format!("Open post by @{} and replies", post.handle),
            )
        });
        if enabled && !focal && card.clicked() && action.is_none() {
            action = Some(PostAction::Open(Box::new(post.clone())));
        }
        let hover = ui.ctx().animate_bool_with_time(
            card.id.with("outline"),
            enabled && !focal && (card.hovered() || card.has_focus()),
            ui.style().animation_time,
        );
        if hover > 0.0 {
            ui.painter().rect_stroke(
                card.rect,
                12,
                egui::Stroke::new(1.0, theme::ACCENT.gamma_multiply(hover)),
                egui::StrokeKind::Inside,
            );
        }
    });
    action
}
// Return the label and seconds until the next change, not a polling interval.
fn post_age(seconds: i64) -> (String, u64) {
    if seconds <= 0 {
        return ("just now".into(), 1 + seconds.unsigned_abs());
    }
    let elapsed = seconds as u64;
    let (unit, name) = match elapsed {
        1..60 => (1, "second"),
        60..3600 => (60, "minute"),
        3600..86400 => (3600, "hour"),
        _ => (86400, "day"),
    };
    let count = elapsed / unit;
    let plural = if count == 1 { "" } else { "s" };
    (format!("{count} {name}{plural} ago"), unit - elapsed % unit)
}

fn short_timestamp(created: &str) -> String {
    let parts: Vec<_> = created.split_whitespace().collect();
    if parts.len() == 6 && parts[3].contains(':') && parts[5].len() == 4 {
        format!(
            "{} {} {}",
            parts[1],
            parts[2].trim_start_matches('0'),
            parts[5]
        )
    } else {
        created.into()
    }
}
fn motion_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: Option<View>,
    selected: bool,
    enabled: bool,
    size: egui::Vec2,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
        });
        let duration = ui.style().animation_time;
        let hover = ui.ctx().animate_bool_with_time(
            response.id.with("hover"),
            response.hovered() || response.has_focus(),
            duration,
        );
        let active =
            ui.ctx()
                .animate_bool_with_time(response.id.with("selected"), selected, duration);
        let press = ui.ctx().animate_bool_with_time(
            response.id.with("press"),
            response.is_pointer_button_down_on(),
            duration,
        );
        let fill = theme::BG.lerp_to_gamma(theme::RAISED, (hover * 0.7 + active).min(1.0));
        ui.painter().rect_filled(rect.shrink(press), 8, fill);
        if selected || response.has_focus() {
            ui.painter().line_segment(
                [
                    rect.left_bottom() + egui::vec2(12.0, -3.0),
                    rect.right_bottom() + egui::vec2(-12.0, -3.0),
                ],
                egui::Stroke::new(2.0, theme::ACCENT),
            );
        }
        let color = theme::TEXT.lerp_to_gamma(theme::ACCENT, active);
        let (anchor, align) = if let Some(view) = icon {
            navigation::icon(
                ui.painter(),
                view,
                rect.left_center() + egui::vec2(30., 0.),
                color,
            );
            (
                rect.left_center() + egui::vec2(62., 0.),
                egui::Align2::LEFT_CENTER,
            )
        } else {
            (rect.center(), egui::Align2::CENTER_CENTER)
        };
        ui.painter().text(
            anchor,
            align,
            label,
            egui::FontId::proportional(17.0),
            color,
        );
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    })
    .inner
}
impl Tapeur {
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.events();
        self.check_returned_reaction(ui.input(|i| i.focused));
        if self.workspace.composer.is_none() {
            self.navigation_input(ui.ctx());
            if !self.media.preview_open()
                && self.view != View::Messages
                && ui.input(|i| !i.raw.dropped_files.is_empty())
            {
                self.start_compose(PostKind::New, None);
            }
        }
        self.media.begin(ui.ctx());
        let preview_open = self.media.preview_open() || self.workspace.composer.is_some();
        self.top_bar(ui, preview_open);
        egui::Panel::left("navigation")
            .exact_size(300.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(20))
            .show(ui, |ui| {
                if preview_open {
                    ui.disable();
                } else {
                    self.forward_wheel(ui, ui.max_rect().expand(20.0));
                }
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("tapeur")
                            .size(32.0)
                            .strong()
                            .color(theme::ACCENT),
                    );
                    let compact = ui.available_height() < 500.;
                    if compact {
                        ui.spacing_mut().item_spacing.y = 3.;
                    } else {
                        ui.add_space(16.);
                    }
                    let width = ui.available_width();
                    for view in [
                        View::Home,
                        View::Following,
                        View::Messages,
                        View::Bookmarks,
                        View::Profile,
                        View::Account,
                    ] {
                        if motion_button(
                            ui,
                            view.title(),
                            Some(view),
                            self.view == view,
                            !self.busy,
                            egui::vec2(width, if compact { 34. } else { 50. }),
                        )
                        .clicked()
                        {
                            self.navigate(view);
                        }
                    }
                    let post = egui::Button::new(
                        RichText::new("Post").size(18.).strong().color(theme::BG),
                    )
                    .fill(theme::ACCENT)
                    .min_size(egui::vec2(width, if compact { 38. } else { 48. }));
                    if ui.add_enabled(!self.busy, post).clicked() {
                        self.start_compose(PostKind::New, None);
                    }
                    let status = if self.sample {
                        "Offline sample · Not X"
                    } else if self.workspace.active.is_some() {
                        "Authorized account"
                    } else if self.connected {
                        "Reader mode"
                    } else if self.workspace.external {
                        "Browser mode"
                    } else {
                        "X in Tapeur · No API credits"
                    };
                    ui.add_space(
                        (ui.available_height() - if compact { 87. } else { 105. }).max(0.),
                    );
                    if self.workspace.notice.is_empty() {
                        ui.colored_label(theme::DIM, status);
                    } else if ui
                        .add(
                            egui::Button::new(
                                RichText::new(&self.workspace.notice).color(theme::ACCENT),
                            )
                            .frame(false)
                            .truncate(),
                        )
                        .on_hover_text(format!("{} · Click to dismiss", self.workspace.notice))
                        .clicked()
                    {
                        self.workspace.notice.clear();
                    }
                    self.switcher(ui);
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG))
            .show(ui, |ui| {
                if preview_open {
                    ui.disable();
                }
                self.anchor_prefix(ui);
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt((&self.workspace.active,self.view, &self.profile_handle, &self.post_id))
                    .auto_shrink([false, false]);
                if let Some(offset) = self.scroll_to.take() {
                    scroll = scroll.vertical_scroll_offset(offset);
                }
                let page_before = (self.view, self.profile_handle.clone(), self.post_id.clone());
                let output = scroll.show(ui, |ui| {
                    let available = ui.available_rect_before_wrap();
                    let column = egui::Rect::from_min_max(
                        available.min + egui::vec2(24.0, 20.0),
                        egui::pos2(available.right() - 24.0, available.bottom()),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .id_salt("content-column")
                            .max_rect(column)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_width(column.width());
                            if let Some(start) = self.page_started.as_mut() {
                                let now = ui.input(|input| input.time);
                                if *start < 0.0 {
                                    *start = now;
                                }
                                let duration = f64::from(ui.style().animation_time);
                                let progress = if duration <= 0.0 {
                                    1.0
                                } else {
                                    ((now - *start) / duration).clamp(0.0, 1.0) as f32
                                };
                                ui.multiply_opacity(0.75 + 0.25 * progress);
                                if progress < 1.0 {
                                    ui.ctx().request_repaint();
                                } else {
                                    self.page_started = None;
                                }
                            }
                            if let Some(warning) = self.save_warning.clone() {
                                egui::Frame::new()
                                    .fill(theme::RAISED)
                                    .corner_radius(8)
                                    .inner_margin(12)
                                    .show(ui, |ui| {
                                        ui.label(warning);
                                        if self.connected || self.retry_available {
                                            if ui
                                                .add_enabled(
                                                    !self.busy,
                                                    egui::Button::new("Retry remembering sign-in"),
                                                )
                                                .clicked()
                                            {
                                                self.busy = true;
                                                let _ = self.tx.send(Command::Remember);
                                            }
                                        } else if ui
                                            .add_enabled(
                                                !self.busy,
                                                egui::Button::new("Retry restoring saved sign-in"),
                                            )
                                            .clicked()
                                        {
                                            self.busy = true;
                                            let _ = self.tx.send(Command::Restore);
                                        }
                                        if ui
                                            .add_enabled(
                                                !self.busy,
                                                egui::Button::new(
                                                    "Sign out and forget saved sign-in",
                                                ),
                                            )
                                            .clicked()
                                        {
                                            self.sign_out();
                                        }
                                    });
                                ui.add_space(12.0);
                            }
                            if !self.message.is_empty() {
                                egui::Frame::new()
                                    .fill(theme::RAISED)
                                    .corner_radius(8)
                                    .inner_margin(12)
                                    .show(ui, |ui| {
                                        ui.label(&self.message);
                                    });
                                ui.add_space(12.0);
                            }
                            match self.view {
                                View::Account => self.account(ui),
                                View::Messages => {
                                    if let Some(me) = self.workspace.me().cloned() {
                                        if let Some(request) = self.workspace.inbox.show(ui, &me, self.busy) {
                                            self.dispatch(Work::Mail(request));
                                        }
                                    } else {
                                        ui.heading("Messages on X");
                                        ui.label("Read and send messages directly on X. Check the account shown there before sending.");
                                        if ui.add_enabled(!self.busy, egui::Button::new(if self.workspace.external {"Open messages in browser"}else{"Open messages in Tapeur"})).clicked() {
                                            self.browser_action(web::Destination::Messages);
                                        }
                                    }
                                }
                                _ => self.feed(ui),
                            }
                        },
                    );
                });
                if page_before == (self.view, self.profile_handle.clone(), self.post_id.clone()) {
                    self.scroll = output.state.clamped_offset().y;
                    let remaining =
                        output.content_size.y - self.scroll - output.inner_rect.height();
                    let visible =
                        ui.input(|input| input.focused && input.viewport().minimized != Some(true));
                    self.maybe_load_more(ui.ctx(), remaining, visible);
                }
            });
        self.media.end(ui.ctx());
        self.media.show_preview(ui.ctx());
        self.show_composer(ui.ctx());
    }
}
impl eframe::App for Tapeur {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let current = self.media.audio();
        if !self.sample
            && current != self.initial_audio
            && let Err(error) = audio::save(&audio::directory(), current)
        {
            eprintln!("Could not save video preferences: {error}");
        }
    }
}
impl Drop for Tapeur {
    fn drop(&mut self) {
        self.login_cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
fn main() -> eframe::Result {
    if let Some(flag @ ("--x-window" | "--saved-x-window")) = std::env::args().nth(1).as_deref() {
        std::process::exit(x_window::helper(flag == "--saved-x-window"));
    }
    if std::env::args().nth(1).as_deref() == Some("--login-helper") {
        std::process::exit(login::helper());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 900.0])
            .with_min_inner_size([800.0, 500.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let sample = std::env::args().any(|arg| arg == "--sample");
    let initial_audio = if sample {
        None
    } else {
        audio::read(&audio::directory())
    }
    .unwrap_or((true, 100.0));
    eframe::run_native(
        "Tapeur",
        options,
        Box::new(|cc| {
            Ok(Box::new(Tapeur::new(
                cc.egui_ctx.clone(),
                sample,
                initial_audio,
            )))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline_app(ctx: &egui::Context) -> (Tapeur, Sender<Event>, Receiver<Command>) {
        let (tx, commands) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let app = Tapeur {
            tx,
            rx,
            remember_web: false,
            workspace: Workspace::default(),
            view: View::Home,
            profile_tab: ProfileTab::Posts,
            auto_paused: false,
            last_auto: None,
            page_started: None,
            connected: false,
            busy: true,
            session: String::new(),
            login_cancel: Default::default(),
            signing_in: true,
            verified: false,
            retry_available: false,
            search_draft: String::new(),
            query: String::new(),
            profile_handle: String::new(),
            post_id: String::new(),
            history: Vec::new(),
            future: Vec::new(),
            scroll: 0.0,
            scroll_to: None,
            posts: vec![],
            cursor: None,
            message: String::new(),
            profile: None,
            media: media::MediaUi::new(ctx.clone(), true),
            initial_audio: (true, 100.0),
            sample: false,
            save_warning: None,
            storage_message: String::new(),
        };
        (app, events, commands)
    }

    #[test]
    fn startup_reopens_only_remembered_web_home() {
        let (mut app, events, commands) = offline_app(&egui::Context::default());
        app.busy = false;
        app.signing_in = false;
        app.restore_web_on_launch();
        app.remember_web = true;
        app.sample = true;
        app.restore_web_on_launch();
        assert!(commands.try_recv().is_err());
        app.sample = false;
        app.restore_web_on_launch();
        assert!(
            matches!(commands.try_recv(),Ok(Command::XWindow(url,true)) if url=="https://x.com/home")
        );
        assert!(app.busy);
        events.send(Event::XWindow(false)).unwrap();
        app.events();
        assert!(!app.busy && app.remember_web && commands.try_recv().is_err());
    }

    #[test]
    fn browser_mode_keeps_draft_and_never_queues_api_work() {
        let ctx = egui::Context::default();
        let (mut app, events, commands) = offline_app(&ctx);
        app.busy = false;
        app.signing_in = false;
        app.switch_accounts(Change::Restore);
        app.switch_accounts(Change::Add("example".into()));
        assert!(commands.try_recv().is_err());
        let labels = draw_offline(&ctx, &mut app, 1360., vec![]);
        assert!(labels.iter().any(|s| s == "X in Tapeur"));
        app.start_compose(PostKind::New, None);
        for opened in [false, true] {
            app.open_web(web::Destination::Compose(&PostKind::New, "test"))
                .unwrap();
            assert!(
                matches!(commands.try_recv(),Ok(Command::XWindow(url,false)) if url=="https://x.com/intent/tweet?text=test")
            );
            assert!(app.open_web(web::Destination::Home).is_err());
            events.send(Event::XWindow(opened)).unwrap();
            app.events();
            assert!(!app.busy && app.workspace.composer.is_some());
        }
        assert!(app.workspace.windows_started);
        events.send(Event::WebProfile(None, true)).unwrap();
        app.events();
        assert!(!app.workspace.windows_started);
        app.workspace.composer = None;
        app.workspace.external = true;
        app.open_web(web::Destination::Messages).unwrap();
        assert!(
            matches!(commands.try_recv(),Ok(Command::Browser(url)) if url=="https://x.com/messages")
        );
        events.send(Event::Browser(true)).unwrap();
        app.events();
        app.sample = true;
        assert!(app.open_web(web::Destination::Messages).is_err());
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn login_events_keep_busy_until_terminal_result_and_verify_feed() {
        let (mut app, events, commands) = offline_app(&egui::Context::default());
        events.send(Event::NoSavedSession).unwrap();
        app.events();
        assert!(!app.busy && !app.connected && commands.try_recv().is_err());
        app.busy = true;
        events
            .send(Event::RestoreFailed("Unlock the keyring.".into()))
            .unwrap();
        app.events();
        assert!(!app.busy && app.view == View::Account && app.save_warning.is_some());
        assert!(
            commands.try_recv().is_err(),
            "keyring errors must not open login or retry X"
        );
        app.busy = true;
        events
            .send(Event::Saved(Err("Locked keyring.".into())))
            .unwrap();
        app.events();
        assert!(
            app.busy && app.save_warning.is_some(),
            "storage metadata must not end connection work"
        );
        events.send(Event::LoginFinished).unwrap();
        events.send(Event::RetryAvailable(false)).unwrap();
        app.events();
        assert!(app.busy);
        assert!(!app.signing_in);
        events
            .send(Event::Connected(Err("Sign-in cancelled.".into())))
            .unwrap();
        app.events();
        assert!(!app.busy && !app.connected && !app.verified);
        app.busy = true;
        events.send(Event::RetryAvailable(true)).unwrap();
        events
            .send(Event::Connected(Err("Setup failed.".into())))
            .unwrap();
        app.events();
        assert!(!app.busy && app.retry_available && app.view == View::Account);
        events.send(Event::RetryAvailable(false)).unwrap();
        events
            .send(Event::Connected(Ok("Session acquired.".into())))
            .unwrap();
        app.events();
        assert!(app.busy && app.connected && !app.verified);
        assert!(matches!(commands.try_recv(), Ok(Command::Feed { kind, .. }) if kind == "home"));
        events
            .send(Event::Feed(false, Err("Temporary API error.".into())))
            .unwrap();
        app.events();
        assert!(!app.busy && app.connected && !app.verified);
        events
            .send(Event::Feed(
                false,
                Ok(api::Page {
                    posts: vec![],
                    cursor: None,
                    profile: None,
                }),
            ))
            .unwrap();
        app.events();
        assert!(
            app.verified && app.save_warning.is_some(),
            "successful feed must not hide a save failure"
        );
        app.sign_out();
        assert!(matches!(commands.try_recv(), Ok(Command::Disconnect)));
        assert!(app.busy && !app.connected && !app.verified && app.posts.is_empty());
        events
            .send(Event::Disconnected(Err("Locked keyring.".into())))
            .unwrap();
        app.events();
        assert!(
            !app.busy
                && app
                    .save_warning
                    .as_deref()
                    .unwrap()
                    .contains("could not be removed")
        );
        assert!(
            commands.try_recv().is_err(),
            "failed deletion must not auto-reconnect"
        );
        events.send(Event::Disconnected(Ok(()))).unwrap();
        app.events();
        assert!(app.save_warning.is_none() && app.storage_message.is_empty());
        events.send(Event::Remembered(Ok(()))).unwrap();
        app.events();
        assert!(app.storage_message.contains("remembered"));
        app.sample = true;
        app.navigate(View::Profile);
        assert!(app.profile.is_some() && app.posts.len() == 3);
        assert!(
            commands.try_recv().is_err(),
            "sample navigation must not enqueue API commands"
        );
        app.navigate(View::Home);
        assert!(app.profile.is_none());
        assert!(commands.try_recv().is_err());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for view in [View::Home, View::Profile] {
            app.navigate(view);
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(432.0, 500.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    app.media.begin(&ctx);
                    ui.set_width(416.0);
                    app.feed(ui);
                    assert!(
                        ui.min_rect().width() <= 432.0,
                        "feed/profile must fit the minimum window content width"
                    );
                    app.media.end(&ctx);
                },
            );
            output.drop_without_applying_deltas();
        }
        assert_eq!(app.profile.as_ref().unwrap().handle, sample::OWN_HANDLE);
        app.navigate(View::Home);
        app.scroll = 192.0;
        app.open_profile("sample_artist".into());
        assert_eq!(app.view, View::UserProfile);
        assert_eq!(app.profile.as_ref().unwrap().handle, "sample_artist");
        assert!(!app.history.is_empty());
        app.back();
        assert_eq!(app.view, View::Home);
        assert_eq!(app.scroll_to, Some(192.0));
        let focal = app.posts[1].clone();
        app.open_post(focal.clone());
        assert_eq!(app.view, View::Post);
        assert_eq!(app.posts[0].id, focal.id);
        assert!(app.posts[1].reply_to.is_some());
        assert!(app.posts[2].quote.is_some());
        app.back();
        assert_eq!(app.view, View::Home);
        assert_eq!(app.posts.len(), 3);
        assert!(
            commands.try_recv().is_err(),
            "Back and sample browsing never refetch"
        );
        app.sample = false;
        app.connected = true;
        app.navigate(View::Profile);
        assert!(
            matches!(commands.try_recv(), Ok(Command::Feed { kind, query, cursor: None }) if kind == "me_posts" && query.is_empty())
        );
        app.busy = false;
        app.open_profile("sample_artist".into());
        assert!(
            matches!(commands.try_recv(), Ok(Command::Feed { kind, query, cursor: None }) if kind == "profile_posts" && query == "sample_artist")
        );
        app.busy = false;
        app.open_post(focal.clone());
        assert!(
            matches!(commands.try_recv(), Ok(Command::Feed { kind, query, cursor: None }) if kind == "thread" && query == focal.id)
        );
        assert_eq!(
            app.posts[0].id, focal.id,
            "focal post stays visible during loading"
        );
    }

    #[test]
    fn post_card_routes_background_text_avatar_and_video_clicks_separately() {
        fn frame(
            ctx: &egui::Context,
            media: &mut media::MediaUi,
            post: &api::Post,
            events: Vec<egui::Event>,
        ) -> (Option<PostAction>, egui::Rect, Vec<(String, egui::Rect)>) {
            let mut action = None;
            let mut card = egui::Rect::NOTHING;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    media.begin(ctx);
                    ui.set_width(640.0);
                    action = post_card(ui, media, post, false, true);
                    card = ui.min_rect();
                    media.end(ctx);
                    media.show_preview(ctx);
                },
            );
            let labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_string(),
                        text.galley.rows[0]
                            .rect_without_leading_space()
                            .translate(text.pos.to_vec2()),
                    )),
                    egui::Shape::Path(path) if path.points.len() == 3 && path.closed => {
                        Some(("Play video".into(), egui::Rect::from_points(&path.points)))
                    }
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            (action, card, labels)
        }
        fn click(
            ctx: &egui::Context,
            media: &mut media::MediaUi,
            post: &api::Post,
            pos: egui::Pos2,
        ) -> Option<PostAction> {
            for pressed in [true, false] {
                let (action, _, _) = frame(
                    ctx,
                    media,
                    post,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
                if !pressed {
                    return action;
                }
            }
            unreachable!()
        }
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut media = media::MediaUi::new(ctx.clone(), true);
        let mut post = sample::page(false).posts.remove(0);
        let video = post.media.clone();
        post.media.clear();
        post.text = "Click this post text".into();
        frame(&ctx, &mut media, &post, vec![]);
        let (_, card, labels) = frame(&ctx, &mut media, &post, vec![]);
        let text = labels
            .iter()
            .find(|(text, _)| text == "Click this post text")
            .unwrap()
            .1
            .center();
        assert!(
            matches!(click(&ctx, &mut media, &post, text), Some(PostAction::Open(p)) if p.id == post.id)
        );
        assert!(
            matches!(click(&ctx, &mut media, &post, egui::pos2(card.right()-8.0, card.top()+8.0)), Some(PostAction::Open(p)) if p.id == post.id)
        );
        let name = labels
            .iter()
            .find(|(text, _)| text == &post.name)
            .unwrap()
            .1
            .center();
        assert!(
            matches!(click(&ctx, &mut media, &post, name), Some(PostAction::Profile(handle)) if handle == post.handle)
        );
        assert!(
            matches!(click(&ctx, &mut media, &post, card.min + egui::vec2(44.0, 44.0)), Some(PostAction::Profile(handle)) if handle == post.handle)
        );
        post.reposted_by = Some("sample_reposter".into());
        let (_, _, labels) = frame(&ctx, &mut media, &post, vec![]);
        let repost = labels
            .iter()
            .find(|(text, _)| text == "@sample_reposter reposted")
            .unwrap()
            .1;
        assert!(
            matches!(click(&ctx, &mut media, &post, repost.min + egui::vec2(8.0, 8.0)), Some(PostAction::Link(text_links::Action::Profile(handle))) if handle == "sample_reposter")
        );
        assert!(
            matches!(click(&ctx, &mut media, &post, repost.right_center() - egui::vec2(5.0, 0.0)), Some(PostAction::Open(p)) if p.id == post.id)
        );
        let at = |label: &str| {
            labels
                .iter()
                .find(|(text, _)| text == label)
                .unwrap()
                .1
                .center()
        };
        assert!(
            matches!(click(&ctx, &mut media, &post, at(&post.created)), Some(PostAction::Open(p)) if p.id == post.id)
        );
        assert!(
            matches!(click(&ctx, &mut media, &post, at("3")), Some(PostAction::Compose(PostKind::Reply(id), _)) if id == post.id)
        );
        assert!(
            matches!(click(&ctx, &mut media, &post, at("42")), Some(PostAction::React(id,Reaction::Like,true)) if id == post.id)
        );
        assert!(click(&ctx, &mut media, &post, at("7")).is_none());
        let (_, _, options) = frame(&ctx, &mut media, &post, vec![]);
        let quote = options
            .iter()
            .find(|(t, _)| t == "Quote")
            .unwrap()
            .1
            .center();
        assert!(
            matches!(click(&ctx,&mut media,&post,quote), Some(PostAction::Compose(PostKind::Quote(id),_)) if id==post.id)
        );
        post.reposted_by = None;
        post.media = video;
        frame(&ctx, &mut media, &post, vec![]);
        let (_, _, labels) = frame(&ctx, &mut media, &post, vec![]);
        let play = labels
            .iter()
            .find(|(text, _)| text == "Play video")
            .unwrap()
            .1
            .center();
        assert!(
            click(&ctx, &mut media, &post, play).is_none(),
            "video control must not open a post"
        );
        media.stop();
    }

    fn draw_offline(
        ctx: &egui::Context,
        app: &mut Tapeur,
        width: f32,
        events: Vec<egui::Event>,
    ) -> Vec<String> {
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.draw(ui),
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        labels
    }

    #[test]
    fn web_return_checks_once_and_only_applies_reader_evidence() {
        let (mut app, events, commands) = offline_app(&egui::Context::default());
        app.connected = true;
        app.busy = false;
        app.sample = false;
        let post = api::Post {
            id: "42".into(),
            ..Default::default()
        };
        app.posts.push(post.clone());
        app.workspace.pending_reaction = Some((post.id.clone(), false));
        app.check_returned_reaction(true);
        assert!(commands.try_recv().is_err());
        app.check_returned_reaction(false);
        app.check_returned_reaction(true);
        assert!(matches!(commands.try_recv(),Ok(Command::CheckReaction(id)) if id=="42"));
        assert!(!app.posts[0].liked);
        events
            .send(Event::ReactionChecked(Ok(Box::new(post.clone()))))
            .unwrap();
        app.events();
        assert!(!app.posts[0].liked);
        app.check_returned_reaction(true);
        assert!(commands.try_recv().is_err());
        let page = api::Page {
            posts: vec![api::Post {
                viewer_like: Some(true),
                likes: 5,
                viewer_repost: Some(true),
                ..post
            }],
            profile: None,
            cursor: None,
        };
        app.workspace.active = Some("other".into());
        app.sync_reader_page(&page);
        assert!(!app.posts[0].liked);
        app.workspace.active = None;
        app.sample = true;
        app.sync_reader_page(&page);
        assert!(!app.posts[0].liked);
        app.sample = false;
        app.prepend(Ok(page));
        assert_eq!(app.posts.len(), 1);
        assert!(app.posts[0].liked && app.posts[0].reposted);
        assert_eq!(app.posts[0].likes, 5);
    }
    #[test]
    fn new_posts_keep_the_reading_position_and_bottom_cursor() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut app, events, commands) = offline_app(&ctx);
        app.busy = false;
        app.signing_in = false;
        app.connected = true;
        app.cursor = Some("older".into());
        let row = |id: usize| api::Post {
            id: id.to_string(),
            text: format!("Anchor {id}"),
            handle: "fiction".into(),
            name: "Author".into(),
            ..Default::default()
        };
        app.posts = (0..16).map(row).collect();
        app.scroll_to = Some(280.);
        let frame = |app: &mut Tapeur| {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(950., 700.),
                    )),
                    ..Default::default()
                },
                |ui| app.draw(ui),
            );
            let pos = output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Anchor 2" => Some(t.pos),
                _ => None,
            });
            output.drop_without_applying_deltas();
            pos.unwrap()
        };
        let before = frame(&mut app);
        app.fetch_new();
        app.fetch_new();
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Feed { cursor: None, .. })
        ));
        let mut tall = row(20);
        tall.text = "A new post that wraps across several lines. ".repeat(10);
        events
            .send(Event::Feed(
                false,
                Ok(api::Page {
                    posts: vec![tall, row(20), row(19), row(0), row(18)],
                    cursor: Some("wrong".into()),
                    profile: None,
                }),
            ))
            .unwrap();
        let after = frame(&mut app);
        assert_eq!(app.posts.len(), 18);
        assert_eq!(app.cursor.as_deref(), Some("older"));
        assert!((after.y - before.y).abs() < 1., "{before:?} -> {after:?}");
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn account_switch_clears_private_state_and_ignores_old_results() {
        let ctx = egui::Context::default();
        let (mut app, events, commands) = offline_app(&ctx);
        app.workspace = Workspace::sample();
        app.sample = true;
        app.signing_in = false;
        app.busy = false;
        let first = app.workspace.active.clone().unwrap();
        let second = app.workspace.people[1].id.clone();
        app.navigate(View::Messages);
        app.search_draft = "private query".into();
        app.start_compose(PostKind::New, None);
        app.switch_accounts(Change::Switch(second.clone()));
        assert_eq!(app.workspace.active.as_ref(), Some(&first));
        app.workspace.composer = None;
        app.switch_accounts(Change::Switch(second.clone()));
        assert_eq!(app.workspace.active, Some(second));
        assert!(app.history.is_empty() && app.search_draft.is_empty());
        let id = app.posts[0].id.clone();
        events
            .send(Event::Authorized(
                first,
                Box::new(accounts::Done::React(
                    id.clone(),
                    Reaction::Like,
                    true,
                    Ok(()),
                )),
            ))
            .unwrap();
        app.events();
        assert!(!app.posts[0].liked);
        app.dispatch(Work::React(id, Reaction::Like, true));
        assert!(app.posts[0].liked);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn desktop_toolbar_stays_fixed_and_reposts_fill_the_feed() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut app, _, commands) = offline_app(&ctx);
        app.busy = false;
        app.signing_in = false;
        app.connected = true;
        let mut post = sample::profile_tab_page(None, "repost").posts.remove(0);
        post.avatar = None;
        app.posts = (0..12)
            .map(|n| {
                post.id = n.to_string();
                post.clone()
            })
            .collect();
        for width in [800., 1900.] {
            let mut previous = None;
            for offset in [0., 300.] {
                app.scroll_to = Some(offset);
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 700.),
                        )),
                        ..Default::default()
                    },
                    |ui| app.draw(ui),
                );
                let labels: Vec<_> = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) => Some((
                            t.galley.text().to_owned(),
                            egui::Rect::from_min_size(t.pos, t.galley.size()),
                        )),
                        _ => None,
                    })
                    .collect();
                let card = output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == theme::SURFACE && r.rect.left() >= 250. && r.rect.right() > width - 60.));
                output.drop_without_applying_deltas();
                assert!(card, "repost missing its full-width background");
                let label = |name: &str, top: bool| {
                    labels
                        .iter()
                        .find(|(text, r)| text.starts_with(name) && (r.top() < 64.) == top)
                        .unwrap_or_else(|| panic!("{name}: {labels:?}"))
                        .1
                };
                let toolbar = [
                    label("Home", true),
                    label("Back to top", true),
                    label("Fetch new tweets", true),
                    label("Search", true),
                ];
                assert!(toolbar[0].left() < 50. && toolbar[3].left() > width * 0.5);
                assert!(toolbar.windows(2).all(|r| r[0].right() < r[1].left()));
                for name in ["Following", "Bookmarks", "Profile", "Account"] {
                    assert_eq!(label(name, false).left(), label("Home", false).left());
                }
                if let Some(before) = previous {
                    assert_eq!(toolbar, before);
                }
                previous = Some(toolbar);
            }
            assert!(app.scroll > 200.);
            let toolbar = previous.unwrap();
            assert!((toolbar[2].center().x - width / 2.).abs() < 2.);
            let pos = toolbar[1].center();
            for pressed in [true, false] {
                draw_offline(
                    &ctx,
                    &mut app,
                    width,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(app.scroll, 0.);
        }
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn toolbar_search_submits_only_on_enter_and_restores_history() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut app, _, commands) = offline_app(&ctx);
        app.busy = false;
        app.signing_in = false;
        app.connected = true;
        draw_offline(&ctx, &mut app, 1360., vec![]);
        let pos = egui::pos2(1200., 32.);
        for pressed in [true, false] {
            draw_offline(
                &ctx,
                &mut app,
                1360.,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        draw_offline(
            &ctx,
            &mut app,
            1360.,
            vec![egui::Event::Text("offline test".into())],
        );
        assert_eq!(app.search_draft, "offline test");
        assert!(commands.try_recv().is_err());
        draw_offline(
            &ctx,
            &mut app,
            1360.,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            matches!(commands.try_recv(),Ok(Command::Feed {kind,query,cursor:None}) if kind=="search" && query=="offline test")
        );
        app.busy = false;
        app.cursor = Some("page2".into());
        app.search_draft = "another draft".into();
        app.load(true);
        assert!(
            matches!(commands.try_recv(),Ok(Command::Feed {query,cursor:Some(c),..}) if query=="offline test" && c=="page2")
        );
        app.busy = false;
        app.back();
        assert_eq!(app.view, View::Home);
        app.forward();
        assert_eq!(app.search_draft, "offline test");
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn mouse_history_and_whole_page_scroll_are_local() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut app, _, commands) = offline_app(&ctx);
        app.busy = false;
        app.sample = true;
        app.load(false);
        app.posts.iter_mut().for_each(|post| post.media.clear());
        app.scroll = 84.0;
        app.open_profile("sample_artist".into());
        app.scroll = 112.0;
        fn mouse(ctx: &egui::Context, app: &mut Tapeur, button: egui::PointerButton) {
            for pressed in [true, false] {
                draw_offline(
                    ctx,
                    app,
                    1500.0,
                    vec![egui::Event::PointerButton {
                        pos: egui::pos2(20.0, 20.0),
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        }
        mouse(&ctx, &mut app, egui::PointerButton::Extra1);
        assert_eq!(app.view, View::Home);
        assert_eq!(app.scroll, 84.0);
        mouse(&ctx, &mut app, egui::PointerButton::Extra2);
        assert_eq!(app.view, View::UserProfile);
        assert!(!app.profile.as_ref().unwrap().handle.is_empty());
        app.back();
        assert!(!app.future.is_empty());
        app.navigate(View::Search);
        assert!(
            app.future.is_empty(),
            "new navigation discards Forward history"
        );
        app.navigate(View::Home);
        let base = app.posts[1].clone();
        app.posts = (0..24)
            .map(|i| {
                let mut post = base.clone();
                post.id = format!("{}", 8000 + i);
                post.text = format!("Local scroll row {i}");
                post.media.clear();
                post.reply_parent = None;
                post.reply_to_id = None;
                post.reply_to = None;
                post
            })
            .collect();
        fn wheel(ctx: &egui::Context, app: &mut Tapeur, pos: egui::Pos2) {
            draw_offline(ctx, app, 1900.0, vec![egui::Event::PointerMoved(pos)]);
            let before = app.scroll;
            for _ in 0..6 {
                draw_offline(
                    ctx,
                    app,
                    1900.0,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, -90.0),
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Unknown,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert!(
                app.scroll > before,
                "scroll should work at {pos:?}: {} <= {before}",
                app.scroll
            );
        }
        draw_offline(&ctx, &mut app, 1900.0, vec![]);
        wheel(&ctx, &mut app, egui::pos2(290.0, 300.0));
        wheel(&ctx, &mut app, egui::pos2(1880.0, 300.0));
        wheel(&ctx, &mut app, egui::pos2(500.0, 15.0));
        wheel(&ctx, &mut app, egui::pos2(80.0, 200.0));
        app.open_profile("sample_artist".into());
        let labels = draw_offline(&ctx, &mut app, 1900.0, vec![]);
        assert!(
            !labels
                .iter()
                .any(|label| label.contains("Search posts or open")
                    || label == "Open on X"
                    || label == "Copy link")
        );
        assert!(
            commands.try_recv().is_err(),
            "history and sample scrolling must never request X"
        );
    }

    #[test]
    fn replies_are_flat_rows_in_one_shared_card() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut media = media::MediaUi::new(ctx.clone(), true);
        let page = sample::thread("1001");
        let reply = &page.posts[1];
        assert_eq!(reply.reply_parent.as_ref().unwrap().id, "1001");
        let mut rectangles = Vec::new();
        let mut fills = 0;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(940.0, 2400.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(900.0);
                let mut reply = reply.clone();
                reply.media.clear();
                reply.quote = None;
                std::sync::Arc::make_mut(reply.reply_parent.as_mut().unwrap())
                    .media
                    .clear();
                post_card(ui, &mut media, &reply, false, true);
            },
        );
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == theme::SURFACE => fills += 1,
                egui::Shape::Text(text)
                    if text.galley.text() == "Rowan · Sample account"
                        || text.galley.text() == "River · Sample account" =>
                {
                    rectangles.push(text.pos)
                }
                _ => {}
            }
        }
        output.drop_without_applying_deltas();
        assert_eq!(fills, 1, "parent and reply share a single filled box");
        assert_eq!(rectangles.len(), 2);
        assert!(
            (rectangles[0].x - rectangles[1].x).abs() < 0.1,
            "reply rows are not indented quote cards"
        );
        assert!(rectangles[1].y > rectangles[0].y);
    }

    #[test]
    fn quoted_originals_use_a_darker_surface() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut media = media::MediaUi::new(ctx.clone(), true);
        let mut post = sample::thread("1001").posts.remove(2);
        post.reply_parent = None;
        post.reply_to = None;
        post.reply_to_id = None;
        post.media.clear();
        post.quote.as_mut().unwrap().media.clear();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 1800.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(900.0);
                post_card(ui, &mut media, &post, false, true);
            },
        );
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == theme::BG && rect.rect.width() > 300.0)));
        output.drop_without_applying_deltas();
    }

    #[test]
    fn automatic_pagination_is_serial_and_stops_on_errors_or_no_progress() {
        let ctx = egui::Context::default();
        let (mut app, events, commands) = offline_app(&ctx);
        app.busy = false;
        app.connected = true;
        app.message.clear();
        app.cursor = Some("one".into());
        app.maybe_load_more(&ctx, 361.0, true);
        app.maybe_load_more(&ctx, 0.0, false);
        assert!(commands.try_recv().is_err());
        app.maybe_load_more(&ctx, 20.0, true);
        assert!(
            matches!(commands.try_recv(), Ok(Command::Feed { cursor: Some(c), .. }) if c == "one")
        );
        app.maybe_load_more(&ctx, 0.0, true);
        assert!(commands.try_recv().is_err());
        events
            .send(Event::Feed(true, Err("Rate limited".into())))
            .unwrap();
        app.events();
        app.last_auto = None;
        app.maybe_load_more(&ctx, 0.0, true);
        assert!(app.auto_paused && commands.try_recv().is_err());
        app.load(true);
        assert!(
            commands.try_recv().is_ok(),
            "explicit retry remains available"
        );
        let mut page = sample::page(false);
        page.posts.clear();
        page.cursor = Some("two".into());
        events.send(Event::Feed(true, Ok(page))).unwrap();
        app.events();
        assert!(app.auto_paused);
        assert_eq!(app.cursor.as_deref(), Some("two"));
        app.load(true);
        commands.try_recv().unwrap();
        let mut page = sample::page(false);
        page.cursor = Some("two".into());
        events.send(Event::Feed(true, Ok(page))).unwrap();
        app.events();
        assert!(
            app.auto_paused && app.cursor.is_none(),
            "repeated cursors cannot loop"
        );
        app.cursor = Some("sample-cursor".into());
        app.auto_paused = false;
        app.sample = true;
        app.maybe_load_more(&ctx, 0.0, true);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn reaching_the_feed_bottom_dispatches_one_page() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut app, _, commands) = offline_app(&ctx);
        app.busy = false;
        app.connected = true;
        app.cursor = Some("bottom".into());
        let mut post = sample::page(false).posts.remove(0);
        post.media.clear();
        app.posts.push(post);
        draw_offline(&ctx, &mut app, 1360.0, vec![]);
        assert!(
            matches!(commands.try_recv(), Ok(Command::Feed { cursor: Some(c), .. }) if c == "bottom")
        );
        draw_offline(&ctx, &mut app, 1360.0, vec![]);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn navigation_motion_keeps_text_centered_and_can_be_disabled() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            rect = motion_button(ui, "Centered", None, true, true, egui::vec2(210.0, 48.0)).rect;
        });
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Centered" => Some(text),
                _ => None,
            })
            .unwrap();
        assert!((text.pos + text.galley.size() * 0.5 - rect.center()).length() < 0.1);
        output.drop_without_applying_deltas();
    }

    #[test]
    fn profile_tabs_route_and_history_restores_selection() {
        let ctx = egui::Context::default();
        let (mut app, _, commands) = offline_app(&ctx);
        app.busy = false;
        app.sample = true;
        app.open_profile("sample_artist".into());
        app.change_profile_tab(ProfileTab::Media);
        assert!(app.posts.iter().all(|post| !post.media.is_empty()));
        app.navigate(View::Home);
        app.back();
        assert_eq!(app.profile_tab, ProfileTab::Media);
        assert!(commands.try_recv().is_err());
        app.sample = false;
        app.connected = true;
        for (tab, kind) in [
            (ProfileTab::Posts, "profile_posts"),
            (ProfileTab::Answer, "profile_answer"),
            (ProfileTab::Repost, "profile_repost"),
            (ProfileTab::Media, "profile_media"),
        ] {
            app.busy = false;
            app.change_profile_tab(tab);
            assert!(
                matches!(commands.try_recv(), Ok(Command::Feed { kind: k, cursor: None, .. }) if k == kind)
            );
        }
    }

    #[test]
    fn post_ages_change_at_unit_boundaries() {
        for (elapsed, label, next) in [
            (-2, "just now", 3),
            (0, "just now", 1),
            (1, "1 second ago", 1),
            (8, "8 seconds ago", 1),
            (59, "59 seconds ago", 1),
            (60, "1 minute ago", 60),
            (489, "8 minutes ago", 51),
            (3599, "59 minutes ago", 1),
            (3600, "1 hour ago", 3600),
            (7201, "2 hours ago", 3599),
            (86400, "1 day ago", 86400),
            (172800, "2 days ago", 86400),
        ] {
            assert_eq!(post_age(elapsed), (label.into(), next));
        }
    }

    #[test]
    fn dates_are_compact() {
        assert_eq!(
            short_timestamp("Wed Oct 09 15:42:03 +0000 2024"),
            "Oct 9 2024"
        );
        assert_eq!(
            short_timestamp("Offline sample · Photos"),
            "Offline sample · Photos"
        );
    }
}
