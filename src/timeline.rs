//! X API v2 user-context timelines. Only `data` contains feed entries; `includes` is context.
use crate::api::{self, Media, MediaKind, Page, Post, Profile};
use crate::media::valid_url;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

const FIELDS: &[(&str, &str)] = &[
    (
        "tweet.fields",
        "author_id,created_at,public_metrics,attachments,referenced_tweets,in_reply_to_user_id,note_tweet",
    ),
    (
        "expansions",
        "author_id,attachments.media_keys,referenced_tweets.id,referenced_tweets.id.author_id,in_reply_to_user_id",
    ),
    ("user.fields", "name,username,profile_image_url"),
    (
        "media.fields",
        "type,url,preview_image_url,width,height,alt_text,variants",
    ),
];
const PROFILE_FIELDS: &str = "name,username,description,location,url,entities,created_at,profile_image_url,profile_banner_url,public_metrics";

pub fn feed(
    token: &str,
    me: &Profile,
    kind: &str,
    query: &str,
    cursor: Option<&str>,
) -> Result<Page, String> {
    read_feed(me, kind, query, cursor, |path, params| {
        crate::social::get(token, path, params)
    })
}

fn valid_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn read_feed(
    me: &Profile,
    kind: &str,
    query: &str,
    cursor: Option<&str>,
    mut get: impl FnMut(&str, &[(&str, &str)]) -> Result<Value, String>,
) -> Result<Page, String> {
    if !valid_id(&me.id) {
        return Err("Invalid signed-in account ID.".into());
    }
    if query.len() > 4096 || cursor.is_some_and(|c| c.is_empty() || c.len() > 16384) {
        return Err("Invalid query or page cursor.".into());
    }
    let mut params = FIELDS.to_vec();
    params.push(("max_results", "25"));
    let mut profile = None;
    let mut focal = None;
    let reply_query;
    let path = match kind {
        "home" | "following" => format!("/2/users/{}/timelines/reverse_chronological", me.id),
        "bookmarks" => format!("/2/users/{}/bookmarks", me.id),
        "search" | "thread" => {
            let search = if kind == "thread" {
                if !valid_id(query) {
                    return Err("Enter a valid X post ID.".into());
                }
                if cursor.is_none() {
                    let root = get(&format!("/2/tweets/{query}"), FIELDS)?;
                    let post = Expansions::new(&root)
                        .post(&root["data"], &me.id)
                        .filter(|post| post.id == query && post.reposted_by.is_none())
                        .ok_or("Post unavailable, deleted or restricted.")?;
                    focal = Some(post);
                }
                reply_query = format!("in_reply_to_tweet_id:{query}");
                &reply_query
            } else {
                if query.trim().is_empty() {
                    return Err("Enter a search query.".into());
                }
                query
            };
            params.push(("query", search));
            "/2/tweets/search/recent".into()
        }
        _ => {
            let (scope, tab) = kind.split_once('_').unwrap_or((kind, "posts"));
            let exclude = match tab {
                "posts" => "replies,retweets",
                "answer" | "media" => "retweets",
                "repost" => "replies",
                _ => return Err("Unknown profile tab.".into()),
            };
            params.push(("exclude", exclude));
            let lookup = match scope {
                "me" => format!("/2/users/{}", me.id),
                "profile" => {
                    let handle = query.trim().trim_start_matches('@');
                    if !api::valid_handle(handle) {
                        return Err("Enter a valid X handle.".into());
                    }
                    format!("/2/users/by/username/{handle}")
                }
                _ => return Err("Unknown feed kind.".into()),
            };
            let user = get(&lookup, &[("user.fields", PROFILE_FIELDS)])?;
            let account = parse_profile(&user["data"])
                .filter(|p| match scope {
                    "me" => p.id == me.id,
                    _ => p
                        .handle
                        .eq_ignore_ascii_case(query.trim().trim_start_matches('@')),
                })
                .ok_or("Profile unavailable or mismatched account.")?;
            let path = format!("/2/users/{}/tweets", account.id);
            profile = Some((account, tab));
            path
        }
    };
    if let Some(cursor) = cursor {
        let key = if matches!(kind, "search" | "thread") {
            "next_token"
        } else {
            "pagination_token"
        };
        params.push((key, cursor));
    }
    let root = get(&path, &params)?;
    let data = match root["data"].as_array() {
        Some(items) => items.as_slice(),
        None if root["data"].is_null()
            && root["meta"]["result_count"] == 0
            && root["errors"].is_null() =>
        {
            &[]
        }
        _ => return Err("X did not return a readable timeline.".into()),
    };
    let mut context = Expansions::new(&root);
    let mut posts: Vec<_> = data
        .iter()
        .filter_map(|tweet| context.post(tweet, &me.id))
        .collect();
    if !data.is_empty() && posts.is_empty() {
        return Err("X returned posts without readable authors or originals.".into());
    }
    if kind == "thread" {
        posts.retain(|p| p.reply_to_id.as_deref() == Some(query) && p.reposted_by.is_none());
        if let Some(post) = focal {
            posts.insert(0, post);
        }
    }
    let profile = profile.map(|(account, tab)| {
        api::profile_filter(&mut posts, &account.handle, tab);
        Box::new(account)
    });
    let cursor = root["meta"]["next_token"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 16384 && Some(*s) != cursor)
        .map(str::to_owned);
    Ok(Page {
        posts,
        cursor,
        profile,
    })
}

