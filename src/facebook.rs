//! Facebook video links played inside the chat, beside TikTok's (`crate::tiktok`
//! holds the player's shared types, cache and downloads). A link is resolved
//! through Facebook's own public web page, which names the video's progressive
//! MP4s and its thumbnail. Share links (`/share/r/…`, `/share/v/…`) and
//! `/watch/?v=` answer with a small page that redirects with a meta refresh;
//! it is followed only within Facebook's own site. Only the link itself is
//! sent, and only to Facebook's hosts; this is plain HTTP, no browser.

use std::fs;
use std::path::Path;

use crate::tiktok::{self, Clip, Files, Host};

/// Facebook's pages are large (most of a megabyte); they are read whole.
const MAX_PAGE: u64 = 8 * 1024 * 1024;
/// Meta-refresh hops followed after HTTP redirects (share link → video page).
const MAX_HOPS: usize = 3;
const MAX_CAPTION: usize = 500;

const FACEBOOK: Host = Host {
    site: "Facebook",
    noun: "Facebook video",
    referer: "https://www.facebook.com/",
    allowed: allowed_media,
};

/// The first Facebook video link in `text`, in a canonical form that is also its
/// cache key. Only Facebook's own hosts and its video paths are accepted.
pub fn find(text: &str) -> Option<String> {
    if !mentioned(text) {
        return None;
    }
    text.split(|c: char| c.is_whitespace() || "<>\"'()[]{}".contains(c))
        .find_map(canonical)
}

/// A cheap, allocation-free test run for every drawn text message.
pub(crate) fn mentioned(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .windows(12)
        .any(|window| window.eq_ignore_ascii_case(b"facebook.com"))
        || bytes
            .windows(8)
            .any(|window| window.eq_ignore_ascii_case(b"fb.watch"))
}

/// Whether a canonical link is a reel, which Facebook plays in portrait.
/// Other videos are most often landscape.
pub(crate) fn portrait(link: &str) -> bool {
    link.starts_with("https://www.facebook.com/reel/")
        || link.starts_with("https://www.facebook.com/share/r/")
}

