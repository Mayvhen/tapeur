//! Read-only X backend: public contract discovery, fresh Rust signing, and HAR fallback.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};

const OPS: &[&str] = &[
    "HomeTimeline",
    "HomeLatestTimeline",
    "SearchTimeline",
    "Bookmarks",
    "UserByScreenName",
    "UserTweets",
    "UserTweetsAndReplies",
    "UserMedia",
    "TweetDetail",
];
// Twikit c3b7220 client/v11.py:19,109-113: authenticated GET, no query/body.
// https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/client/v11.py
const IDENTITY_PATH: &str = "/1.1/account/settings.json";
const IMPORT_HELP: &str =
    "Use Sign in to X, or the advanced Cookie/HAR fallback. Shell commands are never executed.";

#[derive(Clone)]
pub struct Session {
    requests: BTreeMap<String, Captured>,
    headers: BTreeMap<String, String>,
}

#[derive(Clone)]
pub(crate) struct Captured {
    pub method: String,
    pub path: String,
    pub params: BTreeMap<String, Value>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Post {
    pub liked: bool,
    pub viewer_like: Option<bool>,
    pub viewer_repost: Option<bool>,
    pub reposted: bool,
    pub id: String,
    pub text: String,
    pub name: String,
    pub handle: String,
    pub created: String,
    pub created_unix: Option<i64>,
    pub likes: u64,
    pub reposts: u64,
    pub replies: u64,
    pub avatar: Option<String>,
    pub media: Vec<Media>,
    pub reply_to: Option<String>,
    pub reply_to_id: Option<String>,
    pub reply_parent: Option<Arc<Post>>,
    pub reposted_by: Option<String>,
    pub quote: Option<Box<Post>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MediaKind {
    Photo,
    Video,
    Gif,
}

#[derive(Clone, Debug)]
pub struct Media {
    pub kind: MediaKind,
    pub preview: Option<String>,
    pub playback: Option<String>,
    pub alt: String,
    pub aspect: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub handle: String,
    pub bio: String,
    pub website: Option<String>,
    pub location: String,
    pub joined: String,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub followers: u64,
    pub following: u64,
    pub posts: u64,
}

pub struct Page {
    pub posts: Vec<Post>,
    pub cursor: Option<String>,
    pub profile: Option<Box<Profile>>,
}

pub struct Client {
    session: Session,
    agent: ureq::Agent,
    signer: crate::signing::Signer,
    pub status: String,
    profile: Option<Profile>,
    own_handle: Option<String>,
}

impl Session {
    pub(crate) fn to_saved(&self) -> Result<String, String> {
        let cookie = self
            .headers
            .get("cookie")
            .ok_or("Session has no cookies to remember.")?;
        let headers = cookie_headers(cookie)?;
        let mut saved = json!({"version": 1, "cookie": headers["cookie"]});
        if let Some(user_agent) = self.headers.get("user-agent") {
            saved["user_agent"] = json!(user_agent);
        }
        let saved = saved.to_string();
        Self::from_saved(&saved)?;
        Ok(saved)
    }

    pub(crate) fn from_saved(saved: &str) -> Result<Self, String> {
        const INVALID: &str =
            "Saved sign-in is invalid. Sign in again or forget the saved sign-in.";
        if saved.len() > 40 * 1024 {
            return Err(INVALID.into());
        }
        let value: Value = serde_json::from_str(saved).map_err(|_| INVALID)?;
        let object = value.as_object().ok_or(INVALID)?;
        if object
            .keys()
            .any(|key| !["version", "cookie", "user_agent"].contains(&key.as_str()))
        {
            return Err(INVALID.into());
        }
        if value["version"].as_u64() != Some(1) {
            return Err("Saved sign-in has an unsupported version. Sign in again or forget the saved sign-in.".into());
        }
        let cookie = value["cookie"].as_str().ok_or(INVALID)?;
        let headers = cookie_headers(cookie).map_err(|_| INVALID)?;
        if headers["cookie"] != cookie {
            return Err(INVALID.into());
        }
        if let Some(user_agent) = object.get("user_agent") {
            return Self::from_login(cookie, user_agent.as_str().ok_or(INVALID)?)
                .map_err(|_| INVALID.into());
        }
        Ok(Self {
            requests: BTreeMap::new(),
            headers,
        })
    }

    pub fn from_login(cookie: &str, user_agent: &str) -> Result<Self, String> {
        if user_agent.is_empty()
            || user_agent.len() > 1024
            || !user_agent.bytes().all(|b| (32..127).contains(&b))
        {
            return Err("Invalid sign-in response.".into());
        }
        let mut headers = cookie_headers(cookie)?;
        headers.insert("user-agent".into(), user_agent.into());
        Ok(Self {
            requests: BTreeMap::new(),
            headers,
        })
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        if input.len() > 32 << 20 {
            return Err("Capture exceeds 32 MiB; export fewer requests.".into());
        }
        if !input.trim_start().starts_with('{') {
            let headers = cookie_headers(input.trim())?;
            return Ok(Self {
                requests: BTreeMap::new(),
                headers,
            });
        }
        let root: Value = serde_json::from_str(input).map_err(|_| IMPORT_HELP.to_string())?;
        let entries: Vec<&Value> =
            if let Some(entries) = root.pointer("/log/entries").and_then(Value::as_array) {
                entries.iter().map(|e| &e["request"]).collect()
            } else if root.get("request").is_some() {
                vec![&root["request"]]
            } else {
                vec![&root]
            };
        let mut requests = BTreeMap::new();
        let mut session_headers: Option<BTreeMap<String, String>> = None;
        for request in entries {
            let method = request["method"].as_str().unwrap_or("");
            if !["GET", "POST"].contains(&method) {
                continue;
            }
            let Some(url) = request["url"].as_str() else {
                continue;
            };
            let Some(tail) = url.strip_prefix("https://x.com/i/api/graphql/") else {
                continue;
            };
            let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
            let Some((id, op)) = path.split_once('/') else {
                continue;
            };
            if !OPS.contains(&op)
                || id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            {
                continue;
            }
            let mut params = BTreeMap::new();
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                let (k, v) = pair.split_once('=').ok_or("Malformed captured query.")?;
                let k = decode(k)?;
                if !["variables", "features", "fieldToggles"].contains(&k.as_str()) {
                    return Err(
                        "Unsupported captured query parameter; export a standard GraphQL read."
                            .into(),
                    );
                }
                let v: Value = serde_json::from_str(&decode(v)?)
                    .map_err(|_| "Invalid captured GraphQL JSON.")?;
                if !v.is_object() {
                    return Err("Captured variables/features must be JSON objects.".into());
                }
                if params.insert(k, v).is_some() {
                    return Err("Duplicate query parameter.".into());
                }
            }
            if method == "POST" {
                if !params.is_empty() {
                    return Err("POST capture must use a JSON body, not query parameters.".into());
                }
                let body: Value = serde_json::from_str(
                    request["postData"]["text"]
                        .as_str()
                        .ok_or("Captured POST has no JSON body.")?,
                )
                .map_err(|_| "Invalid captured POST body.")?;
                let object = body
                    .as_object()
                    .ok_or("Captured POST body must be an object.")?;
                for (key, value) in object {
                    if key == "queryId" {
                        if value.as_str() != Some(id) {
                            return Err("Captured queryId does not match path.".into());
                        }
                        continue;
                    }
                    if !["variables", "features", "fieldToggles"].contains(&key.as_str())
                        || !value.is_object()
                    {
                        return Err("Unsupported captured POST field.".into());
                    }
                    params.insert(key.clone(), value.clone());
                }
            }
            if !params.contains_key("variables") {
                return Err("Captured read has no variables.".into());
            }
            if op == "UserByScreenName" && params["variables"].get("screenName").is_some() {
                return Err("Relay UserByScreenName is not the legacy profile contract; use Sign in to X or a legacy HAR.".into());
            }
            let mut headers = BTreeMap::new();
            for header in request["headers"].as_array().into_iter().flatten() {
                let (Some(name), Some(value)) = (header["name"].as_str(), header["value"].as_str())
                else {
                    continue;
                };
                let name = name.to_ascii_lowercase();
                if ![
                    "authorization",
                    "cookie",
                    "x-csrf-token",
                    "user-agent",
                    "x-twitter-auth-type",
                    "x-twitter-active-user",
                    "x-twitter-client-language",
                ]
                .contains(&name.as_str())
                {
                    continue;
                }
                if value.len() > 32768 || !value.bytes().all(|b| (32..127).contains(&b)) {
                    return Err("Invalid captured header.".into());
                }
                if headers.insert(name, value.to_string()).is_some() {
                    return Err("Duplicate captured header.".into());
                }
            }
            let cookies = headers.get("cookie").ok_or(
                "Capture has no Cookie header. Export HAR with sensitive data; keep it private.",
            )?;
            let mut normalized = cookie_headers(cookies)?;
            if headers.get("x-csrf-token") != normalized.get("x-csrf-token") {
                return Err("Captured CSRF header does not match ct0.".into());
            }
            let authorization = headers
                .get("authorization")
                .filter(|value| value.starts_with("Bearer ") && value.len() > 7)
                .ok_or("Capture is missing Bearer authorization.")?;
            normalized.insert("authorization".into(), authorization.clone());
            if let Some(user_agent) = headers.get("user-agent") {
                normalized.insert("user-agent".into(), user_agent.clone());
            }
            if let Some(old) = &session_headers
                && old["cookie"] != normalized["cookie"]
            {
                return Err("Capture mixes accounts; export one session only.".into());
            }
            session_headers = Some(normalized.clone());
            requests.insert(
                op.to_string(),
                Captured {
                    method: method.into(),
                    path: format!("/i/api/graphql/{path}"),
                    params,
                    headers: normalized,
                },
            );
        }
        if requests.is_empty() {
            return Err(format!(
                "No supported legacy GraphQL reads found. {IMPORT_HELP}"
            ));
        }
        let headers = session_headers.ok_or_else(|| IMPORT_HELP.to_string())?;
        Ok(Self { requests, headers })
    }
}

impl Client {
    pub fn new(session: Session) -> Result<Self, String> {
        let agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(25)))
            .max_redirects(0)
            .build()
            .into();
        let bootstrap = crate::discovery::bootstrap(&agent, &session.headers, &session.requests)?;
        let available = bootstrap
            .requests
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let status = format!(
            "Session acquired; checking Home access. Available: {available}. API access is not yet verified."
        );
        Ok(Self {
            session: Session {
                requests: bootstrap.requests,
                ..session
            },
            agent,
            signer: bootstrap.signer,
            status,
            profile: None,
            own_handle: None,
        })
    }

    pub fn feed(&mut self, kind: &str, query: &str, cursor: Option<&str>) -> Result<Page, String> {
        self.feed_with_reader(kind, query, cursor, Self::read)
    }

    fn feed_with_reader(
        &mut self,
        kind: &str,
        query: &str,
        cursor: Option<&str>,
        mut read: impl FnMut(&Self, &Captured) -> Result<Value, String>,
    ) -> Result<Page, String> {
        if query.len() > 4096 || cursor.is_some_and(|s| s.len() > 16384) {
            return Err("Query or cursor is too long.".into());
        }
        let profile_tab = match kind {
            "profile" | "me" => Some("posts"),
            _ => kind
                .strip_prefix("profile_")
                .or_else(|| kind.strip_prefix("me_")),
        };
        let own = kind == "me" || kind.starts_with("me_");
        let op = match kind {
            "home" => "HomeTimeline",
            "following" => "HomeLatestTimeline",
            "search" => "SearchTimeline",
            "bookmarks" => "Bookmarks",
            "profile" | "me" | "profile_posts" | "me_posts" | "profile_repost" | "me_repost" => {
                "UserTweets"
            }
            "profile_answer" | "me_answer" => "UserTweetsAndReplies",
            "profile_media" | "me_media" => "UserMedia",
            "thread" => "TweetDetail",
            _ => return Err("Unknown feed kind.".into()),
        };
        let mut request = self.capture(op)?;
        let vars = request
            .params
            .get_mut("variables")
            .and_then(Value::as_object_mut)
            .ok_or("Missing captured variables.")?;
        vars.remove("cursor");
        if let Some(cursor) = cursor {
            vars.insert("cursor".into(), json!(cursor));
        }
        if kind == "thread" {
            if !decimal(query) || query.len() > 20 {
                return Err("Enter a valid X post ID.".into());
            }
            vars.insert("focalTweetId".into(), json!(query));
        }
        if kind == "search" {
            if query.trim().is_empty() {
                return Err("Enter a search query.".into());
            }
            vars.insert("rawQuery".into(), json!(query));
        }
        if profile_tab.is_some() {
            if own && self.own_handle.is_none() {
                let identity = Captured {
                    method: "GET".into(),
                    path: IDENTITY_PATH.into(),
                    params: BTreeMap::new(),
                    // Discovered contracts contain the bearer header as well as session cookies.
                    headers: self.capture("UserByScreenName")?.headers,
                };
                let settings = read(self, &identity)
                    .map_err(|error| format!("Signed-in account lookup failed: {error}"))?;
                self.own_handle = Some(parse_own_handle(&settings)?.into());
            }
            let handle = if own {
                self.own_handle
                    .as_deref()
                    .ok_or("Signed-in account unavailable.")?
            } else {
                query.trim().trim_start_matches('@')
            };
            if !valid_handle(handle) {
                return Err("Enter a valid X handle.".into());
            }
            // shortcut: cache the current profile until another handle/reconnect; no tab lookup churn.
            if self
                .profile
                .as_ref()
                .is_none_or(|p| !p.handle.eq_ignore_ascii_case(handle))
            {
                let mut lookup = self.capture("UserByScreenName")?;
                lookup
                    .params
                    .get_mut("variables")
                    .and_then(Value::as_object_mut)
                    .ok_or("Missing profile lookup variables.")?
                    .insert("screen_name".into(), json!(handle));
                let user = read(self, &lookup)?;
                let profile = parse_profile(&user["data"]["user"]["result"])
                    .filter(|profile| profile.handle.eq_ignore_ascii_case(handle))
                    .ok_or(
                        "Profile unavailable or response does not match the requested account.",
                    )?;
                self.profile = Some(profile);
            }
            vars.insert("userId".into(), json!(self.profile.as_ref().unwrap().id));
        }
        let response = read(self, &request)?;
        let mut page = if kind == "thread" {
            parse_thread(&response, query, cursor.is_none())?
        } else {
            parse_page(&response)?
        };
        if let Some(tab) = profile_tab {
            let profile = self.profile.as_ref().unwrap();
            profile_filter(&mut page.posts, &profile.handle, tab);
            page.profile = Some(Box::new(profile.clone()));
        }
        if page.cursor.as_deref() == cursor {
            page.cursor = None;
        }
        Ok(page)
    }

    fn capture(&self, op: &str) -> Result<Captured, String> {
        self.session.requests.get(op).cloned().ok_or_else(|| format!("No legacy {op} contract was discovered or imported. Reconnect, or visit that feed in X and import a recent HAR. Relay operations are not supported."))
    }

    fn read(&self, request: &Captured) -> Result<Value, String> {
        // Only this fixed read may send the session's X cookies to api.x.com.
        let origin = if request.path == IDENTITY_PATH {
            if request.method != "GET" || !request.params.is_empty() {
                return Err("Invalid signed-in account lookup request.".into());
            }
            "https://api.x.com"
        } else {
            "https://x.com"
        };
        let transaction = self.signer.sign(&request.method, &request.path)?;
        let query = request
            .params
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(&v.to_string())))
            .collect::<Vec<_>>()
            .join("&");
        let response = if request.method == "POST" {
            let mut builder = self
                .agent
                .post(format!("https://x.com{}", request.path))
                .header("Accept", "application/json")
                .header("x-client-transaction-id", &transaction);
            for (name, value) in &request.headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            let mut body = request.params.clone();
            body.insert(
                "queryId".into(),
                json!(
                    request
                        .path
                        .split('/')
                        .nth(4)
                        .ok_or("Invalid request path.")?
                ),
            );
            builder.send_json(&body)
        } else {
            let mut builder = self
                .agent
                .get(if query.is_empty() {
                    format!("{origin}{}", request.path)
                } else {
                    format!("{origin}{}?{query}", request.path)
                })
                .header("Accept", "application/json")
                .header("x-client-transaction-id", &transaction);
            for (name, value) in &request.headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            builder.call()
        };
        // Never expose transport errors or response bodies: either can contain session/query data.
        let mut response = response
            .map_err(|_| "X request failed (network/TLS/timeout). No automatic retry was made.")?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(match status {
                301..=399 => "X redirected the request; redirects are blocked to protect credentials. Use Sign in to X to reconnect.".into(),
                401 | 403 => "X rejected the session or signed request. Use Sign in to X and complete any X verification, then retry.".into(),
                429 => "X rate limit reached. Wait before trying again; no automatic retry was made.".into(),
                _ => format!("X returned HTTP {status}. The private API may have changed; reconnect or import a recent HAR."),
            });
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(8 << 20)
            .read_to_vec()
            .map_err(|_| "X response unreadable or exceeds 8 MiB.")?;
        let value: Value = serde_json::from_slice(&bytes).map_err(
            |_| "X returned a non-JSON response; a browser challenge may require attention.",
        )?;
        check_api_errors(&value)?;
        Ok(value)
    }
}