fn image(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| valid_url(s, false))
        .map(str::to_owned)
}

fn date(value: &Value) -> Option<gtk4::glib::DateTime> {
    let iso = value
        .as_str()
        .filter(|s| s.len() <= 40 && !s.contains('\0'))?;
    gtk4::glib::DateTime::from_iso8601(iso, None).ok()
}

fn parse_profile(user: &Value) -> Option<Profile> {
    let metrics = &user["public_metrics"];
    let website = [
        &user["entities"]["url"]["urls"][0]["expanded_url"],
        &user["url"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|s| {
        s.len() <= 4096
            && !s
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
            && url::Url::parse(s).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.host_str().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
            })
    })
    .map(str::to_owned);
    Some(Profile {
        id: user["id"].as_str().filter(|s| valid_id(s))?.into(),
        handle: user["username"]
            .as_str()
            .filter(|s| api::valid_handle(s))?
            .into(),
        name: user["name"].as_str().unwrap_or_default().into(),
        bio: user["description"].as_str().unwrap_or_default().into(),
        location: user["location"].as_str().unwrap_or_default().into(),
        joined: date(&user["created_at"])
            .and_then(|dt| dt.format("%B %Y").ok())
            .map(|s| s.to_string())
            .unwrap_or_default(),
        avatar: image(&user["profile_image_url"]),
        banner: image(&user["profile_banner_url"]),
        website,
        followers: metrics["followers_count"].as_u64().unwrap_or(0),
        following: metrics["following_count"].as_u64().unwrap_or(0),
        posts: metrics["tweet_count"].as_u64().unwrap_or(0),
    })
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn reference<'a>(tweet: &'a Value, kind: &str) -> Option<&'a str> {
    items(&tweet["referenced_tweets"]).find(|r| r["type"] == kind)?["id"]
        .as_str()
        .filter(|id| valid_id(id) && tweet["id"] != *id)
}

struct Expansions<'a> {
    users: HashMap<&'a str, &'a Value>,
    tweets: HashMap<&'a str, &'a Value>,
    media: HashMap<&'a str, &'a Value>,
    parents: HashMap<String, Arc<Post>>,
}

impl<'a> Expansions<'a> {
    fn new(root: &'a Value) -> Self {
        let includes = &root["includes"];
        let index = |key: &str, field: &str| {
            items(&includes[key])
                .filter_map(|v| Some((v[field].as_str()?, v)))
                .collect()
        };
        Self {
            users: index("users", "id"),
            tweets: index("tweets", "id"),
            media: index("media", "media_key"),
            parents: HashMap::new(),
        }
    }

