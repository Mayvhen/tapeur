//! X API v2 chunked uploads. Run on the composer's worker, not the UI thread.
use crate::social::{self, Attachment};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::time::{Duration, Instant};

const CHUNK: usize = 3_000_000; // 4 MB after base64 encoding.
const READ_ERROR: &str = "Cannot read the selected media file.";
const INVALID: &str = "Invalid media upload response from X.";
const COMBINATION: &str = "Attach up to four photos, one GIF, or one MP4 video.";

struct Media {
    source: Box<dyn Read>,
    size: u64,
    mime: &'static str,
    category: &'static str,
}

fn inspect(mut source: impl Read + Seek + 'static, size: u64) -> Result<Media, String> {
    let mut header = [0; 16];
    source.read_exact(&mut header).map_err(|_| READ_ERROR)?;
    source.rewind().map_err(|_| READ_ERROR)?;
    // ponytail: check MP4 headers only; add a demuxer if local codec/duration checks are needed.
    let (mime, category) = if &header[4..8] == b"ftyp"
        && matches!(
            &header[8..12],
            b"isom" | b"iso2" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"avc1" | b"M4V "
        ) {
        let box_len = u32::from_be_bytes(header[..4].try_into().unwrap()) as u64;
        if box_len < 16 || box_len + 8 > size || size > 8_000_000_000 {
            return Err("Select a valid MP4 video up to 8 GB.".into());
        }
        ("video/mp4", "tweet_video")
    } else {
        const UNSUPPORTED: &str = "Choose a JPEG, PNG, WebP, GIF, or MP4 file.";
        let format = image::guess_format(&header).map_err(|_| UNSUPPORTED)?;
        let category = match format {
            ImageFormat::Gif if size <= 15_000_000 => "tweet_gif",
            ImageFormat::Gif => return Err("GIFs must be at most 15 MB.".into()),
            ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP => {
                if size > 5_000_000 {
                    return Err("Photos must be at most 5 MB.".into());
                }
                "tweet_image"
            }
            _ => return Err(UNSUPPORTED.into()),
        };
        ImageReader::with_format(BufReader::new(&mut source), format)
            .into_dimensions()
            .map_err(|_| "Invalid image header.")?;
        source.rewind().map_err(|_| READ_ERROR)?;
        (format.to_mime_type(), category)
    };
    Ok(Media {
        source: Box::new(source),
        size,
        mime,
        category,
    })
}

fn prepare(files: &[Attachment]) -> Result<Vec<Media>, String> {
    if files.len() > 4 {
        return Err(COMBINATION.into());
    }
    let mut prepared = Vec::new();
    for file in files {
        let media = match file {
            Attachment::BuiltIn(_, bytes) => inspect(Cursor::new(*bytes), bytes.len() as u64)?,
            Attachment::Path(path) => {
                if !path.is_file() {
                    return Err(READ_ERROR.into());
                }
                let file = File::open(path).map_err(|_| READ_ERROR)?;
                let meta = file.metadata().map_err(|_| READ_ERROR)?;
                if !meta.is_file() {
                    return Err(READ_ERROR.into());
                }
                inspect(file, meta.len())?
            }
        };
        if files.len() > 1 && media.category != "tweet_image" {
            return Err(COMBINATION.into());
        }
        prepared.push(media);
    }
    Ok(prepared)
}

fn check(response: &Value) -> Result<(), String> {
    if response
        .get("errors")
        .is_some_and(|e| e.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err("X rejected the media upload.".into());
    }
    Ok(())
}

fn processing(response: &Value, id: &str, finalized: bool) -> Result<Option<Duration>, String> {
    check(response)?;
    let data = &response["data"];
    if (finalized || data.get("id").is_some()) && data["id"].as_str() != Some(id) {
        return Err(INVALID.into());
    }
    let Some(info) = data.get("processing_info") else {
        // Only FINALIZE can indicate synchronous success by omitting processing_info.
        return if finalized {
            Ok(None)
        } else {
            Err(INVALID.into())
        };
    };
    match info["state"].as_str() {
        Some("succeeded") => Ok(None),
        Some("pending" | "in_progress") => {
            let seconds = info["check_after_secs"].as_u64().unwrap_or(2).max(1);
            Ok(Some(Duration::from_secs(seconds)))
        }
        Some("failed") => Err("X could not process this media.".into()),
        _ => Err(INVALID.into()),
    }
}