fn check_api_errors(value: &Value) -> Result<(), String> {
    if value
        .get("errors")
        .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|e| !e.is_empty()))
        || value.get("error").is_some_and(|v| !v.is_null())
    {
        return Err("X returned API errors. The account or web contract may need attention; reconnect or use a recent HAR. No automatic retry was made.".into());
    }
    Ok(())
}

pub(crate) fn valid_handle(handle: &str) -> bool {
    !handle.is_empty()
        && handle.len() <= 15
        && handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn parse_own_handle(settings: &Value) -> Result<&str, String> {
    check_api_errors(settings)?;
    settings["screen_name"]
        .as_str()
        .filter(|handle| valid_handle(handle))
        .ok_or_else(|| "Signed-in account lookup returned no valid handle. Reconnect; no other profile was substituted.".into())
}

fn cookie_headers(input: &str) -> Result<BTreeMap<String, String>, String> {
    if input.len() > 32768 || !input.bytes().all(|b| (32..127).contains(&b)) {
        return Err("Invalid Cookie header.".into());
    }
    let mut cookies = BTreeMap::new();
    for part in input.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, value) = part
            .split_once('=')
            .ok_or("Paste a Cookie header containing auth_token and ct0, or HAR JSON.")?;
        if ["auth_token", "ct0"].contains(&name)
            && (value.is_empty()
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                || cookies.insert(name, value).is_some())
        {
            return Err("Invalid or duplicate session cookie.".into());
        }
    }
    let auth = cookies
        .get("auth_token")
        .ok_or("Session needs auth_token.")?;
    let csrf = cookies
        .get("ct0")
        .ok_or("Session needs ct0 as well as auth_token; no browser storage is read.")?;
    Ok(BTreeMap::from([
        ("cookie".into(), format!("auth_token={auth}; ct0={csrf}")),
        ("x-csrf-token".into(), csrf.to_string()),
        ("x-twitter-auth-type".into(), "OAuth2Session".into()),
        ("x-twitter-active-user".into(), "yes".into()),
        ("x-twitter-client-language".into(), "en".into()),
    ]))
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> Result<String, String> {
    let mut bytes = s.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => {
                let a = bytes.next().and_then(|b| (b as char).to_digit(16));
                let b = bytes.next().and_then(|b| (b as char).to_digit(16));
                match (a, b) {
                    (Some(a), Some(b)) => (a * 16 + b) as u8,
                    _ => return Err("Invalid percent encoding.".into()),
                }
            }
            b => b,
        });
    }
    String::from_utf8(out).map_err(|_| "Invalid UTF-8 in captured URL.".into())
}