    fn author(&self, id: &Value) -> Option<&'a Value> {
        self.users
            .get(id.as_str()?)
            .copied()
            .filter(|u| u["username"].as_str().is_some_and(api::valid_handle))
    }

    fn post(&mut self, entry: &Value, me: &str) -> Option<Post> {
        let (tweet, reposted_by) = if let Some(id) = reference(entry, "retweeted") {
            let by = self.author(&entry["author_id"])?["username"].as_str()?;
            (*self.tweets.get(id)?, Some(by.to_owned()))
        } else {
            (entry, None)
        };
        let mut post = self.flat(tweet)?;
        post.reposted = reposted_by.is_some() && entry["author_id"] == me;
        post.reposted_by = reposted_by;
        post.quote = reference(tweet, "quoted")
            .and_then(|id| self.flat(self.tweets.get(id)?))
            .map(Box::new);
        if let Some(id) = &post.reply_to_id {
            if !self.parents.contains_key(id)
                && let Some(parent) = self.tweets.get(id.as_str()).and_then(|p| self.flat(p))
            {
                self.parents.insert(id.clone(), Arc::new(parent));
            }
            post.reply_parent = self.parents.get(id).cloned();
            if let Some(parent) = &post.reply_parent {
                post.reply_to = Some(parent.handle.clone());
            }
        }
        Some(post)
    }

    // Do not recursively expand quotes or reply ancestors, even with cyclic references.
    fn flat(&self, tweet: &Value) -> Option<Post> {
        let user = self.author(&tweet["author_id"])?;
        let metrics = &tweet["public_metrics"];
        let created = date(&tweet["created_at"]);
        Some(Post {
            id: tweet["id"].as_str().filter(|s| valid_id(s))?.into(),
            text: tweet["note_tweet"]["text"]
                .as_str()
                .or_else(|| tweet["text"].as_str())?
                .into(),
            handle: user["username"].as_str()?.into(),
            name: user["name"].as_str().unwrap_or_default().into(),
            avatar: image(&user["profile_image_url"]),
            created: created
                .as_ref()
                .and_then(|dt| dt.format("%a %b %d %H:%M:%S %z %Y").ok())
                .map(|s| s.to_string())
                .unwrap_or_default(),
            created_unix: created.map(|dt| dt.to_unix()),
            likes: metrics["like_count"].as_u64().unwrap_or(0),
            reposts: metrics["retweet_count"].as_u64().unwrap_or(0),
            replies: metrics["reply_count"].as_u64().unwrap_or(0),
            reply_to_id: reference(tweet, "replied_to").map(str::to_owned),
            reply_to: self
                .author(&tweet["in_reply_to_user_id"])
                .and_then(|u| u["username"].as_str())
                .map(str::to_owned),
            media: items(&tweet["attachments"]["media_keys"])
                .take(4)
                .filter_map(|key| parse_media(self.media.get(key.as_str()?)?))
                .collect(),
            ..Post::default()
        })
    }
}

