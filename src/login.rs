//! Isolated, ephemeral X login. The helper's stdout is a private, bounded protocol pipe.
use gtk4::{gio, glib, prelude::*};
use std::{
    cell::Cell,
    io::{Read, Write},
    os::unix::fs::FileTypeExt,
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use webkit6::prelude::*;

const LOGIN: &str = "https://x.com/i/flow/login";
const HELLO: &[u8] = b"tapeur-login-v1\n";
const LIMIT: u64 = 40 * 1024;
const CANCELLED: &str = "Sign-in cancelled. Nothing was saved.";

pub fn connect(cancel: Arc<AtomicBool>) -> Result<crate::api::Session, String> {
    let mut child = Command::new(std::env::current_exe().map_err(|_| "Cannot locate Tapeur.")?)
        .arg("--login-helper")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot open the X sign-in window. Check WebKitGTK is installed.")?;
    let mut input = child
        .stdin
        .take()
        .ok_or("Cannot create private sign-in pipe.")?;
    let output = child
        .stdout
        .take()
        .ok_or("Cannot create private sign-in pipe.")?;
    if input.write_all(HELLO).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Cannot start the private sign-in connection.".into());
    }
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        output
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let start = Instant::now();
    let result: Result<(), String> = loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(15 * 60) {
            let _ = child.kill();
            let _ = child.wait();
            break Err(if cancel.load(Ordering::Relaxed) {
                CANCELLED
            } else {
                "Sign-in timed out. Try again."
            }
            .into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                break if status.success() {
                    Ok(())
                } else {
                    Err("X sign-in closed or failed. Try again.".into())
                };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err("Cannot monitor the sign-in window.".into());
            }
        }
    };
    drop(input);
    let bytes = reader
        .join()
        .map_err(|_| "Sign-in connection failed.")?
        .map_err(|_| "Sign-in connection failed.")?;
    result?;
    if cancel.load(Ordering::Relaxed) || bytes.is_empty() {
        return Err(CANCELLED.into());
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<crate::api::Session, String> {
    if bytes.len() as u64 > LIMIT {
        return Err("Invalid sign-in response.".into());
    }
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "Invalid sign-in response.")?;
    let object = value.as_object().ok_or("Invalid sign-in response.")?;
    if object.len() != 2 {
        return Err("Invalid sign-in response.".into());
    }
    crate::api::Session::from_login(
        value["cookie"]
            .as_str()
            .ok_or("Invalid sign-in response.")?,
        value["user_agent"]
            .as_str()
            .ok_or("Invalid sign-in response.")?,
    )
}

pub(crate) fn allowed_url(uri: &str) -> bool {
    glib::Uri::parse(uri, glib::UriFlags::NONE).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host().as_deref() == Some("x.com")
            && matches!(u.port(), -1 | 443)
            && u.userinfo().is_none()
    })
}

fn trusted_cookie(domain: &str, path: &str, secure: bool, expires: Option<i64>, now: i64) -> bool {
    matches!(domain, "x.com" | ".x.com")
        && path == "/"
        && secure
        && expires.is_none_or(|expiry| expiry > now)
}