pub(crate) fn profile_filter(posts: &mut Vec<Post>, handle: &str, tab: &str) {
    posts.retain(|post| {
        let own = post.handle.eq_ignore_ascii_case(handle) && post.reposted_by.is_none();
        let reply = post.reply_to.is_some() || post.reply_to_id.is_some();
        match tab {
            "posts" => own && !reply,
            "answer" => own && reply,
            "repost" => post
                .reposted_by
                .as_deref()
                .is_some_and(|by| by.eq_ignore_ascii_case(handle)),
            "media" => own && !post.media.is_empty(),
            _ => false,
        }
    });
}

pub(crate) fn parse_page(root: &Value) -> Result<Page, String> {
    let mut page = Page {
        posts: Vec::new(),
        cursor: None,
        profile: None,
    };
    let mut seen = HashSet::new();
    let mut timeline = false;
    fn visit(
        v: &Value,
        page: &mut Page,
        seen: &mut HashSet<(String, Option<String>)>,
        timeline: &mut bool,
    ) {
        if let Some(object) = v.as_object() {
            if object.get("instructions").is_some_and(Value::is_array) {
                *timeline = true;
            }
            if object.contains_key("promotedMetadata") {
                return;
            }
            if v["cursorType"] == "Bottom" {
                page.cursor = v["value"].as_str().map(str::to_string);
            }
            if let Some(result) = v.pointer("/tweet_results/result") {
                let result = result.get("tweet").unwrap_or(result);
                if let Some(post) = parse_post(result)
                    && seen.insert((post.id.clone(), post.reposted_by.clone()))
                {
                    page.posts.push(post);
                }
                return; // Quoted tweets are not separate timeline entries.
            }
            for child in object.values() {
                visit(child, page, seen, timeline);
            }
        } else if let Some(array) = v.as_array() {
            for child in array {
                visit(child, page, seen, timeline);
            }
        }
    }
    visit(root, &mut page, &mut seen, &mut timeline);
    if !timeline {
        return Err("Unsupported X timeline response; not treated as an empty feed.".into());
    }
    attach_reply_parents(&mut page.posts);
    Ok(page)
}

pub(crate) fn attach_reply_parents(posts: &mut [Post]) {
    // Snapshot before attaching: cycles and ancestor chains never expand recursively.
    let parents: BTreeMap<_, _> = posts
        .iter()
        .map(|post| {
            let mut parent = post.clone();
            parent.quote = None;
            parent.reply_parent = None;
            (parent.id.clone(), Arc::new(parent))
        })
        .collect();
    for post in posts {
        post.reply_parent = post
            .reply_to_id
            .as_ref()
            .filter(|id| **id != post.id)
            .and_then(|id| parents.get(id))
            .map(Arc::clone);
    }
}

