//! WebKit runs on its own GTK main thread. Only public links go in, never credentials.
use gtk4::{gio, glib, prelude::*};
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Child, Command, Stdio},
    time::Duration,
};
use webkit6::prelude::*;

const LIMIT: usize = 8192;

fn base() -> std::path::PathBuf {
    glib::user_data_dir().join("tapeur")
}

pub fn remembered() -> bool {
    base().join("x-web").is_dir()
}

fn lock(base: &std::path::Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)?;
    let lock = std::fs::File::open(base)?;
    lock.try_lock()?;
    Ok(lock)
}

fn configure(base: &std::path::Path, enable: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let _guard = lock(base)?;
    let dir = base.join("x-web");
    if enable {
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    } else {
        std::fs::remove_dir_all(dir)
    }
}

pub fn remember(enable: bool) -> bool {
    configure(&base(), enable).is_ok()
}

fn network(dir: &std::path::Path) -> Option<webkit6::NetworkSession> {
    use std::os::unix::fs::PermissionsExt;
    let meta = dir.symlink_metadata().ok()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return None;
    }
    let session = webkit6::NetworkSession::new(
        Some(dir.join("data").to_str()?),
        Some(dir.join("cache").to_str()?),
    );
    session.set_persistent_credential_storage_enabled(false);
    session.cookie_manager()?.set_persistent_storage(
        dir.join("cookies.sqlite").to_str()?,
        webkit6::CookiePersistentStorage::Sqlite,
    );
    Some(session)
}