fn parse_media(media: &Value) -> Option<Media> {
    let kind = match media["type"].as_str()? {
        "photo" => MediaKind::Photo,
        "video" => MediaKind::Video,
        "animated_gif" => MediaKind::Gif,
        _ => return None,
    };
    let preview = if kind == MediaKind::Photo {
        image(&media["url"])
    } else {
        image(&media["preview_image_url"])
    };
    let playback = items(&media["variants"])
        .filter(|v| v["content_type"] == "video/mp4")
        .filter_map(|v| Some((v["bit_rate"].as_u64().unwrap_or(0), v["url"].as_str()?)))
        .filter(|(_, url)| valid_url(url, true))
        .min_by_key(|&(rate, _)| {
            if rate <= 2_200_000 {
                (false, 2_200_000 - rate)
            } else {
                (true, rate)
            }
        })
        .map(|(_, url)| url.to_owned());
    if preview.is_none() && playback.is_none() {
        return None;
    }
    let aspect = match (media["width"].as_u64(), media["height"].as_u64()) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32 / h as f32).clamp(0.5, 3.0),
        _ => 16.0 / 9.0,
    };
    Some(Media {
        kind,
        preview,
        playback,
        aspect,
        alt: media["alt_text"]
            .as_str()
            .unwrap_or("Attached media")
            .into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn me() -> Profile {
        Profile {
            id: "1".into(),
            handle: "alice".into(),
            ..Default::default()
        }
    }

    #[test]
    fn original_quote_and_safe_media_are_not_separate_entries() {
        let root = json!({
            "data":[{"id":"15","author_id":"1","text":"RT","referenced_tweets":[{"type":"retweeted","id":"14"}]}],
            "includes":{
                "users":[{"id":"2","username":"bob"},{"id":"1","username":"alice"}],
                "tweets":[{"id":"14","author_id":"2","note_tweet":{"text":"original"},"created_at":"2024-01-01T00:00:00.000Z",
                    "public_metrics":{"like_count":7},"attachments":{"media_keys":["v","p"]},"referenced_tweets":[{"type":"quoted","id":"13"}]},
                    {"id":"13","author_id":"1","text":"quote","referenced_tweets":[{"type":"quoted","id":"14"}]}],
                "media":[{"media_key":"p","type":"photo","url":"https://pbs.twimg.com/p.jpg","alt_text":"picture"},
                    {"media_key":"v","type":"video","width":720,"height":1280,"variants":[
                        {"content_type":"video/mp4","bit_rate":2000000,"url":"https://example.org/bad"},
                        {"content_type":"video/mp4","bit_rate":500000,"url":"https://video.twimg.com/v.mp4"}]}]
            },"meta":{"next_token":"page2"}
        });
        for kind in ["home", "following", "bookmarks"] {
            let page = read_feed(&me(), kind, "", Some("page1"), |path, params| {
                assert_eq!(
                    path,
                    if kind == "bookmarks" {
                        "/2/users/1/bookmarks"
                    } else {
                        "/2/users/1/timelines/reverse_chronological"
                    }
                );
                assert!(params.contains(&("pagination_token", "page1")));
                Ok(root.clone())
            })
            .unwrap();
            assert_eq!(page.cursor.as_deref(), Some("page2"));
            let [post] = page.posts.as_slice() else {
                panic!()
            };
            assert_eq!(
                (post.id.as_str(), post.handle.as_str(), post.text.as_str()),
                ("14", "bob", "original")
            );
            assert_eq!(post.created_unix, Some(1704067200));
            assert_eq!(post.likes, 7);
            assert!(post.reposted && !post.liked);
            assert_eq!(post.reposted_by.as_deref(), Some("alice"));
            let quote = post.quote.as_ref().unwrap();
            assert_eq!(quote.id, "13");
            assert!(quote.quote.is_none());
            assert_eq!(
                post.media[0].playback.as_deref(),
                Some("https://video.twimg.com/v.mp4")
            );
            assert_eq!(post.media[1].alt, "picture");
        }
    }

    #[test]
    fn focal_once_and_only_direct_recent_replies() {
        for cursor in [None, Some("next")] {
            let page = read_feed(&me(), "thread", "20", cursor, |path, params| {
                let focal = json!({"id":"20","author_id":"1","text":"focal"});
                let users = json!([{"id":"1","username":"alice"}]);
                if path == "/2/tweets/20" {
                    assert!(cursor.is_none());
                    assert_eq!(params, FIELDS);
                    return Ok(json!({"data":focal,"includes":{"users":users}}));
                }
                assert_eq!(path, "/2/tweets/search/recent");
                assert!(params.contains(&("query", "in_reply_to_tweet_id:20")));
                assert_eq!(params.contains(&("next_token","next")), cursor.is_some());
                Ok(json!({"data":[{"id":"21","text":"reply","author_id":"1","referenced_tweets":[{"type":"replied_to","id":"20"}]},
                    {"id":"22","text":"unrelated","author_id":"1"}],"includes":{"users":users,"tweets":[focal]},"meta":{"next_token":"next"}}))
            }).unwrap();
            assert_eq!(page.posts.len(), if cursor.is_none() { 2 } else { 1 });
            assert_eq!(
                page.posts.last().unwrap().reply_parent.as_ref().unwrap().id,
                "20"
            );
            assert_eq!(page.cursor.is_some(), cursor.is_none());
        }
    }

    #[test]
    fn profile_tabs_preserve_metadata_and_filtered_page_cursor() {
        for scope in ["me", "profile"] {
            for tab in ["posts", "answer", "repost", "media"] {
                let page = read_feed(&me(), &format!("{scope}_{tab}"), "@Alice", None, |path, _| {
                    if path == "/2/users/1/tweets" {
                        return Ok(json!({"data":[{"id":"3","author_id":"1","text":"hi"}],"includes":{"users":[{"id":"1","username":"alice"}]},"meta":{"next_token":"more"}}));
                    }
                    assert_eq!(path, if scope == "me" { "/2/users/1" } else { "/2/users/by/username/Alice" });
                    Ok(json!({"data":{"id":"1","username":"alice","public_metrics":{"followers_count":5},"url":"javascript:bad"}}))
                }).unwrap();
                let profile = page.profile.unwrap();
                assert_eq!(profile.followers, 5);
                assert!(profile.website.is_none());
                assert_eq!(page.posts.is_empty(), tab != "posts");
                assert_eq!(page.cursor.as_deref(), Some("more"));
            }
        }
    }

    #[test]
    fn bad_paths_and_missing_data_are_not_empty_feeds() {
        for (kind, query) in [
            ("thread", "1/2"),
            ("profile", "foo?"),
            ("search", "  "),
            ("me_unknown", ""),
        ] {
            assert!(read_feed(&me(), kind, query, None, |_, _| panic!()).is_err());
        }
        assert!(read_feed(&me(), "home", "", None, |_, _| Ok(json!({"errors":[{}]}))).is_err());
        let empty = read_feed(&me(), "search", "a & b", None, |path, params| {
            assert_eq!(path, "/2/tweets/search/recent");
            assert!(params.contains(&("query", "a & b")));
            Ok(json!({"meta":{"result_count":0}}))
        })
        .unwrap();
        assert!(empty.posts.is_empty());
    }
}