pub fn helper() -> i32 {
    // Refuse terminal/file invocation: only the parent supplies two anonymous pipes and a handshake.
    if ![0, 1].into_iter().all(|fd| {
        std::fs::metadata(format!("/proc/self/fd/{fd}")).is_ok_and(|m| m.file_type().is_fifo())
    }) {
        return 2;
    }
    let mut hello = vec![0; HELLO.len()];
    if std::io::stdin().read_exact(&mut hello).is_err() || hello != HELLO {
        return 2;
    }
    // EOF catches parent crashes; quit on GTK's thread, never run native teardown from the reader.
    let parent_closed = Arc::new(AtomicBool::new(false));
    let closed = parent_closed.clone();
    std::thread::spawn(move || {
        let mut byte = [0];
        let _ = std::io::stdin().read(&mut byte);
        closed.store(true, Ordering::Relaxed);
    });
    let app = gtk4::Application::builder()
        .application_id("com.sapiens.tapeur.login")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let weak = app.downgrade();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        if parent_closed.load(Ordering::Relaxed) {
            if let Some(app) = weak.upgrade() {
                app.quit();
            }
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    app.connect_activate(build_window);
    app.run_with_args::<&str>(&[]).value()
}

fn build_window(app: &gtk4::Application) {
    let css = gtk4::CssProvider::new();
    css.load_from_data("window { background: #282828; color: #f1e9da; font-family: Inter; } button { background: #3c3836; color: #f1e9da; min-height: 32px; } button:focus { outline: 2px solid #d3869b; }");
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let network = webkit6::NetworkSession::new_ephemeral();
    let web = webkit6::WebView::builder()
        .network_session(&network)
        .vexpand(true)
        .hexpand(true)
        .build();
    if let Some(settings) = WebViewExt::settings(&web) {
        settings.set_enable_developer_extras(false);
        settings.set_enable_write_console_messages_to_stdout(false);
    }
    let user_agent = WebViewExt::settings(&web)
        .and_then(|s| s.user_agent())
        .unwrap_or_default()
        .to_string();
    let status = gtk4::Label::new(Some(
        "Loading X… Use your X username, password and verification code. Google/Apple sign-in is not supported.",
    ));
    status.set_wrap(true);
    status.set_xalign(0.0);
    let cancel = gtk4::Button::with_label("Cancel sign-in");
    let retry = gtk4::Button::with_label("Reload X");
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    bar.append(&retry);
    bar.append(&cancel);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.append(&gtk4::Label::new(Some(
        "Tapeur · Secure sign-in at https://x.com",
    )));
    content.append(&status);
    content.append(&web);
    content.append(&bar);
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Sign in to X — Tapeur")
        .default_width(720)
        .default_height(820)
        .child(&content)
        .build();
    let weak = window.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(w) = weak.upgrade() {
            w.close();
        }
    });
    let weak = web.downgrade();
    retry.connect_clicked(move |_| {
        if let Some(w) = weak.upgrade() {
            w.load_uri(LOGIN);
        }
    });
    let label = status.clone();
    web.connect_decide_policy(move |_, decision, kind| {
        if kind == webkit6::PolicyDecisionType::NavigationAction {
            let allowed = decision.downcast_ref::<webkit6::NavigationPolicyDecision>()
                .and_then(|d| d.navigation_action()).and_then(|mut a| a.request())
                .and_then(|r| r.uri()).is_some_and(|uri| allowed_url(&uri));
            if allowed { decision.use_(); } else {
                decision.ignore();
                if decision.downcast_ref::<webkit6::NavigationPolicyDecision>()
                    .and_then(|d| d.navigation_action()).is_some_and(|mut a| a.is_user_gesture()) {
                    label.set_text("This sign-in window only opens https://x.com. Use X username/password, not Google or Apple.");
                }
            }
            true
        } else if kind == webkit6::PolicyDecisionType::NewWindowAction {
            decision.ignore();
            label.set_text("Pop-up sign-in is not supported. Use your X username and password.");
            true
        } else { false }
    });
    web.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    network.connect_download_started(|_, download| download.cancel());
    let label = status.clone();
    web.connect_load_failed(move |_, _, _, _| {
        label.set_text("X could not load. Check your connection, then Reload X, or cancel. No browser profile is needed.");
        true
    });
    let label = status.clone();
    web.connect_load_failed_with_tls_errors(move |_, _, _, _| {
        label.set_text("X's secure connection could not be verified. Sign-in is blocked; do not enter credentials.");
        true
    });
    let label = status.clone();
    web.connect_load_changed(move |_, event| {
        if event == webkit6::LoadEvent::Committed {
            label.set_text("Sign in on X's own page below. Tapeur never reads your password. Close this window to cancel.");
        }
    });
    let label = status.clone();
    web.connect_web_process_terminated(move |_, _| {
        label.set_text("The X sign-in page stopped. Reload X to retry, or cancel.");
    });
    let manager = network.cookie_manager().expect("ephemeral cookie manager");
    let done = Rc::new(Cell::new(false));
    let weak = web.downgrade();
    let application = app.downgrade();
    manager.connect_changed(move |manager| {
        let Some(web) = weak.upgrade() else {
            return;
        };
        if done.get() || !web.uri().is_some_and(|uri| allowed_url(&uri)) {
            return;
        }
        let done = done.clone();
        let application = application.clone();
        let weak = weak.clone();
        let user_agent = user_agent.clone();
        manager.cookies("https://x.com/", gio::Cancellable::NONE, move |result| {
            if done.get()
                || !weak
                    .upgrade()
                    .and_then(|w| w.uri())
                    .is_some_and(|u| allowed_url(&u))
            {
                return;
            }
            let Ok(cookies) = result else {
                return;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let mut parts = Vec::new();
            for mut cookie in cookies {
                let name = cookie.name().unwrap_or_default();
                if !matches!(name.as_str(), "auth_token" | "ct0") {
                    continue;
                }
                if !trusted_cookie(
                    &cookie.domain().unwrap_or_default(),
                    &cookie.path().unwrap_or_default(),
                    cookie.is_secure(),
                    cookie.expires().map(|d| d.to_unix()),
                    now,
                ) {
                    return;
                }
                if name == "auth_token" && !cookie.is_http_only() {
                    return;
                }
                parts.push(format!("{name}={}", cookie.value().unwrap_or_default()));
            }
            let cookie = parts.join("; ");
            if crate::api::Session::from_login(&cookie, &user_agent).is_err() {
                return;
            }
            done.set(true);
            let response =
                serde_json::json!({"cookie": cookie, "user_agent": user_agent}).to_string();
            let _ = std::io::stdout().write_all(response.as_bytes());
            let _ = std::io::stdout().flush();
            if let Some(app) = application.upgrade() {
                app.quit();
            }
        });
    });
    web.load_uri(LOGIN);
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origin_cookie_and_ipc_boundaries() {
        assert!(allowed_url(LOGIN));
        assert!(allowed_url("https://x.com:443/home"));
        for url in [
            "http://x.com/",
            "https://x.com.evil/",
            "https://evil/x.com",
            "https://x.com@evil/",
            "https://user@x.com/",
            "https://x.com:444/",
            "file:///tmp/a",
            "javascript:alert(1)",
            "https://sub.x.com/",
        ] {
            assert!(!allowed_url(url), "{url}");
        }
        assert!(trusted_cookie(".x.com", "/", true, Some(11), 10));
        for (domain, path, secure, expiry) in [
            ("evil.com", "/", true, None),
            ("sub.x.com", "/", true, None),
            ("x.com", "/i", true, None),
            ("x.com", "/", false, None),
            ("x.com", "/", true, Some(10)),
        ] {
            assert!(!trusted_cookie(domain, path, secure, expiry, 10));
        }
        assert!(
            decode(br#"{"cookie":"auth_token=fixture; ct0=csrf","user_agent":"Test/1"}"#).is_ok()
        );
        for input in [
            r#"{"cookie":"auth_token=fixture","user_agent":"Test/1"}"#,
            r#"{"cookie":"auth_token=a; auth_token=b; ct0=c","user_agent":"Test/1"}"#,
            r#"{"cookie":"auth_token=a; ct0=c","user_agent":"bad\r\nheader"}"#,
            r#"{"cookie":"auth_token=a; ct0=c","user_agent":"Test/1","extra":true}"#,
            "garbage",
        ] {
            assert!(decode(input.as_bytes()).is_err());
        }
        assert!(decode(&vec![b'a'; LIMIT as usize + 1]).is_err());
    }
}