#[test]
fn web_profile_is_opt_in_exclusive_and_separate() {
    let dir = std::env::temp_dir().join(format!("tapeur-profile-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert!(!dir.join("x-web").exists());
    configure(&dir, true).unwrap();
    let guard = lock(&dir).unwrap();
    assert!(configure(&dir, false).is_err());
    assert!(dir.join("x-web").is_dir());
    drop(guard);
    configure(&dir, false).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

pub struct Host {
    child: Child,
    socket: UnixStream,
}
impl Host {
    fn start(saved: bool) -> io::Result<Self> {
        let (socket, peer) = UnixStream::pair()?;
        let timeout = Some(Duration::from_secs(12));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let child = Command::new(std::env::current_exe()?)
            .arg(if saved {
                "--saved-x-window"
            } else {
                "--x-window"
            })
            .stdin(Stdio::from(OwnedFd::from(peer)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self { child, socket })
    }
    pub fn open(host: &mut Option<Self>, url: &str, saved: bool) -> io::Result<()> {
        if !valid_request(url) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if host.is_none() {
            *host = Some(Self::start(saved)?);
        }
        let result = exchange(&mut host.as_mut().unwrap().socket, url);
        if result.is_err() {
            *host = None;
        }
        result
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn exchange(socket: &mut UnixStream, url: &str) -> io::Result<()> {
    socket.write_all(format!("{url}\n").as_bytes())?;
    let mut ack = [0];
    socket.read_exact(&mut ack)?;
    if ack != [1] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
fn valid_request(url: &str) -> bool {
    url.len() <= LIMIT
        && url.bytes().all(|c| c.is_ascii_graphic() && c != b'\\')
        && url.starts_with("https://x.com/")
        && crate::login::allowed_url(url)
}
pub fn helper(saved: bool) -> i32 {
    use std::os::unix::fs::FileTypeExt;
    if !std::fs::metadata("/proc/self/fd/0").is_ok_and(|m| m.file_type().is_socket()) {
        return 2;
    }
    let Ok(fd) = io::stdin().as_fd().try_clone_to_owned() else {
        return 2;
    };
    let socket = UnixStream::from(fd);
    if socket.peer_addr().is_err() || socket.set_nonblocking(true).is_err() {
        return 2;
    }
    let app = gtk4::Application::builder()
        .application_id("com.sapiens.tapeur.web")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let css = gtk4::CssProvider::new();
        css.load_from_data(
            "window { background: #282828; color: #f1e9da; font-family: Inter; }
            button { background: #3c3836; color: #f1e9da; border-radius: 8px; min-height: 32px; }
            button:hover, button:focus { outline: 2px solid #d3869b; }
            button.done { background: #d3869b; color: #282828; }",
        );
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let (network, guard) = if saved {
            let base = base();
            let Ok(guard) = lock(&base) else {
                app.quit();
                return;
            };
            let Some(network) = network(&base.join("x-web")) else {
                app.quit();
                return;
            };
            (network, Some(guard))
        } else {
            (webkit6::NetworkSession::new_ephemeral(), None)
        };
        let mut current: Option<Panel> = None;
        network.connect_download_started(|_, d| d.cancel());
        let Ok(mut pipe) = socket.try_clone() else {
            app.quit();
            return;
        };
        let app = app.clone();
        // Keep the network session alive even after the user closes the page.
        let hold = app.hold();
        let mut pending = Vec::new();
        use glib::IOCondition as IO;
        glib::source::unix_fd_add_local(
            pipe.as_raw_fd(),
            IO::IN | IO::HUP | IO::ERR,
            move |_, condition| {
                let _keep_alive = (&hold, &guard);
                let mut chunk = [0; LIMIT + 1];
                if !condition.intersects(IO::HUP | IO::ERR)
                    && let Ok(n @ 1..) = pipe.read(&mut chunk)
                    && pending.len() + n <= LIMIT + 1
                {
                    pending.extend_from_slice(&chunk[..n]);
                    if !pending.ends_with(b"\n") {
                        return glib::ControlFlow::Continue;
                    }
                    pending.pop();
                    if let Ok(url) = std::str::from_utf8(&pending)
                        && valid_request(url)
                    {
                        // Acknowledge presentation only, not success on X.
                        if let Some(panel) = current.as_ref().filter(|p| p.window.is_visible()) {
                            panel.window.present();
                            if *panel.original.borrow() != url {
                                panel.original.replace(url.to_owned());
                                panel.web.load_uri(url);
                            }
                        } else {
                            current = Some(present(&app, &network, url));
                        }
                        pending.clear();
                        if pipe.write_all(&[1]).is_ok() {
                            return glib::ControlFlow::Continue;
                        }
                    }
                }
                app.quit();
                glib::ControlFlow::Break
            },
        );
    });
    app.run_with_args::<&str>(&[]).value()
}
struct Panel {
    window: gtk4::ApplicationWindow,
    web: webkit6::WebView,
    original: std::rc::Rc<std::cell::RefCell<String>>,
}
fn present(app: &gtk4::Application, network: &webkit6::NetworkSession, url: &str) -> Panel {
    let web = webkit6::WebView::builder()
        .network_session(network)
        .vexpand(true)
        .hexpand(true)
        .build();
    if let Some(settings) = WebViewExt::settings(&web) {
        settings.set_enable_developer_extras(false);
        settings.set_enable_write_console_messages_to_stdout(false);
    }
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    bar.set_margin_top(10);
    bar.set_margin_bottom(10);
    bar.set_margin_start(12);
    bar.set_margin_end(12);
    let status = gtk4::Label::new(Some("x.com  ·  Check your account before confirming"));
    status.set_wrap(true);
    status.set_hexpand(true);
    status.set_xalign(0.);
    let back = gtk4::Button::with_label("Back");
    let reopen = gtk4::Button::with_label("Restart action");
    reopen.set_tooltip_text(Some(
        "Reopen the original page after signing in. Unsaved edits on X may be lost.",
    ));
    let done = gtk4::Button::with_label("Close");
    done.add_css_class("done");
    bar.append(&back);
    bar.append(&status);
    bar.append(&reopen);
    bar.append(&done);
    content.append(&bar);
    content.append(&web);
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Tapeur · https://x.com")
        .default_width(if url.starts_with("https://x.com/intent/") {
            760
        } else {
            1050
        })
        .default_height(780)
        .child(&content)
        .build();
    let weak = window.downgrade();
    done.connect_clicked(move |_| {
        if let Some(w) = weak.upgrade() {
            w.close();
        }
    });
    let weak = window.downgrade();
    web.connect_close(move |_| {
        if let Some(w) = weak.upgrade() {
            w.close();
        }
    });
    let weak = web.downgrade();
    back.connect_clicked(move |_| {
        if let Some(w) = weak.upgrade()
            && w.can_go_back()
        {
            w.go_back();
        }
    });
    let weak = web.downgrade();
    let original = std::rc::Rc::new(std::cell::RefCell::new(url.to_owned()));
    let restart = original.clone();
    reopen.connect_clicked(move |_| {
        if let Some(w) = weak.upgrade() {
            w.load_uri(&restart.borrow());
        }
    });
    let label = status.clone();
    web.connect_decide_policy(move |_, decision, kind| {
        match kind {
            webkit6::PolicyDecisionType::NavigationAction => {
                if decision
                    .downcast_ref::<webkit6::NavigationPolicyDecision>()
                    .and_then(|d| d.navigation_action())
                    .and_then(|mut a| a.request())
                    .and_then(|r| r.uri())
                    .is_some_and(|u| crate::login::allowed_url(&u))
                {
                    return false;
                }
            }
            webkit6::PolicyDecisionType::NewWindowAction => (),
            _ => return false,
        }
        decision.ignore();
        label.set_text("Only x.com opens here. Pop-ups are blocked.");
        true
    });
    web.connect_permission_request(|_, r| {
        r.deny();
        true
    });
    let label = status.clone();
    web.connect_load_changed(move |w, event| {
        back.set_sensitive(w.can_go_back());
        if event == webkit6::LoadEvent::Started {
            label.set_text("x.com  ·  Check your account before confirming");
        }
    });
    let label = status.clone();
    web.connect_load_failed(move |_, _, _, _| {
        label.set_text("Could not load X. Restart the action or use your browser.");
        true
    });
    web.connect_web_process_terminated(move |_, _| {
        status.set_text("X stopped. Check before trying again.")
    });
    window.present();
    web.load_uri(url);
    Panel {
        window,
        web,
        original,
    }
}
#[test]
fn only_x_pages_cross_the_private_channel() {
    for bad in [
        "https://x.com.evil/home",
        "https://user@x.com/home",
        "https://x.com/home\nhttps://x.com/messages",
        "http://x.com/home",
        "https://x.com:444/home",
        "file:///tmp/post",
    ] {
        assert!(!valid_request(bad));
    }
    assert!(!valid_request(&format!(
        "https://x.com/{}",
        "x".repeat(LIMIT)
    )));
    let (mut client, mut server) = UnixStream::pair().unwrap();
    let worker = std::thread::spawn(move || {
        for ack in [1, 0] {
            let mut buf = [0; 19];
            server.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"https://x.com/home\n");
            server.write_all(&[ack]).unwrap();
        }
    });
    assert!(valid_request("https://x.com/home"));
    assert!(exchange(&mut client, "https://x.com/home").is_ok());
    assert!(exchange(&mut client, "https://x.com/home").is_err());
    worker.join().unwrap();
}