pub(crate) fn parse_thread(root: &Value, focal_id: &str, first_page: bool) -> Result<Page, String> {
    check_api_errors(root)?;
    let instructions = root
        .pointer("/data/threaded_conversation_with_injections_v2/instructions")
        .and_then(Value::as_array)
        .ok_or("Unsupported X conversation response; no unrelated timeline was substituted.")?;
    let mut page = Page {
        posts: Vec::new(),
        cursor: None,
        profile: None,
    };
    let mut seen = HashSet::new();
    let mut supported = false;
    let mut included = HashSet::from([focal_id.to_string()]);
    fn item(
        v: &Value,
        module: bool,
        page: &mut Page,
        seen: &mut HashSet<String>,
        included: &mut HashSet<String>,
    ) {
        if v.get("promotedMetadata").is_some() {
            return;
        }
        let Some(result) = v.pointer("/tweet_results/result") else {
            return;
        };
        let result = result.get("tweet").unwrap_or(result);
        // Reposts and quoted posts are not separate conversation replies.
        if result.pointer("/legacy/retweeted_status_result").is_some() {
            return;
        }
        if let Some(post) = parse_post(result) {
            if module
                || post
                    .reply_to_id
                    .as_ref()
                    .is_some_and(|id| included.contains(id))
            {
                included.insert(post.id.clone());
            }
            if seen.insert(post.id.clone()) {
                page.posts.push(post);
            }
        }
    }
    fn entry(
        v: &Value,
        page: &mut Page,
        seen: &mut HashSet<String>,
        included: &mut HashSet<String>,
    ) {
        let id = v["entryId"].as_str().unwrap_or("");
        let content = &v["content"];
        if content.get("promotedMetadata").is_some() {
            return;
        }
        if id.starts_with("cursor-") {
            let cursor = content.get("itemContent").unwrap_or(content);
            if matches!(cursor["cursorType"].as_str(), Some("Bottom" | "ShowMore")) {
                page.cursor = cursor["value"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 16384)
                    .map(str::to_string);
            }
        } else if id.starts_with("tweet-") {
            item(&content["itemContent"], false, page, seen, included);
        } else if id.starts_with("conversationthread-") {
            for child in content["items"].as_array().into_iter().flatten() {
                item(&child["item"]["itemContent"], true, page, seen, included);
            }
        }
    }
    for instruction in instructions {
        match instruction["type"].as_str() {
            Some("TimelineAddEntries") => {
                let entries = instruction["entries"]
                    .as_array()
                    .ok_or("Malformed X conversation entries.")?;
                supported = true;
                for value in entries {
                    entry(value, &mut page, &mut seen, &mut included);
                }
            }
            Some("TimelineReplaceEntry") => {
                supported = true;
                entry(&instruction["entry"], &mut page, &mut seen, &mut included);
            }
            Some("TimelineAddToModule")
                if instruction["moduleEntryId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("conversationthread-")) =>
            {
                let items = instruction["moduleItems"]
                    .as_array()
                    .ok_or("Malformed X conversation module.")?;
                supported = true;
                for child in items {
                    item(
                        &child["item"]["itemContent"],
                        true,
                        &mut page,
                        &mut seen,
                        &mut included,
                    );
                }
            }
            Some("TimelineTerminateTimeline") => supported = true,
            _ => {}
        }
    }
    if !supported {
        return Err("Unsupported X conversation instructions.".into());
    }
    attach_reply_parents(&mut page.posts);
    page.posts.retain(|post| included.contains(&post.id));
    if let Some(index) = page.posts.iter().position(|post| post.id == focal_id) {
        let focal = page.posts.remove(index);
        page.posts.insert(0, focal);
    } else if first_page {
        return Err(
            "Post unavailable, deleted, restricted, or unsupported by X's response.".into(),
        );
    }
    // shortcut: one top-level reply cursor; per-branch ShowMore cursors need separate UI actions.
    Ok(page)
}

// X supplies a numeric offset, not the viewer's local time zone.
pub(crate) fn post_unix(created: &str) -> Option<i64> {
    if created.len() > 40 || created.contains('\0') {
        return None;
    }
    let mut fields = created.split_ascii_whitespace();
    let [
        Some(_),
        Some(month),
        Some(day),
        Some(clock),
        Some(offset),
        Some(year),
        None,
    ] = std::array::from_fn(|_| fields.next())
    else {
        return None;
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|&m| m == month)?
        + 1;
    let iso = format!("{year}-{month:02}-{day:0>2}T{clock}{offset}");
    gtk4::glib::DateTime::from_iso8601(&iso, None)
        .ok()
        .map(|dt| dt.to_unix())
}

fn parse_post(v: &Value) -> Option<Post> {
    parse_post_context(v, true, true)
}

fn parse_post_context(v: &Value, with_quote: bool, with_repost: bool) -> Option<Post> {
    let v = v.get("tweet").unwrap_or(v);
    let legacy = v.get("legacy")?;
    if with_repost && let Some(original) = legacy.pointer("/retweeted_status_result/result") {
        let mut post = parse_post_context(original, with_quote, false)?;
        post.reposted_by = user_handle(v.pointer("/core/user_results/result")?).map(str::to_string);
        return Some(post);
    }
    let id = v["rest_id"]
        .as_str()
        .or_else(|| legacy["id_str"].as_str())?;
    if !decimal(id) {
        return None;
    }
    let user = v.pointer("/core/user_results/result")?;
    let text = v
        .pointer("/note_tweet/note_tweet_results/result/text")
        .and_then(Value::as_str)
        .or_else(|| legacy["full_text"].as_str())?;
    let field = |name: &str| {
        user["core"][name]
            .as_str()
            .or_else(|| user["legacy"][name].as_str())
            .unwrap_or("")
            .to_string()
    };
    let attachments: Vec<_> = legacy
        .pointer("/extended_entities/media")
        .or_else(|| legacy.pointer("/entities/media"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(4)
        .filter_map(|entity| parse_media(entity).map(|media| (entity, media)))
        .collect();
    let links: Vec<_> = attachments
        .iter()
        .filter(|(_, media)| {
            media
                .preview
                .as_deref()
                .is_some_and(|url| crate::media::valid_url(url, false))
                || media.playback.is_some()
        })
        .flat_map(|(entity, _)| [entity["url"].as_str(), entity["expanded_url"].as_str()])
        .flatten()
        .collect();
    Some(Post {
        id: id.into(),
        text: without_attachment_links(text, &links),
        name: field("name"),
        handle: user_handle(user)?.into(),
        created: legacy["created_at"].as_str().unwrap_or("").into(),
        created_unix: legacy["created_at"].as_str().and_then(post_unix),
        viewer_like: legacy["favorited"].as_bool(),
        viewer_repost: legacy["retweeted"].as_bool(),
        liked: legacy["favorited"].as_bool().unwrap_or_default(),
        reposted: legacy["retweeted"].as_bool().unwrap_or_default(),
        likes: legacy["favorite_count"].as_u64().unwrap_or(0),
        reposts: legacy["retweet_count"].as_u64().unwrap_or(0),
        replies: legacy["reply_count"].as_u64().unwrap_or(0),
        avatar: avatar(user),
        media: attachments.into_iter().map(|(_, media)| media).collect(),
        reply_to: legacy["in_reply_to_screen_name"]
            .as_str()
            .filter(|handle| valid_handle(handle))
            .map(str::to_string),
        reply_to_id: legacy["in_reply_to_status_id_str"]
            .as_str()
            .filter(|parent| decimal(parent) && parent.len() <= 20 && *parent != id)
            .map(str::to_string),
        reply_parent: None,
        reposted_by: None,
        quote: if with_quote {
            v.pointer("/quoted_status_result/result")
                .and_then(|quote| parse_post_context(quote, false, false))
                .filter(|quote| quote.id != id)
                .map(Box::new)
        } else {
            None
        },
    })
}

fn without_attachment_links(text: &str, links: &[&str]) -> String {
    let mut spans = Vec::new();
    for link in links {
        if !link.starts_with("https://")
            || link.len() > 4096
            || link.bytes().any(|b| b <= 32 || b == 127 || b == b'\\')
        {
            continue;
        }
        for (start, _) in text.match_indices(*link) {
            let end = start + link.len();
            let before = &text[..start];
            let after = &text[end..];
            if before
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace() && !"([{\"'".contains(c))
                || after
                    .trim_start_matches(|c| ".,!?;:)]}\"'".contains(c))
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace())
            {
                continue;
            }
            let left = before.trim_end_matches([' ', '\t']);
            let right = after.trim_start_matches([' ', '\t']);
            let mut start = start;
            let mut end = end;
            if after.is_empty()
                || after.starts_with(char::is_whitespace)
                || after.starts_with(|c| ".,!?;:)]}".contains(c))
            {
                start = left.len();
            }
            if left.is_empty() || left.ends_with(['\n', '\r', '(', '[', '{']) {
                end += after.len() - right.len();
            }
            spans.push((start, end));
        }
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for (start, stop) in spans {
        if start >= end {
            out.push_str(&text[end..start]);
        }
        end = end.max(stop);
    }
    out.push_str(&text[end..]);
    out
}

fn user_handle(user: &Value) -> Option<&str> {
    user["core"]["screen_name"]
        .as_str()
        .or_else(|| user["legacy"]["screen_name"].as_str())
        .filter(|handle| valid_handle(handle))
}

fn avatar(user: &Value) -> Option<String> {
    user.pointer("/avatar/image_url")
        .and_then(Value::as_str)
        .or_else(|| {
            user.pointer("/legacy/profile_image_url_https")
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

fn valid_website(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !host.contains('@')
        && url.len() <= 4096
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
}

pub(crate) fn parse_profile(user: &Value) -> Option<Profile> {
    let id = user["rest_id"].as_str().filter(|id| decimal(id))?;
    let legacy = &user["legacy"];
    let field = |key: &str| {
        user["core"][key]
            .as_str()
            .or_else(|| legacy[key].as_str())
            .unwrap_or("")
            .to_string()
    };
    Some(Profile {
        id: id.into(),
        name: field("name"),
        handle: field("screen_name"),
        bio: user
            .pointer("/profile_bio/description")
            .and_then(Value::as_str)
            .unwrap_or_else(|| legacy["description"].as_str().unwrap_or(""))
            .into(),
        // Twikit user.py legacy entities; teapawt cc6a2698 parser/user.rs modern fixture.
        website: [
            user.pointer("/profile_bio/entities/url/urls/0/expanded_url"),
            legacy.pointer("/entities/url/urls/0/expanded_url"),
            user.pointer("/website/url"),
            legacy.get("url"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|url| valid_website(url))
        .map(str::to_string),
        location: user
            .pointer("/location/location")
            .and_then(Value::as_str)
            .unwrap_or_else(|| legacy["location"].as_str().unwrap_or(""))
            .into(),
        joined: field("created_at"),
        avatar: avatar(user),
        // Web-client shape: 4cuck/teapawt cc6a2698, src/api/parser/user.rs fixture.
        banner: [
            user.pointer("/banner/image_url"),
            legacy.get("profile_banner_url"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|url| crate::media::valid_url(url, false))
        .map(str::to_string),
        followers: legacy["followers_count"].as_u64().unwrap_or(0),
        following: legacy["friends_count"].as_u64().unwrap_or(0),
        posts: legacy["statuses_count"].as_u64().unwrap_or(0),
    })
}

fn parse_media(v: &Value) -> Option<Media> {
    let kind = match v["type"].as_str()? {
        "photo" => MediaKind::Photo,
        "video" => MediaKind::Video,
        "animated_gif" => MediaKind::Gif,
        _ => return None,
    };
    // shortcut: prefer a <=2.2 Mbps MP4, otherwise the smallest; add adaptive streaming only if needed.
    let variants: Vec<_> = v
        .pointer("/video_info/variants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|v| v["content_type"] == "video/mp4")
        .filter_map(|v| Some((v["bitrate"].as_u64().unwrap_or(0), v["url"].as_str()?)))
        .filter(|(_, url)| crate::media::valid_url(url, true))
        .collect();
    let playback = variants
        .iter()
        .filter(|(rate, _)| *rate <= 2_200_000)
        .max_by_key(|v| v.0)
        .or_else(|| variants.iter().min_by_key(|v| v.0))
        .map(|v| v.1.to_string());
    let dims = &v["original_info"];
    let ratio = &v["video_info"]["aspect_ratio"];
    let width = dims["width"]
        .as_f64()
        .or_else(|| ratio[0].as_f64())
        .unwrap_or(16.0);
    let height = dims["height"]
        .as_f64()
        .or_else(|| ratio[1].as_f64())
        .unwrap_or(9.0);
    Some(Media {
        kind,
        playback,
        preview: v["media_url_https"].as_str().map(str::to_string),
        alt: v["ext_alt_text"]
            .as_str()
            .unwrap_or("Attached media")
            .into(),
        aspect: if height > 0.0 {
            (width / height).clamp(0.5, 3.0) as f32
        } else {
            16.0 / 9.0
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(op: &str) -> Value {
        json!({"method":"GET", "url":format!("https://x.com/i/api/graphql/fixture/{op}?variables=%7B%7D&features=%7B%7D"), "headers":[
            {"name":"Cookie","value":"auth_token=fixture; ct0=csrf"},
            {"name":"x-csrf-token","value":"csrf"},
            {"name":"authorization","value":"Bearer fixture"},
            {"name":"x-client-transaction-id","value":"fixture"}
        ]})
    }
    fn tweet(id: &str) -> Value {
        json!({"rest_id":id,"legacy":{"full_text":"fixture"},
            "core":{"user_results":{"result":{"core":{"name":"Name","screen_name":"author"}}}}})
    }

    #[test]
    fn post_dates_respect_offsets_and_ignore_invalid_times() {
        let mut post = tweet("12");
        for date in [
            "Wed Oct 09 15:42:03 +0000 2024",
            "Wed Oct 9 11:42:03 -0400 2024",
        ] {
            post["legacy"]["created_at"] = json!(date);
            assert_eq!(parse_post(&post).unwrap().created_unix, Some(1_728_488_523));
        }
        for date in [
            "",
            "Offline sample · Video",
            "Thu Feb 30 15:42:03 +0000 2024",
            "Wed Oct 09 15:42:03 +0000 2024\0",
        ] {
            assert_eq!(post_unix(date), None);
        }
    }

    #[test]
    fn thread_order_modules_cursors_and_unavailable_root() {
        let item = |id: &str| json!({"tweet_results":{"result":tweet(id)}});
        let root = json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":[
            {"type":"TimelineAddEntries","entries":[
                {"entryId":"tweet-9","content":{"itemContent":item("9")}},
                {"entryId":"conversationthread-2","content":{"items":[
                    {"item":{"itemContent":item("2")}},
                    {"item":{"itemContent":item("3")}},
                    {"item":{"itemContent":{"tweet_results":{"result":{"__typename":"TweetTombstone"}}}}},
                    {"item":{"itemContent":{"cursorType":"ShowMore","value":"branch-not-page"}}}
                ]}},
                {"entryId":"tweetdetailrelatedtweets-8","content":{"itemContent":item("8")}},
                {"entryId":"tweet-1","content":{"itemContent":item("1")}},
                {"entryId":"conversationthread-duplicate","content":{"items":[{"item":{"itemContent":item("2")}}]}},
                {"entryId":"cursor-bottom-0","content":{"itemContent":{"cursorType":"Bottom","value":"next"}}}
            ]}
        ]}}});
        let page = parse_thread(&root, "1", true).unwrap();
        assert_eq!(
            page.posts.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        assert_eq!(page.cursor.as_deref(), Some("next"));
        assert!(page.profile.is_none());
        assert!(parse_thread(&root, "404", true).is_err());
        assert!(parse_thread(&json!({"instructions":[]}), "1", true).is_err());
        let next = json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":[
            {"type":"TimelineAddToModule","moduleEntryId":"conversationthread-2",
                "moduleItems":[{"item":{"itemContent":item("4")}}]},
            {"type":"TimelineReplaceEntry","entry":{"entryId":"cursor-bottom-0",
                "content":{"cursorType":"Bottom","value":"last"}}}
        ]}}});
        let page = parse_thread(&next, "1", false).unwrap();
        assert_eq!(page.posts[0].id, "4");
        assert_eq!(page.cursor.as_deref(), Some("last"));
        let tombstone = json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":[
            {"type":"TimelineAddEntries","entries":[{"entryId":"tweet-1","content":{"itemContent":{
                "tweet_results":{"result":{"__typename":"TweetTombstone"}}}
            }}]}
        ]}}});
        assert!(parse_thread(&tombstone, "1", true).is_err());
    }

    #[test]
    fn post_context_is_bounded_and_reposts_use_original() {
        let mut original = tweet("1");
        original["legacy"]["in_reply_to_screen_name"] = json!("parent");
        original["note_tweet"] = json!({"note_tweet_results":{"result":{"text":"complete note"}}});
        let mut quoted = tweet("2");
        quoted["quoted_status_result"] = json!({"result":tweet("3")});
        original["quoted_status_result"] = json!({"result":{"tweet":quoted}});
        let mut repost = tweet("4");
        repost["core"]["user_results"]["result"]["core"]["screen_name"] = json!("reposter");
        repost["legacy"]["retweeted_status_result"] = json!({"result":{"tweet":original}});
        let post = parse_post(&repost).unwrap();
        assert_eq!(post.id, "1");
        assert_eq!(post.text, "complete note");
        assert_eq!(post.handle, "author");
        assert_eq!(post.reposted_by.as_deref(), Some("reposter"));
        assert_eq!(post.reply_to.as_deref(), Some("parent"));
        let quoted = post.quote.unwrap();
        assert_eq!(quoted.id, "2");
        assert!(quoted.quote.is_none());
        let mut invalid = tweet("5");
        invalid["legacy"]["in_reply_to_screen_name"] = json!("bad handle");
        assert!(parse_post(&invalid).unwrap().reply_to.is_none());
        invalid["rest_id"] = json!("bad-id");
        assert!(parse_post(&invalid).is_none());
    }

    #[test]
    fn banner_reads_evidenced_modern_and_legacy_shapes_safely() {
        // Reduced from https://github.com/4cuck/teapawt/blob/cc6a2698e24c56b708c47db270a238d6d20023f2/src/api/parser/user.rs
        let mut modern: Value =
            serde_json::from_str(include_str!("fixtures/profile-modern.json")).unwrap();
        assert_eq!(
            parse_profile(&modern).unwrap().banner.as_deref(),
            Some("https://pbs.twimg.com/profile_banners/11348282/1788992290")
        );
        let legacy: Value = serde_json::from_str(include_str!("fixtures/profile.json")).unwrap();
        let fallback = legacy["legacy"]["profile_banner_url"].clone();
        assert_eq!(
            parse_profile(&legacy).unwrap().banner.as_deref(),
            fallback.as_str()
        );
        for invalid in [
            Value::Null,
            json!(""),
            json!(3),
            json!("http://pbs.twimg.com/a"),
            json!("https://pbs.twimg.com.evil.invalid/a"),
            json!("https://pbs.twimg.com@evil.invalid/a"),
            json!("file:///private"),
            json!("https://pbs.twimg.com/a\n"),
        ] {
            modern["banner"]["image_url"] = invalid;
            assert!(parse_profile(&modern).unwrap().banner.is_none());
            modern["legacy"] = json!({"profile_banner_url": fallback});
            assert_eq!(
                parse_profile(&modern).unwrap().banner.as_deref(),
                fallback.as_str()
            );
            modern["legacy"] = Value::Null;
        }
        modern["unrelated"] = json!({"banner":{"image_url":fallback}});
        assert!(parse_profile(&modern).unwrap().banner.is_none());
    }

    #[test]
    fn replies_use_included_immediate_parent_without_recursive_expansion() {
        let mut ancestor = tweet("9");
        ancestor["legacy"]["in_reply_to_status_id_str"] = json!("8");
        ancestor["quoted_status_result"] = json!({"result":tweet("7")});
        let mut focal = tweet("1");
        focal["legacy"]["in_reply_to_status_id_str"] = json!("9");
        focal["legacy"]["in_reply_to_screen_name"] = json!("author");
        let mut reply = tweet("2");
        reply["legacy"]["in_reply_to_status_id_str"] = json!("1");
        let mut missing = tweet("3");
        missing["legacy"]["in_reply_to_status_id_str"] = json!("404");
        missing["legacy"]["in_reply_to_screen_name"] = json!("missing");
        let entry = |post: Value| json!({"entryId":format!("tweet-{}",post["rest_id"].as_str().unwrap()),"content":{"itemContent":{"tweet_results":{"result":post}}}});
        let root = json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":[{"type":"TimelineAddEntries","entries":[
            entry(tweet("8")), entry(ancestor), entry(focal), entry(reply),
            {"entryId":"conversationthread-3","content":{"items":[{"item":{"itemContent":{"tweet_results":{"result":missing}}}}]}}
        ]}]}}});
        let page = parse_thread(&root, "1", true).unwrap();
        assert_eq!(
            page.posts.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        let parent = page.posts[0].reply_parent.as_ref().unwrap();
        assert_eq!(parent.id, "9");
        assert_eq!(parent.text, "fixture");
        assert!(parent.reply_parent.is_none() && parent.quote.is_none());
        assert_eq!(page.posts[1].reply_parent.as_ref().unwrap().id, "1");
        assert!(
            page.posts[1]
                .reply_parent
                .as_ref()
                .unwrap()
                .reply_parent
                .is_none()
        );
        assert_eq!(page.posts[2].reply_to_id.as_deref(), Some("404"));
        assert_eq!(page.posts[2].reply_to.as_deref(), Some("missing"));
        assert!(page.posts[2].reply_parent.is_none());
        let timeline = parse_page(&root).unwrap();
        assert_eq!(timeline.posts.len(), 5);
        assert_eq!(timeline.posts[2].reply_parent.as_ref().unwrap().id, "9");
        let mut invalid = tweet("1");
        for id in ["1", "../private", "", "123456789012345678901"] {
            invalid["legacy"]["in_reply_to_status_id_str"] = json!(id);
            assert!(parse_post(&invalid).unwrap().reply_to_id.is_none());
        }
        let mut cycle = [tweet("1"), tweet("2")];
        cycle[0]["legacy"]["in_reply_to_status_id_str"] = json!("2");
        cycle[1]["legacy"]["in_reply_to_status_id_str"] = json!("1");
        let mut posts: Vec<_> = cycle.iter().filter_map(parse_post).collect();
        attach_reply_parents(&mut posts);
        assert!(
            posts
                .iter()
                .all(|p| p.reply_parent.as_ref().unwrap().reply_parent.is_none())
        );
    }

    #[test]
    fn many_replies_share_one_flat_parent_allocation() {
        let mut parent = parse_post(&tweet("1")).unwrap();
        parent.text = "x".repeat(1024 * 1024);
        parent.quote = Some(Box::new(parse_post(&tweet("9000")).unwrap()));
        let mut posts = vec![parent];
        for id in 2..2002 {
            let mut reply = parse_post(&tweet(&id.to_string())).unwrap();
            reply.reply_to_id = Some("1".into());
            posts.push(reply);
        }
        // Reattaching existing context must remain flat and shared too.
        for _ in 0..2 {
            attach_reply_parents(&mut posts);
            let shared = posts[1].reply_parent.as_ref().unwrap();
            assert_eq!(shared.text.len(), 1024 * 1024);
            assert!(shared.reply_parent.is_none() && shared.quote.is_none());
            assert!(
                posts[1..]
                    .iter()
                    .all(|post| { Arc::ptr_eq(shared, post.reply_parent.as_ref().unwrap()) })
            );
            assert_eq!(Arc::strong_count(shared), 2000);
        }
    }

    #[test]
    fn media_links_only_hide_renderable_own_attachments_including_notes() {
        let mut post = tweet("1");
        let photo = json!({"type":"photo","url":"https://t.co/photo","expanded_url":"https://x.com/author/status/1/photo/1","media_url_https":"https://pbs.twimg.com/media/a.jpg"});
        let gif = json!({"type":"animated_gif","url":"https://t.co/gif","media_url_https":"https://pbs.twimg.com/media/gif.jpg","video_info":{"variants":[{"content_type":"video/mp4","url":"https://video.twimg.com/loop.mp4"}]}});
        post["legacy"]["extended_entities"] = json!({"media":[photo,gif]});
        post["legacy"]["entities"] = json!({"urls":[{"url":"https://t.co/article"}]});
        post["note_tweet"] = json!({"note_tweet_results":{"result":{"text":"Été 🦀 https://t.co/photo, oui!\nGIF https://t.co/gif\nKeep https://t.co/article and https://example.com."}}});
        let parsed = parse_post(&post).unwrap();
        assert_eq!(
            parsed.text,
            "Été 🦀, oui!\nGIF\nKeep https://t.co/article and https://example.com."
        );
        assert_eq!(parsed.media.len(), 2);
        post["note_tweet"] = Value::Null;
        for (text, expected) in [
            ("https://t.co/photo hello", "hello"),
            ("a https://t.co/photo b https://t.co/gif", "a b"),
            ("(https://t.co/photo).", "()."),
            ("a https://x.com/author/status/1/photo/1!", "a!"),
            (
                "https://t.co/photo-more https://t.co/photo?q=x",
                "https://t.co/photo-more https://t.co/photo?q=x",
            ),
            (
                "https://t.co/photo.evil.invalid https://t.co/photo/path",
                "https://t.co/photo.evil.invalid https://t.co/photo/path",
            ),
            (
                "https://example.com/https://t.co/photo",
                "https://example.com/https://t.co/photo",
            ),
            ("你好\n  https://t.co/photo\n世界", "你好\n\n世界"),
        ] {
            post["legacy"]["full_text"] = json!(text);
            assert_eq!(parse_post(&post).unwrap().text, expected);
        }
        post["legacy"]["full_text"] = json!("keep https://t.co/photo https://t.co/quote");
        post["legacy"]["extended_entities"]["media"][0]["media_url_https"] =
            json!("https://evil.invalid/a.jpg");
        assert_eq!(
            parse_post(&post).unwrap().text,
            "keep https://t.co/photo https://t.co/quote"
        );
        post["legacy"]["extended_entities"]["media"][0] =
            json!({"type":"unsupported","url":"https://t.co/photo"});
        assert_eq!(
            parse_post(&post).unwrap().text,
            "keep https://t.co/photo https://t.co/quote"
        );
        assert_eq!(
            without_attachment_links("keep my words", &["", "my", "words"]),
            "keep my words"
        );
    }

    #[test]
    fn identity_requires_settings_handle_not_feed_or_profile() {
        for handle in [
            "",
            "@owner",
            " owner",
            "owner ",
            "a-b",
            "é",
            "abcdefghijklmnop",
        ] {
            assert!(parse_own_handle(&json!({"screen_name": handle})).is_err());
        }
        for settings in [
            Value::Null,
            json!({}),
            json!({"screen_name": 1}),
            json!({"legacy": {"screen_name": "other"}}),
            json!({"data": {"user": {"result": {"core": {"screen_name": "other"}}}}}),
            json!({"screen_name": "owner", "errors": [{"message": "private fixture"}]}),
            json!({"screen_name": "owner", "error": "private fixture"}),
        ] {
            let error = parse_own_handle(&settings).unwrap_err();
            assert!(!error.contains("private fixture"));
        }
        assert_eq!(
            parse_own_handle(&json!({"screen_name": "Owner_123"})).unwrap(),
            "Owner_123"
        );
    }

    fn offline_client() -> Client {
        let session = Session::parse(
            &json!({"log":{"entries":[
                {"request": request("UserByScreenName")},
                {"request": request("UserTweets")},
                {"request": request("UserTweetsAndReplies")},
                {"request": request("UserMedia")},
                {"request": request("TweetDetail")}
            ]}})
            .to_string(),
        )
        .unwrap();
        Client {
            session,
            agent: ureq::Agent::config_builder().max_redirects(0).build().into(),
            signer: crate::signing::Signer::parse(
                r#"<meta name="twitter-site-verification" content="AAAAAAAA"><svg id="loading-x-anim-0"><path d="M 10,30 C 0,0 0,0 0,0 h 0 s 0,0 0,0"></path></svg>"#,
                "foo(e[0],16)bar(e[1],16)padding",
            ).unwrap(),
            status: String::new(),
            profile: None,
            own_handle: None,
        }
    }

    #[test]
    fn own_profile_is_lazy_cached_and_never_uses_visited_account() {
        let mut client = offline_client();
        let mut calls = Vec::new();
        let mut fixture = |_: &Client, r: &Captured| {
            calls.push((r.path.clone(), r.params.clone()));
            if r.path == IDENTITY_PATH {
                assert_eq!(r.method, "GET");
                assert!(r.params.is_empty());
                assert_eq!(r.headers["authorization"], "Bearer fixture");
                Ok(json!({"screen_name":"owner"}))
            } else if r.path.ends_with("/UserByScreenName") {
                let handle = r.params["variables"]["screen_name"].as_str().unwrap();
                Ok(json!({"data":{"user":{"result":{
                    "rest_id": if handle == "owner" {"1"} else {"2"},
                    "core":{"screen_name":handle}
                }}}}))
            } else {
                Ok(json!({"instructions":[{"cursorType":"Bottom","value":"next"}]}))
            }
        };
        let other = client
            .feed_with_reader("profile", "other", None, &mut fixture)
            .unwrap();
        assert_eq!(other.profile.unwrap().handle, "other");
        assert!(client.own_handle.is_none());
        let own = client
            .feed_with_reader("me", "", None, &mut fixture)
            .unwrap();
        assert_eq!(own.profile.unwrap().id, "1");
        let next = client
            .feed_with_reader("me", "", Some("next"), &mut fixture)
            .unwrap();
        assert_eq!(next.profile.unwrap().handle, "owner");
        assert!(next.cursor.is_none());
        client
            .feed_with_reader("profile", "other", None, &mut fixture)
            .unwrap();
        let own_again = client
            .feed_with_reader("me", "other", Some("next"), &mut fixture)
            .unwrap();
        assert_eq!(own_again.profile.unwrap().id, "1");
        assert_eq!(
            calls
                .iter()
                .filter(|(path, _)| path == IDENTITY_PATH)
                .count(),
            1
        );
        assert_eq!(calls.len(), 10);
        assert_eq!(calls[4].1["variables"]["userId"], "1");
        assert!(calls[4].1["variables"].get("cursor").is_none());
        assert_eq!(calls[5].1["variables"]["userId"], "1");
        assert_eq!(calls[5].1["variables"]["cursor"], "next");
        for cursor in [None, Some("next")] {
            let page = client.feed_with_reader("thread", "1", cursor, |_, r| {
                assert!(r.path.ends_with("/TweetDetail"));
                assert_eq!(r.params["variables"]["focalTweetId"], "1");
                assert_eq!(r.params["variables"].get("cursor").and_then(Value::as_str), cursor);
                Ok(json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":[
                    {"type":"TimelineAddEntries","entries":[{"entryId":"tweet-1","content":{"itemContent":{
                        "tweet_results":{"result":tweet("1")}
                    }}}]}
                ]}}}))
            }).unwrap();
            assert_eq!(page.posts[0].id, "1");
            assert!(page.profile.is_none());
        }
        assert!(
            client
                .feed_with_reader("thread", "not-an-id", None, |_, _| panic!(
                    "invalid ID must not request"
                ))
                .is_err()
        );

        // A failed identity read cannot return even an already-visited valid profile.
        client.own_handle = None;
        let mut failed_calls = 0;
        let error = client
            .feed_with_reader("me", "", None, |_, r| {
                failed_calls += 1;
                assert_eq!(r.path, IDENTITY_PATH);
                Err("fixture failure".into())
            })
            .err()
            .unwrap();
        assert!(error.contains("Signed-in account lookup failed"));
        assert_eq!(failed_calls, 1);
        assert!(client.own_handle.is_none());
        assert!(
            client
                .feed_with_reader("me", "", None, |_, r| {
                    assert_eq!(r.path, IDENTITY_PATH);
                    Ok(json!({"screen_name":"@invalid"}))
                })
                .is_err()
        );
        assert!(client.own_handle.is_none());
        client.profile = None;
        assert!(
            client
                .feed_with_reader("me", "", None, |_, r| {
                    if r.path == IDENTITY_PATH {
                        Ok(json!({"screen_name":"owner"}))
                    } else {
                        Ok(json!({"data":{"user":{"result":{
                            "rest_id":"2", "core":{"screen_name":"other"}
                        }}}}))
                    }
                })
                .is_err()
        );
    }

    #[test]
    fn profile_tabs_use_distinct_reads_cache_metadata_and_keep_empty_page_cursor() {
        let mut client = offline_client();
        let mut lookups = 0;
        let mut identities = 0;
        let mut feeds = 0;
        for prefix in ["profile", "me"] {
            for (tab, op) in [
                ("posts", "UserTweets"),
                ("answer", "UserTweetsAndReplies"),
                ("repost", "UserTweets"),
                ("media", "UserMedia"),
            ] {
                for cursor in [None, Some("next"), Some("last")] {
                    let page = client.feed_with_reader(&format!("{prefix}_{tab}"), "author", cursor, |_, r| {
                        if r.path == IDENTITY_PATH {
                            identities += 1;
                            return Ok(json!({"screen_name":"author"}));
                        }
                        if r.path.ends_with("/UserByScreenName") {
                            lookups += 1;
                            assert_eq!(r.params["variables"]["screen_name"], "author");
                            return Ok(json!({"data":{"user":{"result":{"rest_id":"42","core":{"screen_name":"author"}}}}}));
                        }
                        feeds += 1;
                        assert!(r.path.ends_with(&format!("/{op}")));
                        assert_eq!(r.params["variables"]["userId"], "42");
                        assert_eq!(r.params["variables"].get("cursor").and_then(Value::as_str), cursor);
                        Ok(json!({"instructions":[{"entries":[{"cursorType":"Bottom","value":if cursor.is_none() {"next"} else {"last"}}]}]}))
                    }).unwrap();
                    assert!(page.posts.is_empty());
                    assert_eq!(page.profile.unwrap().handle, "author");
                    assert_eq!(
                        page.cursor.as_deref(),
                        match cursor {
                            None => Some("next"),
                            Some("next") => Some("last"),
                            _ => None,
                        }
                    );
                }
            }
        }
        assert_eq!((lookups, identities, feeds), (1, 1, 24));
        for kind in ["profile_unknown", "me_unknown"] {
            assert!(
                client
                    .feed_with_reader(kind, "author", None, |_, _| panic!(
                        "invalid tab must not read"
                    ))
                    .is_err()
            );
        }
    }

    #[test]
    fn profile_filters_own_replies_reposts_and_media_grid_modules() {
        let original = tweet("1");
        let mut reply = tweet("2");
        reply["legacy"]["in_reply_to_status_id_str"] = json!("1");
        let mut media = tweet("3");
        media["legacy"]["extended_entities"] = json!({"media":[{"type":"photo","media_url_https":"https://pbs.twimg.com/media/a.jpg"}]});
        let mut other = tweet("4");
        other["core"]["user_results"]["result"]["core"]["screen_name"] = json!("other");
        let mut repost = tweet("5");
        // An original and its self-repost must both survive parsing until tab filtering.
        repost["legacy"]["retweeted_status_result"] = json!({"result":original});
        let mut foreign_repost = tweet("6");
        foreign_repost["core"]["user_results"]["result"]["core"]["screen_name"] = json!("other");
        foreign_repost["legacy"]["retweeted_status_result"] = json!({"result":media});
        let posts = vec![original, reply, media, other, repost, foreign_repost];
        let items: Vec<_> = posts
            .into_iter()
            .map(|post| json!({"item":{"itemContent":{"tweet_results":{"result":{"tweet":post}}}}}))
            .collect();
        for instruction in [
            json!({"type":"TimelineAddEntries","entries":[{"entryId":"profile-grid-0","content":{"items":items}}]}),
            json!({"type":"TimelineAddToModule","moduleEntryId":"profile-grid-0","moduleItems":items}),
        ] {
            let root = json!({"data":{"user":{"result":{"timeline_v2":{"timeline":{"instructions":[instruction]}}}}}});
            let page = parse_page(&root).unwrap();
            assert_eq!(page.posts.len(), 6);
            for (tab, ids) in [
                ("posts", vec!["1", "3"]),
                ("answer", vec!["2"]),
                ("repost", vec!["1"]),
                ("media", vec!["3"]),
            ] {
                let mut posts = page.posts.clone();
                profile_filter(&mut posts, "AUTHOR", tab);
                assert_eq!(
                    posts
                        .iter()
                        .map(|post| post.id.as_str())
                        .collect::<Vec<_>>(),
                    ids
                );
                if tab == "answer" {
                    assert_eq!(posts[0].reply_parent.as_ref().unwrap().id, "1");
                }
            }
        }
    }

    #[test]
    fn profile_website_prefers_expanded_entities_and_rejects_unsafe_schemes() {
        for path in ["modern", "legacy", "website", "url"] {
            let mut user = json!({"rest_id":"1","core":{"screen_name":"author"}});
            match path {
                "modern" => {
                    user["profile_bio"] = json!({"entities":{"url":{"urls":[{"expanded_url":"https://example.com/about"}]}}})
                }
                "legacy" => {
                    user["legacy"] = json!({"entities":{"url":{"urls":[{"expanded_url":"https://example.com/about"}]}}})
                }
                "website" => user["website"] = json!({"url":"https://example.com/about"}),
                _ => user["legacy"] = json!({"url":"https://example.com/about"}),
            }
            assert_eq!(
                parse_profile(&user).unwrap().website.as_deref(),
                Some("https://example.com/about")
            );
        }
        for url in [
            "",
            "file:///private",
            "javascript:alert(1)",
            "https://",
            "https://user@example.com",
            "https://example.com/\n",
            "https://example.com/\\bad",
        ] {
            let user = json!({"rest_id":"1","legacy":{"url":url}});
            assert!(parse_profile(&user).unwrap().website.is_none());
        }
    }

    #[test]
    fn saved_session_contains_only_login_credentials() {
        let mut r = request("SearchTimeline");
        r["headers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"user-agent","value":"Fixture/1"}));
        let session = Session::parse(&r.to_string()).unwrap();
        let saved = session.to_saved().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&saved).unwrap(),
            json!({
                "version": 1, "cookie": "auth_token=fixture; ct0=csrf", "user_agent": "Fixture/1"
            })
        );
        let restored = Session::from_saved(&saved).unwrap();
        assert!(restored.requests.is_empty());
        assert!(!restored.headers.contains_key("authorization"));
        assert_eq!(restored.headers["user-agent"], "Fixture/1");
        assert_eq!(restored.to_saved().unwrap(), saved);
        let cookies_only = Session::parse("other=ignored; auth_token=fixture; ct0=csrf").unwrap();
        let saved = cookies_only.to_saved().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&saved).unwrap(),
            json!({
                "version": 1, "cookie": "auth_token=fixture; ct0=csrf"
            })
        );
        assert!(
            !Session::from_saved(&saved)
                .unwrap()
                .headers
                .contains_key("user-agent")
        );
    }

    #[test]
    fn saved_session_rejects_invalid_schema_and_headers() {
        for saved in ["", "not json", "null", "[]", "{}"] {
            assert!(Session::from_saved(saved).is_err());
        }
        let valid = json!({"version":1,"cookie":"auth_token=fixture; ct0=csrf"});
        for (field, values) in [
            (
                "version",
                vec![json!(0), json!(2), json!(1.0), json!("1"), Value::Null],
            ),
            (
                "cookie",
                vec![
                    json!(3),
                    Value::Null,
                    json!("auth_token=fixture"),
                    json!("auth_token=a; auth_token=b; ct0=c"),
                    json!("auth_token=; ct0=c"),
                    json!("auth_token=a; ct0=c\r\nHost: bad"),
                    json!("auth_token=a; ct0=c; extra=ignored"),
                    json!(format!("auth_token={}; ct0=c", "a".repeat(32768))),
                ],
            ),
            (
                "user_agent",
                vec![
                    json!(3),
                    Value::Null,
                    json!(""),
                    json!("bad\r\nheader"),
                    json!("tab\theader"),
                    json!("é"),
                    json!("a".repeat(1025)),
                ],
            ),
            ("requests", vec![json!({})]),
        ] {
            for value in values {
                let mut saved = valid.clone();
                saved[field] = value;
                assert!(Session::from_saved(&saved.to_string()).is_err());
            }
        }
        assert!(Session::from_saved(&" ".repeat(40 * 1024 + 1)).is_err());
        let mut invalid = Session::parse("auth_token=fixture; ct0=csrf").unwrap();
        invalid
            .headers
            .insert("user-agent".into(), "bad\r\nheader".into());
        assert!(invalid.to_saved().is_err());
    }

    #[test]
    fn import_is_strict_and_never_shell() {
        assert!(Session::parse("curl https://x.com; touch /tmp/no").is_err());
        let r = request("SearchTimeline");
        let s = Session::parse(&json!({"log":{"entries":[{"request":r}]}}).to_string()).unwrap();
        assert_eq!(s.requests.len(), 1);
        for url in [
            "https://x.com.evil.test/i/api/graphql/x/SearchTimeline",
            "http://x.com/i/api/graphql/x/SearchTimeline",
            "https://x.com/i/api/graphql/../SearchTimeline",
        ] {
            let mut r = request("SearchTimeline");
            r["url"] = json!(url);
            assert!(Session::parse(&r.to_string()).is_err());
        }
        let mut r = request("SearchTimeline");
        r["headers"][0]["value"] = json!("auth_token=secret\r\nHost: evil; ct0=csrf");
        assert!(Session::parse(&r.to_string()).is_err());
        assert!(Session::parse(&request("CreateTweet").to_string()).is_err());
        assert_eq!(decode(&encode("é + /?")).unwrap(), "é + /?");
        assert!(decode("%é").is_err());
        assert!(decode("%FF").is_err());
    }
    #[test]
    fn cookies_post_and_mixed_sessions() {
        assert!(Session::parse("auth_token=test").is_err());
        assert!(Session::parse("auth_token=a; auth_token=b; ct0=c").is_err());
        let s = Session::parse("unrelated=ignored; auth_token=test; ct0=csrf;").unwrap();
        assert_eq!(s.headers["cookie"], "auth_token=test; ct0=csrf");
        let mut post = request("HomeTimeline");
        post["method"] = json!("POST");
        post["url"] = json!("https://x.com/i/api/graphql/fixture/HomeTimeline");
        post["postData"] =
            json!({"text":json!({"queryId":"fixture","variables":{},"features":{}}).to_string()});
        let s = Session::parse(&post.to_string()).unwrap();
        assert_eq!(s.requests["HomeTimeline"].method, "POST");
        assert!(
            !s.requests["HomeTimeline"]
                .headers
                .contains_key("x-client-transaction-id")
        );
        post["headers"][0]["value"] = json!("auth_token=other; ct0=csrf");
        assert!(Session::parse(&json!({"log":{"entries":[{"request":request("SearchTimeline")},{"request":post}]}}).to_string()).is_err());
        post["postData"]["text"] = json!(json!({"queryId":"wrong","variables":{}}).to_string());
        assert!(Session::parse(&post.to_string()).is_err());
    }
    #[test]
    fn timeline_wrappers_notes_and_cursors() {
        let tweet = json!({"rest_id":"123","legacy":{"full_text":"short","favorite_count":2},"core":{"user_results":{"result":{"core":{"name":"Name","screen_name":"handle"}}}},"note_tweet":{"note_tweet_results":{"result":{"text":"long text"}}}});
        let entry = json!({"itemContent":{"tweet_results":{"result":{"tweet":tweet}}}});
        let root = json!({"data":{"home":{"instructions":[{"entries":[entry,entry,{"cursorType":"Bottom","value":"next"}]}]}}});
        let p = parse_page(&root).unwrap();
        assert_eq!(p.posts.len(), 1);
        assert_eq!(p.posts[0].text, "long text");
        assert_eq!(p.posts[0].handle, "handle");
        assert_eq!(p.posts[0].likes, 2);
        assert_eq!(p.cursor.as_deref(), Some("next"));
        assert!(parse_page(&json!({"data":{}})).is_err());
        assert!(
            parse_page(&json!({"instructions":[]}))
                .unwrap()
                .posts
                .is_empty()
        );
    }
}
