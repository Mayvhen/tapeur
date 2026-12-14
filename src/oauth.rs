//! X OAuth 2.0 public native client. All operations run on the account worker.
use crate::api::Profile;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gtk4::gio;
use keyring::{Entry, Error};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const REDIRECT: &str = "http://127.0.0.1:47832/callback";
// Home timelines use tweet.read and users.read, not a separate timeline scope.
const SCOPES: &str = "tweet.read users.read tweet.write like.write like.read media.write offline.access dm.read dm.write bookmark.read follows.read";
const KEYRING: &str = "Unlock the desktop keyring and retry. No file fallback is used.";
const INVALID: &str = "Invalid X account data. Sign in again.";
const CHANGED: &str = "The selected X account changed. Retry from the correct account.";
const CANCELLED: &str = "X sign-in cancelled.";

#[derive(Default)]
pub struct Accounts {
    entry: Option<Entry>,
    // A single keyring update commits both credentials and selection (first row).
    rows: Vec<Account>,
    pending_rotation: bool,
}

struct Account {
    profile: Profile,
    client: String,
    grant: Grant,
    verified: bool,
}

struct Grant {
    access: String,
    refresh: String,
    expires: u64,
}

impl Accounts {
    pub fn profiles(&self) -> Vec<Profile> {
        self.rows.iter().map(|a| a.profile.clone()).collect()
    }

    pub fn active(&self) -> Option<String> {
        self.rows.first().map(|a| a.profile.id.clone())
    }

    pub fn client_id(&self) -> String {
        self.rows
            .first()
            .map(|a| a.client.clone())
            .unwrap_or_default()
    }