fn send(
    mut media: Media,
    mut post: impl FnMut(&str, &Value) -> Result<Value, String>,
) -> Result<(String, Option<Duration>), String> {
    let init = post(
        "/2/media/upload/initialize",
        &json!({
            "media_type": media.mime, "media_category": media.category, "total_bytes": media.size
        }),
    )?;
    check(&init)?;
    let id = init["data"]["id"]
        .as_str()
        .filter(|s| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(INVALID)?;
    let path = format!("/2/media/upload/{id}/append");
    let mut buffer = vec![0; media.size.min(CHUNK as u64) as usize];
    let mut remaining = media.size;
    let mut index = 0;
    while remaining > 0 {
        let len = remaining.min(CHUNK as u64) as usize;
        let chunk = &mut buffer[..len];
        media.source.read_exact(chunk).map_err(|_| READ_ERROR)?;
        remaining -= len as u64;
        if remaining == 0 && media.source.read(&mut [0]).map_err(|_| READ_ERROR)? != 0 {
            return Err("Media size changed during upload.".into());
        }
        check(&post(
            &path,
            &json!({"segment_index": index, "media": STANDARD.encode(chunk)}),
        )?)?;
        index += 1;
    }
    let result = post(&format!("/2/media/upload/{id}/finalize"), &json!({}))?;
    Ok((id.to_owned(), processing(&result, id, true)?))
}

pub fn upload(token: &str, files: &[Attachment]) -> Result<Vec<String>, String> {
    if !files.is_empty() && (token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic())) {
        return Err("Sign in to X to upload media.".into());
    }
    let mut ids = Vec::new();
    // Keep validated files open; never reopen a path after starting a write.
    for media in prepare(files)? {
        let (id, mut delay) = send(media, |path, body| social::post(token, path, body))?;
        let started = Instant::now();
        while let Some(wait) = delay {
            if wait >= Duration::from_secs(300).saturating_sub(started.elapsed()) {
                return Err("X media processing timed out.".into());
            }
            std::thread::sleep(wait);
            let status = social::get(
                token,
                "/2/media/upload",
                &[("command", "STATUS"), ("media_id", &id)],
            )?;
            delay = processing(&status, &id, false)?;
        }
        ids.push(id);
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PHOTO: Attachment =
        Attachment::BuiltIn("photo.png", include_bytes!("fixtures/photo.png"));
    const GIF: Attachment = Attachment::BuiltIn("loop.gif", include_bytes!("fixtures/loop.gif"));
    const CLIP: &[u8] = include_bytes!("fixtures/clip.mp4");

    #[test]
    fn preflight_checks_entire_selection() {
        let video =
            Attachment::Path(concat!(env!("CARGO_MANIFEST_DIR"), "/src/fixtures/clip.mp4").into());
        assert_eq!(
            prepare(std::slice::from_ref(&video)).unwrap()[0].mime,
            "video/mp4"
        );
        assert_eq!(prepare(&[GIF]).unwrap()[0].category, "tweet_gif");
        assert_eq!(prepare(&vec![PHOTO; 4]).unwrap().len(), 4);
        assert!(prepare(&vec![PHOTO; 5]).is_err());
        assert!(prepare(&[PHOTO, GIF]).is_err());
        assert!(prepare(&[video, PHOTO]).is_err());
        assert!(prepare(&[PHOTO, Attachment::BuiltIn("fake.jpg", b"not a real image")]).is_err());
        assert!(inspect(Cursor::new(CLIP), 8_000_000_001).is_err());
    }

    #[test]
    fn chunked_json_and_synchronous_finalize() {
        let mut bytes = CLIP.to_vec();
        bytes.resize(CHUNK + 2, 42);
        let media = inspect(Cursor::new(bytes.clone()), bytes.len() as u64).unwrap();
        let mut calls = 0;
        let result = send(media, |path, body| {
            calls += 1;
            match calls {
                1 => {
                    assert_eq!(path, "/2/media/upload/initialize");
                    assert_eq!(
                        body,
                        &json!({"media_type":"video/mp4", "media_category":"tweet_video", "total_bytes":bytes.len()})
                    );
                }
                2 | 3 => {
                    assert_eq!(path, "/2/media/upload/42/append");
                    let i = calls - 2;
                    assert_eq!(body["segment_index"], i);
                    assert_eq!(
                        body["media"],
                        STANDARD.encode(bytes.chunks(CHUNK).nth(i).unwrap())
                    );
                    return Ok(Value::Null);
                }
                4 => assert_eq!(path, "/2/media/upload/42/finalize"),
                _ => panic!("unexpected write"),
            }
            Ok(json!({"data":{"id":"42"}}))
        });
        assert_eq!(calls, 4);
        assert_eq!(result.unwrap(), ("42".into(), None));
    }

    #[test]
    fn rejects_untrusted_ids_and_failed_or_incomplete_processing() {
        let mut calls = 0;
        let media = prepare(&[PHOTO]).unwrap().pop().unwrap();
        assert!(
            send(media, |_, _| {
                calls += 1;
                Ok(json!({"data":{"id":"../bad"}}))
            })
            .is_err()
        );
        assert_eq!(calls, 1);
        let state = |name| json!({"data":{"id":"42","processing_info":{"state":name,"check_after_secs":3}}});
        assert_eq!(
            processing(&state("pending"), "42", true).unwrap(),
            Some(Duration::from_secs(3))
        );
        assert_eq!(processing(&state("succeeded"), "42", false).unwrap(), None);
        assert!(processing(&state("failed"), "42", false).is_err());
        assert!(processing(&state("unknown"), "42", true).is_err());
        assert!(processing(&json!({"data":{"id":"42"}}), "42", false).is_err());
        assert!(processing(&json!({"data":{"id":"42"},"errors":[{}]}), "42", true).is_err());
    }
}
