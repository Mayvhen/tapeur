//! Only the official OAuth client calls these endpoints. No browser cookies or automatic write retries.
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone)]
pub enum Attachment {
    Path(std::path::PathBuf),
    BuiltIn(&'static str, &'static [u8]),
}
#[derive(Clone, Debug)]
pub enum PostKind {
    New,
    Reply(String),
    Quote(String),
}
#[derive(Clone)]
pub struct Draft {
    pub text: String,
    pub kind: PostKind,
    pub files: Vec<Attachment>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    Like,
    Repost,
}

fn endpoint(path: &str) -> Result<String, String> {
    if !path.starts_with("/2/")
        || path.contains("..")
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
    {
        return Err("Invalid X API path.".into());
    }
    Ok(format!("https://api.x.com{path}"))
}
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into()
}
fn response(
    result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Value, String> {
    let mut response =
        result.map_err(|_| "X did not confirm the request. Check before retrying.")?;
    let code = response.status().as_u16();
    if !response.status().is_success() {
        return Err(match code {
            400 | 422 => "X rejected the request. Check the text, attachments or recipient.",
            401 => "X authorization expired. Reconnect this account in Account.",
            402 => "This app needs X API credits.",
            403 => {
                "X denied this action. Check app permissions, API plan and account restrictions."
            }
            404 => "X could not find this resource or it isn't available to this account.",
            429 => "X rate limit reached. Try again later.",
            _ => return Err(format!("X returned HTTP {code}. Check before retrying.")),
        }
        .into());
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| "Incomplete X response. Check before retrying.")?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| "Unexpected X response. Check before retrying.".into())
}
pub fn get(token: &str, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
    response(
        agent()
            .get(endpoint(path)?)
            .query_pairs(params.iter().copied())
            .header("Authorization", format!("Bearer {token}"))
            .call(),
    )
}
pub fn post(token: &str, path: &str, body: &Value) -> Result<Value, String> {
    response(
        agent()
            .post(endpoint(path)?)
            .header("Authorization", format!("Bearer {token}"))
            .send_json(body),
    )
}
pub(crate) fn check_id(id: &str) -> Result<(), String> {
    if !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err("Invalid X ID.".into())
    }
}
fn payload(draft: &Draft) -> Result<Value, String> {
    let mut body = json!({});
    if !draft.text.trim().is_empty() {
        body["text"] = json!(draft.text);
    } else if draft.files.is_empty() {
        return Err("Add text or an attachment first.".into());
    }
    match &draft.kind {
        PostKind::New => (),
        PostKind::Reply(id) => {
            check_id(id)?;
            body["reply"] = json!({"in_reply_to_tweet_id":id});
        }
        PostKind::Quote(id) => {
            check_id(id)?;
            body["quote_tweet_id"] = json!(id);
        }
    }
    Ok(body)
}
pub fn publish(token: &str, draft: &Draft) -> Result<String, String> {
    let mut body = payload(draft)?;
    if !draft.files.is_empty() {
        let ids = crate::upload::upload(token, &draft.files)?;
        if ids.len() != draft.files.len() {
            return Err("Not all attachments uploaded. Nothing posted.".into());
        }
        for id in &ids {
            check_id(id)?;
        }
        body["media"] = json!({"media_ids":ids});
    }
    let result = post(token, "/2/tweets", &body)?;
    let id = result["data"]["id"]
        .as_str()
        .ok_or("Post not confirmed. Check your profile before retrying.")?;
    check_id(id)?;
    Ok(id.into())
}
pub fn react(token: &str, me: &str, id: &str, kind: Reaction, on: bool) -> Result<(), String> {
    check_id(me)?;
    check_id(id)?;
    let (resource, field) = match kind {
        Reaction::Like => ("likes", "liked"),
        Reaction::Repost => ("retweets", "retweeted"),
    };
    let path = format!("/2/users/{me}/{resource}");
    let result = if on {
        post(token, &path, &json!({"tweet_id":id}))?
    } else {
        response(
            agent()
                .delete(endpoint(&format!("{path}/{id}"))?)
                .header("Authorization", format!("Bearer {token}"))
                .call(),
        )?
    };
    if result["data"][field].as_bool() != Some(on) {
        return Err("Action not confirmed by X. Check before retrying.".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writes_require_a_real_target_and_distinguish_reply_from_quote() {
        let mut draft = Draft {
            text: "hello".into(),
            kind: PostKind::New,
            files: vec![],
        };
        assert_eq!(payload(&draft).unwrap(), json!({"text":"hello"}));
        draft.kind = PostKind::Reply("123".into());
        assert_eq!(
            payload(&draft).unwrap(),
            json!({"text":"hello","reply":{"in_reply_to_tweet_id":"123"}})
        );
        draft.kind = PostKind::Quote("456".into());
        assert_eq!(
            payload(&draft).unwrap(),
            json!({"text":"hello","quote_tweet_id":"456"})
        );
        draft.kind = PostKind::Reply("12/34".into());
        assert!(payload(&draft).is_err());
        for bad in [
            "//example.org",
            "/2/../outside",
            "/2/test?x=1",
            "/2/abc\\other",
        ] {
            assert!(endpoint(bad).is_err());
        }
    }
}