    pub fn restore(&mut self) -> Result<(), String> {
        self.flush_rotation()?;
        if self.entry.is_none() {
            self.entry = Some(
                Entry::new("com.sapiens.tapeur.oauth2", "x-accounts-v1").map_err(|_| KEYRING)?,
            );
        }
        self.rows.clear();
        let saved = match self.entry.as_ref().unwrap().get_password() {
            Ok(s) => s,
            Err(Error::NoEntry) => return Ok(()),
            Err(_) => return Err(KEYRING.into()),
        };
        let data: Vec<Value> = serde_json::from_str(&saved).map_err(|_| INVALID)?;
        let mut rows = Vec::new();
        for row in data {
            let profile = profile(&row)?;
            if rows.iter().any(|a: &Account| a.profile.id == profile.id) {
                return Err(INVALID.into());
            }
            rows.push(Account {
                profile,
                client: client_id(field(&row, "client")?)?.into(),
                grant: Grant {
                    access: secret(&row, "access")?.into(),
                    refresh: secret(&row, "refresh")?.into(),
                    expires: row["expires"].as_u64().ok_or(INVALID)?,
                },
                verified: false,
            });
        }
        self.rows = rows;
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        let entry = self.entry.as_ref().ok_or(KEYRING)?;
        if self.rows.is_empty() {
            return match entry.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => Ok(()),
                Err(_) => Err(KEYRING.into()),
            };
        }
        let rows = self.rows.iter().map(|a| json!({
            "id": a.profile.id, "name": a.profile.name, "username": a.profile.handle,
            "profile_image_url": a.profile.avatar, "client": a.client,
            "access": a.grant.access, "refresh": a.grant.refresh, "expires": a.grant.expires,
        })).collect();
        entry
            .set_password(&Value::Array(rows).to_string())
            .map_err(|_| KEYRING.into())
    }

    fn flush_rotation(&mut self) -> Result<(), String> {
        if self.pending_rotation {
            self.save()?;
            self.pending_rotation = false;
        }
        Ok(())
    }

    pub fn add(&mut self, client: &str, cancel: &AtomicBool) -> Result<(), String> {
        let client = client_id(client.trim())?;
        check_cancel(cancel)?;
        self.restore()?;
        let verifier = random_string()?;
        let state = random_string()?;
        let uri = authorization_uri(client, &state, &verifier);
        let listener = TcpListener::bind("127.0.0.1:47832").map_err(
            |_| "X sign-in needs local port 47832. Close other sign-in windows and retry.",
        )?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Cannot start X sign-in.")?;
        check_cancel(cancel)?;
        gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
            .map_err(|_| "Cannot open the default browser for X sign-in.")?;
        let code = wait_for_code(listener, &state, cancel)?;
        check_cancel(cancel)?;
        let grant = exchange(
            &[
                ("grant_type", "authorization_code"),
                ("client_id", client),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("code_verifier", &verifier),
            ],
            None,
        )?;
        check_cancel(cancel)?;
        let profile = me(&grant.access)?;
        check_cancel(cancel)?;
        self.install(Account {
            profile,
            client: client.into(),
            grant,
            verified: true,
        })
    }

    fn install(&mut self, account: Account) -> Result<(), String> {
        let previous = self
            .rows
            .iter()
            .position(|a| a.profile.id == account.profile.id)
            .map(|i| (i, self.rows.remove(i)));
        self.rows.insert(0, account);
        if let Err(e) = self.save() {
            self.rows.remove(0);
            if let Some((i, old)) = previous {
                self.rows.insert(i, old);
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn switch(&mut self, id: &str) -> Result<(), String> {
        let i = self
            .rows
            .iter()
            .position(|a| a.profile.id == id)
            .ok_or(CHANGED)?;
        self.rows.swap(0, i);
        if let Err(e) = self.save() {
            self.rows.swap(0, i);
            return Err(e);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let i = self
            .rows
            .iter()
            .position(|a| a.profile.id == id)
            .ok_or(CHANGED)?;
        let old = self.rows.remove(i);
        if let Err(e) = self.save() {
            self.rows.insert(i, old);
            return Err(e);
        }
        Ok(())
    }

    pub fn token(&mut self, expected_id: &str) -> Result<String, String> {
        self.token_with(expected_id, refresh, me)
    }

    fn token_with(
        &mut self,
        expected_id: &str,
        renew: impl FnOnce(&str, &str) -> Result<Grant, String>,
        identify: impl FnOnce(&str) -> Result<Profile, String>,
    ) -> Result<String, String> {
        let active = self
            .rows
            .first_mut()
            .filter(|a| a.profile.id == expected_id)
            .ok_or(CHANGED)?;
        if active.grant.expires <= now()? + 60 {
            active.grant = renew(&active.client, &active.grant.refresh)?;
            active.verified = false;
            // X may invalidate the previous refresh token immediately. Save before /me,
            // even if verification later fails; retry failed writes, not the old grant.
            self.pending_rotation = true;
        }
        self.flush_rotation()?;
        let active = &mut self.rows[0];
        if !active.verified {
            let profile = identify(&active.grant.access)?;
            if profile.id != expected_id {
                return Err("X returned a different account. Sign in again.".into());
            }
            active.profile = profile;
            active.verified = true;
        }
        Ok(active.grant.access.clone())
    }
}

fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| "Check the system clock.".into())
}

fn client_id(s: &str) -> Result<&str, String> {
    if (1..=256).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~=".contains(&b))
    {
        Ok(s)
    } else {
        Err("Enter the OAuth 2.0 Client ID for an X Native App.".into())
    }
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| INVALID.into())
}

fn secret<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    let s = field(v, key)?;
    if s.bytes().all(|b| b.is_ascii_graphic()) {
        Ok(s)
    } else {
        Err(INVALID.into())
    }
}

fn profile(data: &Value) -> Result<Profile, String> {
    let id = field(data, "id")?;
    let handle = field(data, "username")?;
    if !id.bytes().all(|b| b.is_ascii_digit())
        || !handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(INVALID.into());
    }
    Ok(Profile {
        id: id.into(),
        name: field(data, "name")?.into(),
        handle: handle.into(),
        avatar: data["profile_image_url"]
            .as_str()
            .filter(|s| s.starts_with("https://pbs.twimg.com/"))
            .map(str::to_owned),
        ..Default::default()
    })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

fn response(
    result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Value, String> {
    let mut res = result.map_err(|e| match e {
        ureq::Error::StatusCode(400 | 401 | 403) => {
            "X rejected authorization. Check the Native App settings and sign in again."
        }
        ureq::Error::StatusCode(429) => "X rate limit reached. Retry later.",
        _ => "Cannot reach X for authorization. Retry later.",
    })?;
    if !res.status().is_success() {
        return Err(INVALID.into());
    }
    res.body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_json()
        .map_err(|_| INVALID.into())
}

fn me(access: &str) -> Result<Profile, String> {
    let data = response(
        agent()
            .get("https://api.x.com/2/users/me?user.fields=profile_image_url")
            .header("Authorization", format!("Bearer {access}"))
            .call(),
    )?;
    profile(&data["data"])
}

fn refresh(client: &str, old: &str) -> Result<Grant, String> {
    exchange(
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client),
            ("refresh_token", old),
        ],
        Some(old),
    )
}

