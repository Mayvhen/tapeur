//! Compiled-in synthetic fixtures. --sample never creates a live API client.
use crate::api::{self, Page};
pub fn bytes(url: &str) -> Option<&'static [u8]> {
    match url {
        "sample:avatar" => Some(include_bytes!("fixtures/avatar.png")),
        "sample:banner" => Some(include_bytes!("fixtures/banner.png")),
        "sample:photo" => Some(include_bytes!("fixtures/photo.png")),
        "sample:clip" => Some(include_bytes!("fixtures/clip.mp4")),
        "sample:portrait" => Some(include_bytes!("fixtures/portrait.mp4")),
        "sample:gif" => Some(include_bytes!("fixtures/loop.gif")),
        _ => None,
    }
}
pub fn page(profile: bool) -> Page {
    let root = serde_json::from_str(include_str!("fixtures/timeline.json")).unwrap();
    let mut page = api::parse_page(&root).unwrap();
    for post in &mut page.posts {
        post.avatar = Some("sample:avatar".into());
        for media in &mut post.media {
            media.preview = Some("sample:photo".into());
            if media.kind != api::MediaKind::Photo {
                media.playback = Some(
                    if media.kind == api::MediaKind::Gif {
                        "sample:gif"
                    } else {
                        "sample:clip"
                    }
                    .into(),
                );
            }
        }
    }
    api::attach_reply_parents(&mut page.posts);
    if profile {
        let user = serde_json::from_str(include_str!("fixtures/profile.json")).unwrap();
        let mut profile = api::parse_profile(&user).unwrap();
        profile.avatar = Some("sample:avatar".into());
        profile.banner = Some("sample:banner".into());
        profile.website = Some("https://example.com".into());
        page.profile = Some(Box::new(profile));
    }
    page
}

pub const OWN_HANDLE: &str = "sample_self";

pub fn profile_tab_page(handle: Option<&str>, tab: &str) -> Page {
    let mut page = page(true);
    let profile = page.profile.as_mut().unwrap();
    let handle = handle.unwrap_or(OWN_HANDLE);
    if handle != "sample_artist" {
        profile.handle = handle.into();
        profile.name = if handle == OWN_HANDLE {
            "Your sample account 🏳️‍⚧️".into()
        } else {
            format!("@{handle} · Sample account")
        };
        profile.id = "101".into();
        profile.bio =
            "Your fictional signed-in profile. This account is used only in offline tests.".into();
        for post in &mut page.posts {
            post.handle = handle.into();
            post.name = profile.name.clone();
            if post.reply_to.as_deref() == Some("sample_artist") {
                post.reply_to = Some(handle.into());
            }
        }
    }
    let mut text_post = page.posts[0].clone();
    text_post.id = "1004".into();
    text_post.text =
        "An offline text-only post. Say hello to @sample_friend or visit https://example.com."
            .into();
    text_post.media.clear();
    let mut repost = text_post.clone();
    repost.id = "1005".into();
    repost.handle = "sample_friend".into();
    repost.name = "River · Sample account".into();
    repost.text =
        "A fictional friend's post, shared by this profile. Only the Repost tab shows this entry."
            .into();
    repost.reposted_by = Some(handle.into());
    page.posts.extend([text_post, repost]);
    api::attach_reply_parents(&mut page.posts);
    api::profile_filter(&mut page.posts, handle, tab);
    page
}

pub fn thread(id: &str) -> Page {
    let posts = page(false).posts;
    let mut root = posts
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .unwrap_or_else(|| posts[0].clone());
    root.id = id.into();
    let mut first = posts[1].clone();
    first.id = format!("{id}1");
    first.handle = "sample_friend".into();
    first.name = "River · Sample account".into();
    first.text = "This is a locally generated reply. Click a reply to open its conversation, or Back to return without fetching anything.".into();
    first.media.clear();
    first.reply_to = Some(root.handle.clone());
    first.reply_to_id = Some(root.id.clone());
    first.reply_parent = None;
    first.quote = None;
    first.reposted_by = None;
    let mut second = first.clone();
    second.id = format!("{id}2");
    second.handle = OWN_HANDLE.into();
    second.name = "Your sample account 🏳️‍⚧️".into();
    second.text = "Another sample reply, with a quoted post for context.".into();
    let mut quote = posts[2].clone();
    quote.quote = None;
    quote.reply_parent = None;
    second.quote = Some(Box::new(quote));
    let mut posts = vec![root, first, second];
    api::attach_reply_parents(&mut posts);
    Page {
        posts,
        cursor: None,
        profile: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_tabs_show_distinct_synthetic_subsets() {
        for handle in [None, Some("sample_artist"), Some("someone")] {
            let expected_handle = handle.unwrap_or(OWN_HANDLE);
            for (tab, ids) in [
                ("posts", vec!["1001", "1002", "1004"]),
                ("answer", vec!["1003"]),
                ("repost", vec!["1005"]),
                ("media", vec!["1001", "1002", "1003"]),
            ] {
                let page = profile_tab_page(handle, tab);
                assert_eq!(page.profile.unwrap().handle, expected_handle);
                assert_eq!(
                    page.posts.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                    ids
                );
                if tab == "repost" {
                    assert_eq!(page.posts[0].reposted_by.as_deref(), Some(expected_handle));
                }
                assert!(page.cursor.is_none());
            }
        }
    }

    #[test]
    fn fixtures_cover_profile_and_media_variants() {
        let root = serde_json::from_str(include_str!("fixtures/timeline.json")).unwrap();
        let page = api::parse_page(&root).unwrap();
        assert_eq!(page.posts.len(), 3);
        assert_eq!(page.posts[0].media[0].kind, api::MediaKind::Video);
        assert_eq!(
            page.posts[0].media[0].playback.as_deref(),
            Some("https://video.twimg.com/medium.mp4")
        );
        assert_eq!(page.posts[1].media.len(), 2);
        assert_eq!(page.posts[1].media[0].alt, "A synthetic mountain landscape");
        assert_eq!(page.posts[2].media[0].kind, api::MediaKind::Gif);
        assert_eq!(page.posts[2].handle, "sample_artist");
        assert!(!page.posts[2].text.contains("https://t.co/samplegif"));
        assert_eq!(page.posts[2].reply_to_id.as_deref(), Some("1001"));
        assert_eq!(page.posts[2].reply_parent.as_ref().unwrap().id, "1001");
        let thread = thread("1001");
        assert_eq!(thread.posts[1].reply_parent.as_ref().unwrap().id, "1001");
        assert!(
            thread.posts[1]
                .reply_parent
                .as_ref()
                .unwrap()
                .reply_parent
                .is_none()
        );
        assert_eq!(
            page.posts[0].avatar.as_deref(),
            Some("https://pbs.twimg.com/profile_images/fixture.png")
        );
        let profile = self::page(true).profile.unwrap();
        assert_eq!(profile.followers, 1280);
        assert_eq!(profile.following, 142);
        assert!(!profile.bio.is_empty());
        assert!(profile.banner.is_some());
        let legacy = serde_json::json!({"rest_id":"2", "legacy":{"name":"Legacy", "screen_name":"old", "profile_image_url_https":"https://pbs.twimg.com/old.png", "description":"legacy bio"}});
        let profile = api::parse_profile(&legacy).unwrap();
        assert_eq!(profile.name, "Legacy");
        assert_eq!(profile.bio, "legacy bio");
        assert!(profile.avatar.is_some());
        assert!(api::parse_profile(&serde_json::json!({"rest_id":"bad"})).is_none());
    }
}