pub(crate) fn canonical(token: &str) -> Option<String> {
    let token = token.trim_end_matches(|c: char| ".,;:!?*_~".contains(c));
    let lower = token.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .map_or(token, |stripped| &token[token.len() - stripped.len()..]);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let path = path.split('#').next().unwrap_or_default();
    let query = query.split('#').next().unwrap_or_default();
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let code = |part: &str| {
        (1..=32).contains(&part.len())
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let number =
        |part: &str| (5..=25).contains(&part.len()) && part.chars().all(|c| c.is_ascii_digit());
    let watch = |id: &str| format!("https://www.facebook.com/watch/?v={id}");
    match host.to_ascii_lowercase().as_str() {
        "fb.watch" | "www.fb.watch" => match segments.as_slice() {
            [id, ..] if code(id) => Some(format!("https://fb.watch/{id}/")),
            _ => None,
        },
        "facebook.com"
        | "www.facebook.com"
        | "m.facebook.com"
        | "web.facebook.com"
        | "mbasic.facebook.com"
        | "touch.facebook.com" => match segments.as_slice() {
            ["share", kind @ ("r" | "v"), id, ..] if code(id) => Some(format!(
                "https://www.facebook.com/share/{}/{id}/",
                kind.to_ascii_lowercase()
            )),
            ["reel", id, ..] if number(id) => Some(format!("https://www.facebook.com/reel/{id}/")),
            ["watch"] => query
                .split('&')
                .find_map(|pair| pair.strip_prefix("v="))
                .filter(|id| number(id))
                .map(watch),
            ["videos", id] => number(id).then(|| watch(id)),
            // `/{page}/videos/{id}` and `/{page}/videos/{title}/{id}`.
            [page, "videos", .., id]
                if !page.is_empty()
                    && page.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
                    && number(id) =>
            {
                Some(watch(id))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Returns the video for `link` from the cache in `dir` or from Facebook. With
/// `video`, the MP4 is downloaded too; otherwise only the details and cover.
pub(crate) fn fetch(
    link: &str,
    dir: &Path,
    video: bool,
    remaining: &mut u64,
) -> Result<Clip, String> {
    if find(link).as_deref() != Some(link) {
        return Err("Not a Facebook video link".into());
    }
    let store = || "Could not store the Facebook video".to_owned();
    fs::create_dir_all(dir).map_err(|_| store())?;
    let files = Files::new(dir, link);
    if let Some(clip) = files.cached()
        && (!video || clip.complete())
    {
        files.touch();
        return Ok(clip);
    }
    let page = fetch_page(link)?;
    let item = parse(&page.html, page.video_id.as_deref())?;
    if !files.cover.is_file()
        && let Some(url) = &item.cover
        && let Err(error) = tiktok::save_image(
            &FACEBOOK,
            url,
            &files.cover,
            tiktok::COVER_SIDE,
            tiktok::MAX_COVER,
            remaining,
        )
    {
        log::debug!("Facebook cover unavailable: {error}");
    }
    if video {
        tiktok::download_video(&FACEBOOK, &item.videos, "", &files.video, remaining)?;
    }
    let json = serde_json::to_vec(&item.clip).map_err(|_| store())?;
    tiktok::write_atomically(&files.meta, &json).map_err(|_| store())?;
    tiktok::prune(dir, tiktok::DISK_BYTES, &files.key);
    files.cached().ok_or_else(store)
}

struct Page {
    html: String,
    /// The video's id, from the address the page was finally served at.
    video_id: Option<String>,
}

fn fetch_page(link: &str) -> Result<Page, String> {
    let mut url = link.to_owned();
    for _ in 0..=MAX_HOPS {
        let mut response = ureq::get(&url)
            .header("User-Agent", tiktok::USER_AGENT)
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "en-US,en;q=0.9")
            .config()
            .timeout_global(Some(tiktok::PAGE_TIMEOUT))
            .max_redirects(5)
            .build()
            .call()
            .map_err(|error| match error {
                ureq::Error::StatusCode(404 | 410) => {
                    "This Facebook video is no longer available".to_owned()
                }
                _ => "Could not reach Facebook".to_owned(),
            })?;
        // Redirects must stay on Facebook's own site.
        let uri = ureq::ResponseExt::get_uri(&response).clone();
        if !uri.host().is_some_and(facebook_host) {
            return Err("This link does not lead to a Facebook video".into());
        }
        if login_wall(uri.path()) {
            return Err(LOGIN.into());
        }
        let html = response
            .body_mut()
            .with_config()
            .limit(MAX_PAGE)
            .read_to_string()
            .map_err(|_| "Could not read Facebook's page")?;
        if !html.contains("browser_native_")
            && let Some(next) = refresh_target(&html)
        {
            url = next;
            continue;
        }
        let video_id = video_id(uri.path(), uri.query().unwrap_or_default());
        return Ok(Page { html, video_id });
    }
    Err("Facebook redirected too many times".into())
}

const LOGIN: &str = "Facebook wants a login for this video; open the link instead";

fn login_wall(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.starts_with("/login") || path.starts_with("/checkpoint")
}

fn facebook_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "facebook.com" || host.ends_with(".facebook.com")
}

/// Where a `<meta http-equiv="refresh">` page sends the reader, if that is
/// still on Facebook over HTTPS.
fn refresh_target(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let at = lower.find("http-equiv=\"refresh\"")?;
    let tag_start = lower[..at].rfind('<')?;
    let tag = &html[tag_start..tag_start + lower[tag_start..].find('>')?];
    let content = attribute(tag, "content")?;
    // `0;url=…`, with any spacing and case.
    let target = content.split_once(';')?.1.trim_start();
    let target = target
        .get(..4)
        .filter(|prefix| prefix.eq_ignore_ascii_case("url="))
        .map_or(target, |_| &target[4..]);
    let target = unescape(target.trim().trim_matches(['\'', '"']));
    let target = if target.starts_with('/') {
        format!("https://www.facebook.com{target}")
    } else {
        target
    };
    let host = target
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    (!host.contains(['@', ':']) && facebook_host(host)).then_some(target)
}

/// A video id from the address a page was served at: `?v=`, `/reel/{id}` or
/// `/videos/…/{id}`.
fn video_id(path: &str, query: &str) -> Option<String> {
    let number =
        |part: &&str| (5..=25).contains(&part.len()) && part.chars().all(|c| c.is_ascii_digit());
    query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("v="))
        .find(number)
        .or_else(|| {
            let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
            if segments
                .iter()
                .any(|part| *part == "reel" || *part == "videos")
            {
                segments.into_iter().rev().find(number)
            } else {
                None
            }
        })
        .map(str::to_owned)
}

#[derive(Debug, PartialEq)]
struct Item {
    clip: Clip,
    /// MP4 addresses, preferred first.
    videos: Vec<String>,
    cover: Option<String>,
}

#[derive(Default)]
struct Found {
    /// `(video id, HD address, SD address)` of each video the page can play.
    deliveries: Vec<(Option<String>, Option<String>, Option<String>)>,
    width: u32,
    height: u32,
    seconds: Option<f64>,
    thumbnail: Option<String>,
}

fn parse(html: &str, id: Option<&str>) -> Result<Item, String> {
    let mut found = Found::default();
    for block in json_blocks(html) {
        let relevant = block.contains("browser_native_") || id.is_some_and(|id| block.contains(id));
        if !relevant {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(block) {
            walk(&value, id, &mut found);
        }
    }
    let delivery = found
        .deliveries
        .iter()
        .find(|(video, ..)| id.is_some() && video.as_deref() == id)
        .or_else(|| (found.deliveries.len() == 1).then(|| &found.deliveries[0]))
        .or_else(|| id.is_none().then(|| found.deliveries.first()).flatten());
    let Some((_, hd, sd)) = delivery else {
        return Err(if found.deliveries.is_empty() {
            "This Facebook video is private or needs a login; open the link instead".into()
        } else {
            "Facebook's page has changed; open the link instead".into()
        });
    };
    let seconds = found
        .seconds
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map_or(0, |seconds| seconds.round().min(24.0 * 60.0 * 60.0) as u32);
    let hd = hd.clone().filter(|url| allowed_media(url));
    let sd = sd.clone().filter(|url| allowed_media(url));
    // HD unless it would be larger than worth waiting for; the other is the
    // fallback either way.
    let hd_too_big = hd
        .as_deref()
        .and_then(bitrate)
        .is_some_and(|bits| bits / 8 * u64::from(seconds) > tiktok::PREFERRED_VIDEO);
    let videos: Vec<String> = if hd_too_big { [sd, hd] } else { [hd, sd] }
        .into_iter()
        .flatten()
        .collect();
    if videos.is_empty() {
        return Err("This Facebook video has no playable video".into());
    }
    let title = meta(html, "og:title").unwrap_or_default();
    let parts: Vec<&str> = title
        .split(" | ")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let author = if parts.len() > 1 {
        parts[parts.len() - 1].to_owned()
    } else {
        String::new()
    };
    let caption = meta(html, "og:description")
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .or_else(|| match parts.as_slice() {
            [only] => Some((*only).to_owned()),
            [_, middle @ .., _] if !middle.is_empty() => Some(middle.join(" | ")),
            _ => None,
        })
        .unwrap_or_default();
    let caption = match caption.char_indices().nth(MAX_CAPTION) {
        Some((end, _)) => format!("{}…", caption[..end].trim_end()),
        None => caption,
    };
    let cover = found
        .thumbnail
        .clone()
        .filter(|url| allowed_media(url))
        .or_else(|| meta(html, "og:image").filter(|url| allowed_media(url)));
    Ok(Item {
        clip: Clip {
            author,
            caption,
            width: found.width,
            height: found.height,
            seconds,
            ..Clip::default()
        },
        videos,
        cover,
    })
}

/// The bodies of the page's `<script type="application/json">` blocks, where
/// Facebook puts the data its own player starts from.
fn json_blocks(html: &str) -> impl Iterator<Item = &str> {
    const OPEN: &str = "<script type=\"application/json\"";
    let mut rest = html;
    std::iter::from_fn(move || {
        let start = rest.find(OPEN)?;
        let after = &rest[start + OPEN.len()..];
        let body = &after[after.find('>')? + 1..];
        let end = body.find("</script>")?;
        rest = &body[end..];
        Some(&body[..end])
    })
}

fn walk(value: &serde_json::Value, id: Option<&str>, found: &mut Found) {
    match value {
        serde_json::Value::Object(map) => {
            let text = |key: &str| {
                map.get(key)
                    .and_then(serde_json::Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            };
            let own = map.get("id").and_then(serde_json::Value::as_str);
            let hd = text("browser_native_hd_url");
            let sd = text("browser_native_sd_url");
            if hd.is_some() || sd.is_some() {
                found.deliveries.push((own.map(str::to_owned), hd, sd));
            }
            if id.is_some() && own == id {
                let side = |key: &str| {
                    map.get(key)
                        .and_then(serde_json::Value::as_u64)
                        .filter(|side| (1..=16_384).contains(side))
                        .map(|side| side as u32)
                };
                if found.width == 0
                    && let (Some(width), Some(height)) = (side("width"), side("height"))
                {
                    (found.width, found.height) = (width, height);
                }
                if found.seconds.is_none() {
                    found.seconds = map
                        .get("length_in_second")
                        .and_then(serde_json::Value::as_f64)
                        .or_else(|| {
                            map.get("playable_duration_in_ms")
                                .and_then(serde_json::Value::as_f64)
                                .map(|ms| ms / 1000.0)
                        });
                }
                if found.thumbnail.is_none() {
                    found.thumbnail = [
                        &value["preferred_thumbnail"]["image"]["uri"],
                        &value["thumbnailImage"]["uri"],
                    ]
                    .into_iter()
                    .find_map(|uri| uri.as_str().filter(|uri| !uri.is_empty()))
                    .map(str::to_owned);
                }
            }
            for child in map.values() {
                walk(child, id, found);
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                walk(child, id, found);
            }
        }
        _ => {}
    }
}

/// The `bitrate=` (bits per second) Facebook names in an MP4's address.
fn bitrate(url: &str) -> Option<u64> {
    url.split_once('?')?
        .1
        .split('&')
        .find_map(|pair| pair.strip_prefix("bitrate="))?
        .parse()
        .ok()
}

/// An Open Graph `<meta property=… content=…>` value, unescaped.
fn meta(html: &str, property: &str) -> Option<String> {
    let needle = format!("property=\"{property}\"");
    let mut rest = html;
    while let Some(at) = rest.find(&needle) {
        let start = rest[..at].rfind('<')?;
        let end = at + rest[at..].find('>')?;
        let tag = &rest[start..end];
        if tag.starts_with("<meta")
            && let Some(content) = attribute(tag, "content")
        {
            return Some(unescape(content));
        }
        rest = &rest[end..];
    }
    None
}

/// A double-quoted attribute's raw value within one tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!(" {name}=\"");
    let lower = tag.to_ascii_lowercase();
    let start = lower.find(&needle)? + needle.len();
    let end = start + tag[start..].find('"')?;
    Some(&tag[start..end])
}

/// HTML character references in an attribute value.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .map(|hex| u32::from_str_radix(hex, 16))
                .or_else(|| entity.strip_prefix('#').map(str::parse))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Media comes only over HTTPS from Facebook's own and CDN hosts.
fn allowed_media(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !host.contains(['@', ':'])
        && ["fbcdn.net", "facebook.com"]
            .iter()
            .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_video_links_only_on_facebook() {
        for (text, link) in [
            (
                "https://www.facebook.com/share/r/1A8CG3PxhJ/",
                "https://www.facebook.com/share/r/1A8CG3PxhJ/",
            ),
            (
                "look facebook.com/share/v/19abc_-Z?mibextid=x lol",
                "https://www.facebook.com/share/v/19abc_-Z/",
            ),
            (
                "(https://m.facebook.com/reel/1816561869295855?s=1)",
                "https://www.facebook.com/reel/1816561869295855/",
            ),
            (
                "https://www.facebook.com/watch/?v=1816561869295855&ref=x.",
                "https://www.facebook.com/watch/?v=1816561869295855",
            ),
            (
                "https://web.facebook.com/watch?v=1816561869295855",
                "https://www.facebook.com/watch/?v=1816561869295855",
            ),
            (
                "https://www.facebook.com/houle.homestead/videos/shes-spicy/1816561869295855/",
                "https://www.facebook.com/watch/?v=1816561869295855",
            ),
            (
                "https://www.facebook.com/61584697372945/videos/1816561869295855",
                "https://www.facebook.com/watch/?v=1816561869295855",
            ),
            ("HTTPS://FB.WATCH/aBc-12_/", "https://fb.watch/aBc-12_/"),
        ] {
            assert_eq!(find(text).as_deref(), Some(link), "{text}");
            assert_eq!(find(link).as_deref(), Some(link), "canonical {link}");
        }
        for text in [
            "no links",
            "https://www.facebook.com/someone",
            "https://www.facebook.com/share/p/1A8CG3PxhJ/",
            "https://www.facebook.com/watch/",
            "https://www.facebook.com/reel/notanumber",
            "https://facebook.com.evil.example/reel/1816561869295855",
            "https://www.facebook.com@evil.example/reel/1816561869295855",
            "https://notfacebook.com/reel/1816561869295855",
            "https://fb.watch/",
        ] {
            assert_eq!(find(text), None, "{text}");
        }
        assert!(portrait("https://www.facebook.com/share/r/1A8CG3PxhJ/"));
        assert!(!portrait("https://fb.watch/aBc-12_/"));
    }

    #[test]
    fn fetch_rejects_anything_but_a_canonical_link_before_touching_the_network() {
        let dir = std::env::temp_dir().join(format!("facebook-reject-{}", std::process::id()));
        assert!(fetch("https://example.com/video.mp4", &dir, true, &mut 100).is_err());
        assert!(
            fetch(
                "https://m.facebook.com/reel/1816561869295855",
                &dir,
                true,
                &mut 100
            )
            .is_err()
        );
        assert!(!dir.exists());
    }

    #[test]
    fn follows_meta_refresh_only_within_facebook() {
        let share = r#"<html><head><meta http-equiv="refresh" content="0;url=https://www.facebook.com/reel/1816561869295855/?rdid=Q&amp;share_url=x" /></head></html>"#;
        assert_eq!(
            refresh_target(share).as_deref(),
            Some("https://www.facebook.com/reel/1816561869295855/?rdid=Q&share_url=x")
        );
        let relative = r#"<META HTTP-EQUIV="refresh" content="0; URL=/61584697372945/videos/1816561869295855/">"#;
        assert_eq!(
            refresh_target(relative).as_deref(),
            Some("https://www.facebook.com/61584697372945/videos/1816561869295855/")
        );
        for elsewhere in [
            r#"<meta http-equiv="refresh" content="0;url=https://evil.example/x">"#,
            r#"<meta http-equiv="refresh" content="0;url=http://www.facebook.com/x">"#,
            r#"<meta http-equiv="refresh" content="0;url=https://www.facebook.com@evil.example/">"#,
        ] {
            assert_eq!(refresh_target(elsewhere), None, "{elsewhere}");
        }
        assert_eq!(
            video_id("/reel/1816561869295855/", "rdid=Q").as_deref(),
            Some("1816561869295855")
        );
        assert_eq!(
            video_id("/61584697372945/videos/1816561869295855/", "").as_deref(),
            Some("1816561869295855")
        );
        assert_eq!(
            video_id("/watch/", "ref=x&v=1816561869295855").as_deref(),
            Some("1816561869295855")
        );
        assert_eq!(video_id("/61584697372945/", ""), None);
        assert!(login_wall("/login/") && login_wall("/checkpoint/1"));
        assert!(!login_wall("/reel/1816561869295855/"));
    }

    const ID: &str = "1816561869295855";

    fn page(deliveries: serde_json::Value) -> String {
        let player = serde_json::json!({"require": [{"video": {
            "playback_video": {
                "id": ID, "width": 720, "height": 1280, "length_in_second": 15.842,
                "preferred_thumbnail": {"image": {"uri": "https://scontent-lhr11-1.xx.fbcdn.net/v/thumb.jpg"}},
                "videoDeliveryLegacyFields": deliveries,
            },
            "other": {"id": "999999999", "width": 1, "height": 1, "length_in_second": 999},
        }}]});
        format!(
            "<html><head>\
             <meta property=\"og:title\" content=\"290K views &#xb7; 39K reactions | She&#039;s spicy | houlehomestead\" />\
             <meta property=\"og:description\" content=\"She&#039;s just a little spicy &amp; more\" />\
             <meta property=\"og:image\" content=\"https://scontent-lhr11-1.xx.fbcdn.net/og.jpg?a=1&amp;b=2\" />\
             </head><body>\
             <script type=\"application/json\" data-sjs>{{\"unrelated\":true}}</script>\
             <script type=\"application/json\" data-content-len=\"9\" data-sjs>{player}</script>\
             </body></html>"
        )
    }

    #[test]
    fn parses_the_video_the_page_is_for() {
        let html = page(serde_json::json!({
            "id": ID,
            "browser_native_hd_url": "https://video-lhr11-1.xx.fbcdn.net/o1/hd.mp4?bitrate=2000000&x=1",
            "browser_native_sd_url": "https://video-lhr6-1.xx.fbcdn.net/o1/sd.mp4?bitrate=631144",
        }));
        let item = parse(&html, Some(ID)).unwrap();
        assert_eq!(item.clip.author, "houlehomestead");
        assert_eq!(item.clip.caption, "She's just a little spicy & more");
        assert_eq!(
            (item.clip.width, item.clip.height, item.clip.seconds),
            (720, 1280, 16)
        );
        assert_eq!(
            item.videos,
            [
                "https://video-lhr11-1.xx.fbcdn.net/o1/hd.mp4?bitrate=2000000&x=1",
                "https://video-lhr6-1.xx.fbcdn.net/o1/sd.mp4?bitrate=631144",
            ]
        );
        assert_eq!(
            item.cover.as_deref(),
            Some("https://scontent-lhr11-1.xx.fbcdn.net/v/thumb.jpg")
        );
    }

    #[test]
    fn prefers_the_smaller_rendition_for_long_videos_and_drops_foreign_hosts() {
        let html = page(serde_json::json!({
            "id": ID,
            // 200 Mbit/s for 16 s is far over the preferred size.
            "browser_native_hd_url": "https://video.xx.fbcdn.net/hd.mp4?bitrate=200000000",
            "browser_native_sd_url": "https://video.xx.fbcdn.net/sd.mp4",
        }));
        assert_eq!(
            parse(&html, Some(ID)).unwrap().videos,
            [
                "https://video.xx.fbcdn.net/sd.mp4",
                "https://video.xx.fbcdn.net/hd.mp4?bitrate=200000000"
            ]
        );
        let foreign = page(serde_json::json!({
            "id": ID,
            "browser_native_hd_url": "https://evil.example/hd.mp4",
            "browser_native_sd_url": "http://video.xx.fbcdn.net/sd.mp4",
        }));
        assert_eq!(
            parse(&foreign, Some(ID)).unwrap_err(),
            "This Facebook video has no playable video"
        );
    }

    #[test]
    fn explains_pages_without_this_video() {
        assert_eq!(
            parse("<html>log in</html>", Some(ID)).unwrap_err(),
            "This Facebook video is private or needs a login; open the link instead"
        );
        // Several other videos and none of ours: never play the wrong one.
        let html = format!(
            "<script type=\"application/json\">{}</script>",
            serde_json::json!([
                {"id": "111111", "browser_native_sd_url": "https://video.xx.fbcdn.net/a.mp4"},
                {"id": "222222", "browser_native_sd_url": "https://video.xx.fbcdn.net/b.mp4"},
            ])
        );
        assert!(parse(&html, Some(ID)).is_err());
        assert_eq!(
            parse(&html, None).unwrap().videos,
            ["https://video.xx.fbcdn.net/a.mp4"]
        );
    }

    #[test]
    fn reads_open_graph_fields() {
        let html = "<meta property=\"og:url\" content=\"x\" /><meta property=\"og:title\" content=\"A &amp; B &#8212; &#xE9; &bogus; &\" />";
        assert_eq!(
            meta(html, "og:title").as_deref(),
            Some("A & B — é &bogus; &")
        );
        assert_eq!(meta(html, "og:image"), None);
    }

    #[test]
    fn media_hosts_are_facebooks_own() {
        assert!(allowed_media(
            "https://video-lhr11-1.xx.fbcdn.net/o1/v.mp4?x=1"
        ));
        assert!(allowed_media("https://scontent.xx.fbcdn.net/a.jpg"));
        assert!(!allowed_media("http://video.xx.fbcdn.net/a"));
        assert!(!allowed_media("https://fbcdn.net.evil.example/a"));
        assert!(!allowed_media("https://user@evil.example/.fbcdn.net"));
        assert!(!allowed_media("https://notfbcdn.net/a"));
    }
}