fn exchange(form: &[(&str, &str)], old: Option<&str>) -> Result<Grant, String> {
    let started = now()?;
    let value = response(
        agent()
            .post("https://api.x.com/2/oauth2/token")
            .send_form(form.iter().copied()),
    )?;
    parse_grant(&value, old, started)
}

fn parse_grant(v: &Value, old: Option<&str>, started: u64) -> Result<Grant, String> {
    if !field(v, "token_type")?.eq_ignore_ascii_case("bearer") {
        return Err(INVALID.into());
    }
    let refresh = match v.get("refresh_token") {
        Some(_) => secret(v, "refresh_token")?,
        None => old.ok_or("X did not grant offline access. Authorize the account again.")?,
    };
    let ttl = v["expires_in"]
        .as_u64()
        .filter(|n| *n > 60)
        .ok_or(INVALID)?;
    Ok(Grant {
        access: secret(v, "access_token")?.into(),
        refresh: refresh.into(),
        expires: started.checked_add(ttl).ok_or(INVALID)?,
    })
}

fn random_string() -> Result<String, String> {
    let mut bytes = [0; 32];
    openssl::rand::rand_bytes(&mut bytes).map_err(|_| "Cannot start secure sign-in.")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn authorization_uri(client: &str, state: &str, verifier: &str) -> String {
    let challenge = URL_SAFE_NO_PAD.encode(openssl::sha::sha256(verifier.as_bytes()));
    let mut uri = url::Url::parse("https://x.com/i/oauth2/authorize").unwrap();
    uri.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", REDIRECT),
        ("scope", SCOPES),
        ("state", state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    uri.as_str().replace('+', "%20")
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn wait_for_code(
    listener: TcpListener,
    state: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let end = Instant::now() + Duration::from_secs(180);
    while Instant::now() < end {
        check_cancel(cancel)?;
        match listener.accept() {
            Ok((mut stream, _)) => {
                let result = read_callback(&mut stream, state, cancel, end);
                let (status, text) = if result.is_some() {
                    (
                        "200 OK",
                        "Return to Tapeur to check sign-in. You may close this tab.",
                    )
                } else {
                    ("400 Bad Request", "Invalid callback.")
                };
                if stream
                    .set_write_timeout(Some(Duration::from_millis(200)))
                    .is_ok()
                {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{text}"
                    );
                }
                if let Some(result) = result {
                    return result;
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(_) => return Err("Cannot receive the X sign-in callback.".into()),
        }
    }
    Err("X sign-in timed out. Try again.".into())
}

fn read_callback(
    stream: &mut TcpStream,
    state: &str,
    cancel: &AtomicBool,
    end: Instant,
) -> Option<Result<String, String>> {
    stream
        .set_read_timeout(Some(Duration::from_millis(250)))
        .ok()?;
    let until = end.min(Instant::now() + Duration::from_secs(2));
    let mut buf = [0; 16384];
    let mut n = 0;
    while Instant::now() < until && !cancel.load(Ordering::Relaxed) {
        let count = stream.read(&mut buf[n..]).ok()?;
        if count == 0 {
            break;
        }
        n += count;
        if buf[..n].ends_with(b"\r\n\r\n") {
            return callback(std::str::from_utf8(&buf[..n]).ok()?, state);
        }
    }
    None
}

// Ignore unrelated loopback traffic; only a matching state can finish or deny consent.
fn callback(request: &str, state: &str) -> Option<Result<String, String>> {
    let mut lines = request.split("\r\n");
    let query = lines
        .next()?
        .strip_prefix("GET /callback?")?
        .strip_suffix(" HTTP/1.1")?;
    let mut hosts = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"));
    if hosts.next()?.1.trim() != "127.0.0.1:47832" || hosts.next().is_some() {
        return None;
    }
    let (mut matched, mut code, mut error) = (false, None, false);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" if !matched && value == state => matched = true,
            "code"
                if code.is_none()
                    && !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_graphic()) =>
            {
                code = Some(value.into_owned())
            }
            "error" if !error => error = true,
            "state" | "code" | "error" => return None,
            _ => (),
        }
    }
    match (matched, error, code) {
        (true, false, Some(code)) => Some(Ok(code)),
        (true, true, None) => Some(Err("X sign-in was not authorized.".into())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring::mock::MockCredential;

    fn accounts() -> Accounts {
        Accounts {
            entry: Some(Entry::new_with_credential(Box::new(
                MockCredential::default(),
            ))),
            ..Default::default()
        }
    }

    fn account(id: &str) -> Account {
        Account {
            profile: profile(&json!({"id":id,"name":"Test","username":"tester"})).unwrap(),
            client: format!("client{id}"),
            grant: Grant {
                access: format!("access{id}"),
                refresh: format!("refresh{id}"),
                expires: u64::MAX,
            },
            verified: true,
        }
    }

    #[test]
    fn pkce_rfc7636_and_callback_binding() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let uri = authorization_uri("client", "state", verifier);
        assert!(uri.contains("code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(uri.contains("code_challenge_method=S256"));
        assert!(!uri.contains(verifier));
        let parse = |q| {
            callback(
                &format!("GET /callback?{q} HTTP/1.1\r\nHost: 127.0.0.1:47832\r\n\r\n"),
                "s",
            )
        };
        assert_eq!(parse("code=a%2Bb&state=s").unwrap().unwrap(), "a+b");
        assert!(parse("state=s&error=denied").unwrap().is_err());
        for q in [
            "code=a",
            "code=a&state=b",
            "state=s&state=s&code=a",
            "state=s&code=a&code=b",
            "state=s&error=x&code=b",
        ] {
            assert!(parse(q).is_none());
        }
    }

    #[test]
    fn selection_persists_and_wrong_identity_is_never_returned() {
        let mut a = accounts();
        a.restore().unwrap();
        assert!(a.active().is_none());
        a.install(account("1")).unwrap();
        a.install(account("2")).unwrap();
        a.switch("1").unwrap();
        a.restore().unwrap();
        assert_eq!(a.client_id(), "client1");
        assert!(
            a.token_with("2", |_, _| unreachable!(), |_| unreachable!())
                .is_err()
        );
        assert!(
            a.token_with("1", |_, _| unreachable!(), |_| Ok(account("2").profile))
                .is_err()
        );
        assert_eq!(
            a.token_with("1", |_, _| unreachable!(), |_| Ok(account("1").profile))
                .unwrap(),
            "access1"
        );
        a.remove("1").unwrap();
        assert_eq!(a.active().as_deref(), Some("2"));
        a.remove("2").unwrap();
        a.restore().unwrap();
        assert!(a.profiles().is_empty());
    }

    #[test]
    fn failed_rotation_write_retries_before_verifying_or_returning_access() {
        let mut a = accounts();
        let mut expired = account("1");
        expired.grant.expires = 0;
        a.install(expired).unwrap();
        let mock: &MockCredential = a
            .entry
            .as_ref()
            .unwrap()
            .get_credential()
            .downcast_ref()
            .unwrap();
        mock.set_error(Error::PlatformFailure(Box::new(std::io::Error::other(
            "private",
        ))));
        let err = a
            .token_with(
                "1",
                |client, old| {
                    assert_eq!((client, old), ("client1", "refresh1"));
                    Ok(account("3").grant)
                },
                |_| unreachable!(),
            )
            .unwrap_err();
        assert!(!err.contains("private"));
        assert!(
            a.token_with("1", |_, _| unreachable!(), |_| Err("offline".into()))
                .is_err()
        );
        a.restore().unwrap();
        assert_eq!(a.rows[0].grant.refresh, "refresh3");
        assert!(!a.rows[0].verified);
    }

    #[test]
    fn offline_grant_requires_refresh_and_preserves_unrotated_token() {
        let v = json!({"token_type":"bearer","access_token":"new","expires_in":7200});
        assert!(parse_grant(&v, None, 0).is_err());
        assert_eq!(parse_grant(&v, Some("old"), 0).unwrap().refresh, "old");
    }
}
