//! TikTok and Facebook links played inside the chat. A TikTok link is resolved
//! through TikTok's own public web page, which names the clip's MP4 (or a photo
//! post's pictures) and cover image; `crate::facebook` does the same for
//! Facebook. They are kept in a byte-bounded cache per site (`cache/tiktok`,
//! `cache/facebook`), keyed by the link. Only the link itself is sent, and only
//! to that site's hosts; this is plain HTTP, no browser.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Bytes of videos, covers and metadata kept on disk, per site.
pub const DISK_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PAGE: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_COVER: u64 = 4 * 1024 * 1024;
/// Media allowance per linked post, reserved in ChatStore.backgroundClipBytes.
const BACKGROUND_BYTES: u64 = 16 * 1024 * 1024;
/// Largest clip downloaded; TikToks at the web player's quality are far smaller.
pub(crate) const MAX_VIDEO: u64 = 64 * 1024 * 1024;
/// Prefer the best rendition up to this size when a site offers several.
pub(crate) const PREFERRED_VIDEO: u64 = 24 * 1024 * 1024;
pub(crate) const COVER_SIDE: u32 = 480;
/// Photo-post pictures are kept large enough for the image viewer.
const PHOTO_SIDE: u32 = 1600;
const MAX_PHOTO: u64 = 16 * 1024 * 1024;
/// TikTok allows 35 pictures in a photo post.
const MAX_PHOTOS: usize = 35;
pub(crate) const PAGE_TIMEOUT: Duration = Duration::from_secs(20);
const VIDEO_TIMEOUT: Duration = Duration::from_secs(120);
/// TikTok and Facebook serve their page data to ordinary browsers only.
pub(crate) const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
                          (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
const REFERER: &str = "https://www.tiktok.com/";
const DATA_MARKER: &str = "id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\"";

const TIKTOK: Host = Host {
    site: "TikTok",
    noun: "TikTok",
    referer: REFERER,
    allowed: allowed_media,
};

/// A site whose video links play in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    TikTok,
    Facebook,
}

impl Site {
    /// The site a canonical link (from [`find_playable`]) belongs to.
    pub fn of(link: &str) -> Self {
        if crate::facebook::find(link).as_deref() == Some(link) {
            Self::Facebook
        } else {
            Self::TikTok
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::TikTok => "TikTok",
            Self::Facebook => "Facebook",
        }
    }

    /// Its cache folder, under the app's cache directory.
    pub fn folder(self) -> &'static str {
        match self {
            Self::TikTok => "tiktok",
            Self::Facebook => "facebook",
        }
    }
}

/// Which sites' links play in place, from Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Sites {
    pub tiktok: bool,
    pub facebook: bool,
}

impl Sites {
    pub fn allows(self, site: Site) -> bool {
        match site {
            Site::TikTok => self.tiktok,
            Site::Facebook => self.facebook,
        }
    }
}

/// The first link in `text` that plays in place on one of `sites`, in its
/// canonical form (also its cache key). Earlier links win across sites.
pub fn find_playable(text: &str, sites: Sites) -> Option<String> {
    let tiktok = sites.tiktok && mentions_tiktok(text);
    let facebook = sites.facebook && crate::facebook::mentioned(text);
    if !tiktok && !facebook {
        return None;
    }
    tokens(text).find_map(|token| {
        tiktok.then(|| canonical(token)).flatten().or_else(|| {
            facebook
                .then(|| crate::facebook::canonical(token))
                .flatten()
        })
    })
}

/// Whether a playable link's player is portrait (TikToks and Facebook reels)
/// rather than landscape. It is known from the link alone, so a row's height
/// never depends on what has been fetched.
pub fn portrait(link: &str) -> bool {
    match Site::of(link) {
        Site::TikTok => true,
        Site::Facebook => crate::facebook::portrait(link),
    }
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "<>\"'()[]{}".contains(c))
        .filter(|token| !token.is_empty())
}

/// What the chat shows for a TikTok link. Paths are filled from the cache.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub author: String,
    pub caption: String,
    pub width: u32,
    pub height: u32,
    pub seconds: u32,
    /// Pixel sizes of a photo post's pictures, in order; empty for a video.
    #[serde(default)]
    pub photo_sizes: Vec<[u32; 2]>,
    #[serde(skip)]
    pub cover: Option<PathBuf>,
    #[serde(skip)]
    pub video: Option<PathBuf>,
    /// A photo post's downloaded pictures, in order, up to the first missing one.
    #[serde(skip)]
    pub photos: Vec<PathBuf>,
}

impl Clip {
    /// Whether this is a photo post rather than a video.
    pub fn is_photos(&self) -> bool {
        !self.photo_sizes.is_empty()
    }

    /// Whether everything it shows is on disk: the video, or every picture.
    pub fn complete(&self) -> bool {
        if self.is_photos() {
            self.photos.len() == self.photo_sizes.len()
        } else {
            self.video.is_some()
        }
    }
}

/// Where the interface stands with one link.
#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    /// A fetch is in flight; `video` when it also downloads the MP4 or the
    /// pictures. `known` keeps what an earlier fetch showed meanwhile.
    Fetching {
        video: bool,
        known: Option<Clip>,
    },
    Ready(Clip),
    Failed(String),
}

impl Load {
    /// Keep the cover and dimensions available while the full post downloads.
    pub fn clip(&self) -> Option<&Clip> {
        match self {
            Self::Ready(clip) => Some(clip),
            Self::Fetching { known, .. } => known.as_ref(),
            Self::Failed(_) => None,
        }
    }
}

/// The first TikTok video or photo-post link in `text`, in a canonical form that
/// is also its cache key. Only TikTok's own hosts and post/short-link paths are
/// accepted. A photo post is named by its `/video/` address, the one TikTok's
/// page data is served for.
pub fn find(text: &str) -> Option<String> {
    if !mentions_tiktok(text) {
        return None;
    }
    tokens(text)
        .filter(|token| mentions_tiktok(token))
        .find_map(canonical)
}

/// `text` with the first occurrence of `link` (a canonical link from
/// [`find_playable`]) taken out, for a bubble whose player already stands for
/// that link. Empty when the link was all it said.
pub fn without_link(text: &str, link: &str) -> String {
    let token = tokens(text).find(|token| {
        canonical(token).as_deref() == Some(link)
            || crate::facebook::canonical(token).as_deref() == Some(link)
    });
    let Some(token) = token else {
        return text.to_owned();
    };
    // The whole token goes, with any punctuation that only followed the link.
    let link = token;
    let start = link.as_ptr() as usize - text.as_ptr() as usize;
    let mut rest = String::with_capacity(text.len());
    rest.push_str(text[..start].trim_end());
    let after = text[start + link.len()..].trim_start();
    if !rest.is_empty() && !after.is_empty() {
        rest.push(if text[..start].contains('\n') || after.starts_with('\n') {
            '\n'
        } else {
            ' '
        });
    }
    rest.push_str(after.trim_end());
    rest
}

/// A cheap, allocation-free test run for every drawn text message.
fn mentions_tiktok(text: &str) -> bool {
    text.as_bytes()
        .windows(10)
        .any(|window| window.eq_ignore_ascii_case(b"tiktok.com"))
}

fn canonical(token: &str) -> Option<String> {
    let token = token.trim_end_matches(|c: char| ".,;:!?*_~".contains(c));
    let lower = token.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .map_or(token, |stripped| &token[token.len() - stripped.len()..]);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let code = |part: &str| {
        (1..=32).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric())
    };
    match host.to_ascii_lowercase().as_str() {
        short @ ("vm.tiktok.com" | "vt.tiktok.com") => match segments.as_slice() {
            [id, ..] if code(id) => Some(format!("https://{short}/{id}/")),
            _ => None,
        },
        "www.tiktok.com" | "m.tiktok.com" | "tiktok.com" => match segments.as_slice() {
            ["t", id, ..] if code(id) => Some(format!("https://www.tiktok.com/t/{id}/")),
            [user, "video" | "photo", id, ..]
                if user.len() > 1
                    && user.starts_with('@')
                    && user[1..]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
                    && (1..=25).contains(&id.len())
                    && id.chars().all(|c| c.is_ascii_digit()) =>
            {
                Some(format!("https://www.tiktok.com/{user}/video/{id}"))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Returns the clip for `link` (from [`find_playable`]) from the cache or its
/// site. With `video`, the MP4 or a photo post's pictures are downloaded too;
/// otherwise only the details and cover are fetched.
pub fn fetch(link: &str, dir: &Path, video: bool) -> Result<Clip, String> {
    fetch_with_limit(link, dir, video, u64::MAX)
}

pub(crate) fn fetch_background(link: &str, dir: &Path, video: bool) -> Result<Clip, String> {
    fetch_with_limit(link, dir, video, BACKGROUND_BYTES)
}

fn fetch_with_limit(
    link: &str,
    dir: &Path,
    video: bool,
    mut remaining: u64,
) -> Result<Clip, String> {
    if Site::of(link) == Site::Facebook {
        return crate::facebook::fetch(link, dir, video, &mut remaining);
    }
    fetch_tiktok(link, dir, video, &mut remaining)
}

fn fetch_tiktok(link: &str, dir: &Path, video: bool, remaining: &mut u64) -> Result<Clip, String> {
    if find(link).as_deref() != Some(link) {
        return Err("Not a TikTok video link".into());
    }
    fs::create_dir_all(dir).map_err(|_| "Could not store the TikTok")?;
    let files = Files::new(dir, link);
    if let Some(clip) = files.cached()
        && (!video || clip.complete())
    {
        files.touch();
        return Ok(clip);
    }
    let mut page = fetch_page(link)?;
    // A short link to a photo post lands on its `/photo/` page, which carries
    // no post data; the same post's `/video/` address does.
    if let Some(post) = page.photo_post.take()
        && post != link
    {
        page = fetch_page(&post)?;
    }
    let item = parse(&page.html)?;
    if !files.cover.is_file()
        && let Some(url) = &item.cover
        && let Err(error) = save_image(&TIKTOK, url, &files.cover, COVER_SIDE, MAX_COVER, remaining)
    {
        log::debug!("TikTok cover unavailable: {error}");
    }
    if video && item.clip.is_photos() {
        for (index, url) in item.photos.iter().enumerate() {
            let dest = files.photo(index);
            if !dest.is_file() {
                save_image(&TIKTOK, url, &dest, PHOTO_SIDE, MAX_PHOTO, remaining)
                    .map_err(|_| "Could not download the photos".to_owned())?;
            }
        }
    } else if video {
        download_video(
            &TIKTOK,
            &item.videos,
            &page.cookies,
            &files.video,
            remaining,
        )?;
    }
    let json = serde_json::to_vec(&item.clip).map_err(|_| "Could not store the TikTok")?;
    write_atomically(&files.meta, &json).map_err(|_| "Could not store the TikTok")?;
    prune(dir, DISK_BYTES, &files.key);
    files
        .cached()
        .ok_or_else(|| "Could not store the TikTok".into())
}

/// One link's files in a site's cache folder.
pub(crate) struct Files {
    dir: PathBuf,
    pub key: String,
    pub meta: PathBuf,
    pub cover: PathBuf,
    pub video: PathBuf,
}

impl Files {
    pub fn new(dir: &Path, link: &str) -> Self {
        let digest = Sha256::digest(link.as_bytes());
        let key: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        Self {
            meta: dir.join(format!("{key}.json")),
            cover: dir.join(format!("{key}.jpg")),
            video: dir.join(format!("{key}.mp4")),
            dir: dir.to_owned(),
            key,
        }
    }

    fn photo(&self, index: usize) -> PathBuf {
        self.dir.join(format!("{}.p{index}.jpg", self.key))
    }

    pub fn cached(&self) -> Option<Clip> {
        let mut clip: Clip = serde_json::from_slice(&fs::read(&self.meta).ok()?).ok()?;
        clip.cover = self.cover.is_file().then(|| self.cover.clone());
        clip.video = self.video.is_file().then(|| self.video.clone());
        clip.photos = (0..clip.photo_sizes.len())
            .map(|index| self.photo(index))
            .take_while(|path| path.is_file())
            .collect();
        Some(clip)
    }

    /// Marks the entry as recently used for pruning.
    pub fn touch(&self) {
        let photos = (0..MAX_PHOTOS).map(|index| self.photo(index));
        for path in [self.meta.clone(), self.cover.clone(), self.video.clone()]
            .into_iter()
            .chain(photos)
        {
            if let Ok(file) = File::options().write(true).open(&path) {
                let _ = file.set_modified(SystemTime::now());
            }
        }
    }
}

struct Page {
    html: String,
    cookies: String,
    /// Where a link that landed on a photo post's page finds its data.
    photo_post: Option<String>,
}

fn fetch_page(link: &str) -> Result<Page, String> {
    let mut response = ureq::get(link)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Accept-Language", "en-US,en;q=0.9")
        .config()
        .timeout_global(Some(PAGE_TIMEOUT))
        .max_redirects(5)
        .build()
        .call()
        .map_err(|error| match error {
            ureq::Error::StatusCode(404 | 410) => "This TikTok is no longer available".to_owned(),
            _ => "Could not reach TikTok".to_owned(),
        })?;
    // Redirects from a short link must stay on TikTok's own site.
    let uri = ureq::ResponseExt::get_uri(&response);
    let landed = uri.host().map(str::to_ascii_lowercase);
    if !landed.is_some_and(|host| host == "tiktok.com" || host.ends_with(".tiktok.com")) {
        return Err("This link does not lead to a TikTok".into());
    }
    let photo_post = uri
        .path()
        .contains("/photo/")
        .then(|| canonical(&uri.to_string()))
        .flatten();
    let cookies = cookie_header(
        response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok()),
    );
    let html = response
        .body_mut()
        .with_config()
        .limit(MAX_PAGE)
        .read_to_string()
        .map_err(|_| "Could not read TikTok's page")?;
    Ok(Page {
        html,
        cookies,
        photo_post,
    })
}

/// The `name=value` pairs of `Set-Cookie` headers, for the media request.
/// TikTok's video hosts answer only with the page's session cookies.
fn cookie_header<'a>(set_cookies: impl Iterator<Item = &'a str>) -> String {
    set_cookies
        .filter_map(|cookie| cookie.split(';').next())
        .map(str::trim)
        .filter(|pair| {
            pair.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() && c != ',')
            })
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, PartialEq)]
struct Item {
    clip: Clip,
    /// Candidate MP4 addresses, preferred first.
    videos: Vec<String>,
    /// A photo post's pictures, in order.
    photos: Vec<String>,
    cover: Option<String>,
}

fn parse(html: &str) -> Result<Item, String> {
    let unexpected = || "TikTok's page has changed; open the link instead".to_owned();
    let start = html.find(DATA_MARKER).ok_or_else(unexpected)?;
    let body = &html[start..];
    let body = &body[body.find('>').ok_or_else(unexpected)? + 1..];
    let body = &body[..body.find("</script>").ok_or_else(unexpected)?];
    let data: serde_json::Value = serde_json::from_str(body).map_err(|_| unexpected())?;
    let detail = &data["__DEFAULT_SCOPE__"]["webapp.video-detail"];
    if detail.is_null() {
        return Err("This TikTok is unavailable".into());
    }
    if detail["statusCode"].as_i64().unwrap_or(0) != 0 {
        return Err("This TikTok is private or was removed".into());
    }
    let item = &detail["itemInfo"]["itemStruct"];
    let video = &item["video"];
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().trim().to_owned();
    let number = |value: &serde_json::Value| {
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
    };
    let side = |value: &serde_json::Value| number(value).unwrap_or(0).min(16_384) as u32;
    let first_allowed = |list: &serde_json::Value| {
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .find(|url| allowed_media(url))
            .map(str::to_owned)
    };
    let author = text(&item["author"]["uniqueId"]);
    let caption = text(&item["desc"]);
    if let Some(images) = item["imagePost"]["images"].as_array() {
        let (photos, photo_sizes): (Vec<String>, Vec<[u32; 2]>) = images
            .iter()
            .filter_map(|image| {
                let url = first_allowed(&image["imageURL"]["urlList"])?;
                Some((
                    url,
                    [side(&image["imageWidth"]), side(&image["imageHeight"])],
                ))
            })
            .take(MAX_PHOTOS)
            .unzip();
        if photos.is_empty() {
            return Err("This TikTok has no photos to show".into());
        }
        let cover = first_allowed(&item["imagePost"]["cover"]["imageURL"]["urlList"])
            .or_else(|| Some(photos[0].clone()));
        let [width, height] = photo_sizes[0];
        return Ok(Item {
            clip: Clip {
                author,
                caption,
                width,
                height,
                photo_sizes,
                ..Clip::default()
            },
            videos: Vec::new(),
            photos,
            cover,
        });
    }
    let mut renditions: Vec<(u64, String)> = video["bitrateInfo"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|rendition| {
            let address = &rendition["PlayAddr"];
            let url = address["UrlList"].as_array()?.first()?.as_str()?;
            Some((
                number(&address["DataSize"]).unwrap_or(u64::MAX),
                url.to_owned(),
            ))
        })
        .filter(|(size, url)| *size <= MAX_VIDEO && allowed_media(url))
        .collect();
    // Best rendition within the preferred size first, then smaller ones.
    renditions.sort_by_key(|(size, _)| {
        if *size <= PREFERRED_VIDEO {
            (0, u64::MAX - size)
        } else {
            (1, *size)
        }
    });
    let mut videos: Vec<String> = renditions.into_iter().map(|(_, url)| url).collect();
    for key in ["playAddr", "downloadAddr"] {
        let url = text(&video[key]);
        if allowed_media(&url) && !videos.contains(&url) {
            videos.push(url);
        }
    }
    if videos.is_empty() {
        return Err("This TikTok has no playable video".into());
    }
    let cover = ["cover", "originCover"]
        .into_iter()
        .map(|key| text(&video[key]))
        .find(|url| allowed_media(url));
    let clip = Clip {
        author,
        caption,
        width: side(&video["width"]),
        height: side(&video["height"]),
        seconds: number(&video["duration"]).unwrap_or(0).min(24 * 60 * 60) as u32,
        ..Clip::default()
    };
    Ok(Item {
        clip,
        videos,
        photos: Vec::new(),
        cover,
    })
}

/// How media is fetched from one site: its name for messages, the page it is
/// requested from, and the only hosts it may come from.
pub(crate) struct Host {
    /// The site, as in "TikTok refused the download".
    pub site: &'static str,
    /// One post, as in "Could not store the Facebook video".
    pub noun: &'static str,
    pub referer: &'static str,
    pub allowed: fn(&str) -> bool,
}

/// Media comes only over HTTPS from TikTok's own and CDN hosts.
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
        && [
            "tiktok.com",
            "tiktokcdn.com",
            "tiktokcdn-us.com",
            "tiktokcdn-eu.com",
            "tiktokv.com",
            "tiktokv.us",
            "tiktokv.eu",
        ]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn media_request(
    host: &Host,
    url: &str,
    cookies: &str,
    timeout: Duration,
) -> Result<ureq::Body, String> {
    let mut request = ureq::get(url)
        .header("User-Agent", USER_AGENT)
        .header("Referer", host.referer);
    if !cookies.is_empty() {
        request = request.header("Cookie", cookies);
    }
    let response = request
        .config()
        .timeout_global(Some(timeout))
        .max_redirects(3)
        .build()
        .call()
        .map_err(|_| format!("{} refused the download", host.site))?;
    let landed = ureq::ResponseExt::get_uri(&response).to_string();
    if !(host.allowed)(&landed) {
        return Err(format!("{} sent the download elsewhere", host.site));
    }
    Ok(response.into_body())
}

/// Charge every media byte read, even on a failed URL. The underlying
/// ureq limit reports overflow as an error instead of storing a truncated file.
struct MediaReader<'a, R> {
    inner: R,
    remaining: &'a mut u64,
}

impl<R: Read> Read for MediaReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        *self.remaining -= read as u64;
        Ok(read)
    }
}

fn media_reader<'a>(
    body: &'a mut ureq::Body,
    limit: u64,
    remaining: &'a mut u64,
) -> impl Read + 'a {
    MediaReader {
        inner: body.with_config().limit(limit.min(*remaining)).reader(),
        remaining,
    }
}

/// Downloads the first of `urls` that answers with an MP4, within
/// [`MAX_VIDEO`].
pub(crate) fn download_video(
    host: &Host,
    urls: &[String],
    cookies: &str,
    dest: &Path,
    remaining: &mut u64,
) -> Result<(), String> {
    let mut last = format!("This {} has no playable video", host.noun);
    for url in urls {
        if *remaining < 12 {
            break;
        }
        match download_one(host, url, cookies, dest, remaining) {
            Ok(()) => return Ok(()),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn download_one(
    host: &Host,
    url: &str,
    cookies: &str,
    dest: &Path,
    remaining: &mut u64,
) -> Result<(), String> {
    let mut body = media_request(host, url, cookies, VIDEO_TIMEOUT)?;
    let mut reader = media_reader(&mut body, MAX_VIDEO, remaining);
    let staging = staging(dest);
    let store = || format!("Could not store the {}", host.noun);
    let result = (|| {
        let mut file = File::create(&staging).map_err(|_| store())?;
        let mut head = [0u8; 12];
        reader
            .read_exact(&mut head)
            .map_err(|_| format!("{} sent no video", host.site))?;
        if &head[4..8] != b"ftyp" {
            return Err(format!("{} sent something other than a video", host.site));
        }
        file.write_all(&head).map_err(|_| store())?;
        std::io::copy(&mut reader, &mut file)
            .map_err(|_| format!("The {} download stopped", host.noun))?;
        file.sync_all().map_err(|_| store())?;
        fs::rename(&staging, dest).map_err(|_| store())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    result
}

/// Stores an image from `host` as a JPEG no larger than `side` on either edge.
pub(crate) fn save_image(
    host: &Host,
    url: &str,
    dest: &Path,
    side: u32,
    limit: u64,
    remaining: &mut u64,
) -> Result<(), String> {
    if *remaining == 0 {
        return Err("Media allowance exhausted".into());
    }
    let mut body = media_request(host, url, "", PAGE_TIMEOUT)?;
    let mut bytes = Vec::new();
    media_reader(&mut body, limit, remaining)
        .read_to_end(&mut bytes)
        .map_err(|_| "could not read the image")?;
    let image = image::load_from_memory(&bytes).map_err(|_| "unreadable image")?;
    let image = if image.width().max(image.height()) > side {
        image.thumbnail(side, side)
    } else {
        image
    }
    .to_rgb8();
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .map_err(|_| "could not encode the image")?;
    write_atomically(dest, jpeg.get_ref()).map_err(|_| "could not store the image".into())
}

/// Staging names carry the writer's process id so a later launch can tell
/// abandoned files from another running copy's.
fn staging(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    dest.with_file_name(format!(".{name}.{}.part", std::process::id()))
}

pub(crate) fn write_atomically(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let staging = staging(dest);
    let result = fs::write(&staging, bytes).and_then(|()| fs::rename(&staging, dest));
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    result
}

/// Keeps the cache within `budget`, dropping the least recently used clips
/// whole. Staging files of other processes are abandoned and removed.
pub(crate) fn prune(dir: &Path, budget: u64, keep: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let own = format!(".{}.part", std::process::id());
    let mut groups: std::collections::HashMap<String, (u64, SystemTime, Vec<PathBuf>)> =
        Default::default();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            if name.ends_with(".part") && !name.ends_with(&own) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let key = name.split('.').next().unwrap_or_default().to_owned();
        let group = groups
            .entry(key)
            .or_insert((0, SystemTime::UNIX_EPOCH, Vec::new()));
        group.0 += meta.len();
        group.1 = group
            .1
            .max(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH));
        group.2.push(path);
    }
    let mut total: u64 = groups.values().map(|group| group.0).sum();
    let mut oldest: Vec<_> = groups
        .into_iter()
        .filter(|(key, _)| key != keep)
        .map(|(_, group)| group)
        .collect();
    oldest.sort_by_key(|group| group.1);
    for (bytes, _, paths) in oldest {
        if total <= budget {
            break;
        }
        for path in paths {
            let _ = fs::remove_file(path);
        }
        total = total.saturating_sub(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_budget_is_shared_across_pictures_and_failed_attempts() {
        let mut remaining = 12;
        let mut body = ureq::Body::builder().data(vec![1; 6]);
        media_reader(&mut body, 20, &mut remaining)
            .read_to_end(&mut vec![])
            .unwrap();
        assert_eq!(remaining, 6);
        let mut second = ureq::Body::builder().data(vec![2; 8]);
        assert!(
            media_reader(&mut second, 20, &mut remaining)
                .read_to_end(&mut vec![])
                .is_err()
        );
        assert_eq!(remaining, 0);
    }

    #[test]
    fn finds_short_and_full_video_links_only_on_tiktok() {
        assert_eq!(
            find("look https://vm.tiktok.com/ZN8H4ATbe/ lol").as_deref(),
            Some("https://vm.tiktok.com/ZN8H4ATbe/")
        );
        assert_eq!(
            find("vt.tiktok.com/AbC123?x=1.").as_deref(),
            Some("https://vt.tiktok.com/AbC123/")
        );
        assert_eq!(
            find("(https://www.tiktok.com/@scout2015/video/6718335390845095173?is_from_webapp=1)")
                .as_deref(),
            Some("https://www.tiktok.com/@scout2015/video/6718335390845095173")
        );
        assert_eq!(
            find("HTTPS://WWW.TIKTOK.COM/t/ZTabc/").as_deref(),
            Some("https://www.tiktok.com/t/ZTabc/")
        );
        assert_eq!(
            find("first https://example.com/tiktok.com then https://vm.tiktok.com/Two/").as_deref(),
            Some("https://vm.tiktok.com/Two/")
        );
        assert_eq!(
            find("https://www.tiktok.com/@tbone1236/photo/7711059088846654742?_r=1&image_index=1")
                .as_deref(),
            Some("https://www.tiktok.com/@tbone1236/video/7711059088846654742"),
            "a photo post is read through its /video/ address"
        );
        for text in [
            "no links here",
            "https://www.tiktok.com/@someone",
            "https://vm.tiktok.com/",
            "https://vm.tiktok.com/bad-code/",
            "https://evil.tiktok.com.example/abc",
            "https://notvm.tiktok.com/abc",
            "https://vm.tiktok.com@evil.example/abc",
        ] {
            assert_eq!(find(text), None, "{text}");
        }
    }

    #[test]
    fn fetch_rejects_anything_but_a_canonical_link_before_touching_the_network() {
        let dir = std::env::temp_dir().join(format!("tiktok-reject-{}", std::process::id()));
        assert!(fetch("https://example.com/video.mp4", &dir, true).is_err());
        assert!(fetch("https://vm.tiktok.com/abc", &dir, true).is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn the_link_text_gives_way_to_the_player() {
        let link = "https://vm.tiktok.com/ZN8H4ATbe/";
        assert_eq!(without_link("https://vm.tiktok.com/ZN8H4ATbe/", link), "");
        assert_eq!(
            without_link("  https://vm.tiktok.com/ZN8H4ATbe/.\n", link),
            ""
        );
        assert_eq!(
            without_link("look at this https://vm.tiktok.com/ZN8H4ATbe/ lol", link),
            "look at this lol"
        );
        assert_eq!(
            without_link("ha\nhttps://vm.tiktok.com/ZN8H4ATbe/\nso true", link),
            "ha\nso true"
        );
        // Only the link the player stands for goes; other links stay.
        assert_eq!(
            without_link(
                "https://example.com/tiktok.com https://vm.tiktok.com/A/",
                "https://vm.tiktok.com/A/"
            ),
            "https://example.com/tiktok.com"
        );
        assert_eq!(without_link("no link", link), "no link");
        let reel = "https://www.facebook.com/share/r/1A8CG3PxhJ/";
        assert_eq!(
            without_link("https://www.facebook.com/share/r/1A8CG3PxhJ/ haha", reel),
            "haha"
        );
    }

    #[test]
    fn finds_the_first_playable_link_among_switched_on_sites() {
        let both = Sites {
            tiktok: true,
            facebook: true,
        };
        let text = "https://fb.watch/abcDEF12/ and https://vm.tiktok.com/Two/";
        assert_eq!(
            find_playable(text, both).as_deref(),
            Some("https://fb.watch/abcDEF12/")
        );
        let tiktok = Sites {
            facebook: false,
            ..both
        };
        assert_eq!(
            find_playable(text, tiktok).as_deref(),
            Some("https://vm.tiktok.com/Two/")
        );
        assert_eq!(find_playable(text, Sites::default()), None);
        assert_eq!(Site::of("https://fb.watch/abcDEF12/"), Site::Facebook);
        assert_eq!(Site::of("https://vm.tiktok.com/Two/"), Site::TikTok);
        assert!(portrait("https://vm.tiktok.com/Two/"));
        assert!(portrait("https://www.facebook.com/reel/1816561869295855/"));
        assert!(!portrait(
            "https://www.facebook.com/watch/?v=1816561869295855"
        ));
    }

    #[test]
    fn keeps_only_cookie_pairs() {
        let headers = [
            "tt_chain_token=abc; Path=/; Domain=.tiktok.com; Secure",
            "ttwid=1%7Cxyz; HttpOnly",
            "; Path=/",
            "broken",
        ];
        assert_eq!(
            cookie_header(headers.into_iter()),
            "tt_chain_token=abc; ttwid=1%7Cxyz"
        );
    }

    fn page(item: serde_json::Value) -> String {
        let data = serde_json::json!({
            "__DEFAULT_SCOPE__": {"webapp.video-detail": {"statusCode": 0, "itemInfo": {"itemStruct": item}}}
        });
        format!(
            "<html><script id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\" type=\"application/json\">{data}</script></html>"
        )
    }

    #[test]
    fn parses_page_data_and_prefers_the_best_rendition_within_budget() {
        let html = page(serde_json::json!({
            "desc": " Scramble up ur name ",
            "author": {"uniqueId": "scout2015"},
            "video": {
                "width": 576, "height": 1024, "duration": 10,
                "playAddr": "https://v16-webapp-prime.tiktok.com/video/play",
                "cover": "https://p16-sign-va.tiktokcdn.com/cover.jpeg",
                "bitrateInfo": [
                    {"PlayAddr": {"DataSize": "1307586", "UrlList": ["https://v16.tiktokcdn.com/lowest"]}},
                    {"PlayAddr": {"DataSize": 2953029, "UrlList": ["https://v16.tiktokcdn.com/normal"]}},
                    {"PlayAddr": {"DataSize": 40000000, "UrlList": ["https://v16.tiktokcdn.com/huge"]}},
                    {"PlayAddr": {"DataSize": 100, "UrlList": ["https://evil.example/x"]}},
                ]
            }
        }));
        let item = parse(&html).unwrap();
        assert_eq!(item.clip.author, "scout2015");
        assert_eq!(item.clip.caption, "Scramble up ur name");
        assert_eq!(
            (item.clip.width, item.clip.height, item.clip.seconds),
            (576, 1024, 10)
        );
        assert_eq!(
            item.videos,
            [
                "https://v16.tiktokcdn.com/normal",
                "https://v16.tiktokcdn.com/lowest",
                "https://v16.tiktokcdn.com/huge",
                "https://v16-webapp-prime.tiktok.com/video/play",
            ]
        );
        assert_eq!(
            item.cover.as_deref(),
            Some("https://p16-sign-va.tiktokcdn.com/cover.jpeg")
        );
    }

    #[test]
    fn parses_photo_posts_in_order() {
        let html = page(serde_json::json!({
            "desc": "#dads",
            "author": {"uniqueId": "tbone1236"},
            "imagePost": {
                "cover": {"imageURL": {"urlList": ["https://p19-common-sign.tiktokcdn-eu.com/cover"]}},
                "images": [
                    {"imageURL": {"urlList": ["https://p16-common-sign.tiktokcdn-eu.com/one", "https://p19.tiktokcdn-eu.com/one"]}, "imageWidth": 1440, "imageHeight": 2880},
                    {"imageURL": {"urlList": ["https://evil.example/two"]}, "imageWidth": 10, "imageHeight": 10},
                    {"imageURL": {"urlList": ["https://p16-common-sign.tiktokcdn-eu.com/three"]}, "imageWidth": "1768", "imageHeight": "2880"}
                ]
            },
            "video": {"playAddr": "", "duration": "0", "width": "0", "height": "0"}
        }));
        let item = parse(&html).unwrap();
        assert!(item.clip.is_photos() && item.videos.is_empty());
        assert_eq!(
            item.photos,
            [
                "https://p16-common-sign.tiktokcdn-eu.com/one",
                "https://p16-common-sign.tiktokcdn-eu.com/three"
            ]
        );
        assert_eq!(item.clip.photo_sizes, [[1440, 2880], [1768, 2880]]);
        assert_eq!((item.clip.width, item.clip.height), (1440, 2880));
        assert_eq!(
            item.cover.as_deref(),
            Some("https://p19-common-sign.tiktokcdn-eu.com/cover")
        );
        let none = page(serde_json::json!({"imagePost": {"images": []}, "video": {}}));
        assert_eq!(
            parse(&none).unwrap_err(),
            "This TikTok has no photos to show"
        );
    }

    #[test]
    fn explains_unplayable_pages() {
        assert!(parse("<html>captcha</html>").is_err());
        assert_eq!(
            parse(&page(
                serde_json::json!({"video": {"playAddr": "http://insecure/"}})
            ))
            .unwrap_err(),
            "This TikTok has no playable video"
        );
        let removed = format!(
            "<script id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\">{}</script>",
            serde_json::json!({"__DEFAULT_SCOPE__": {"webapp.video-detail": {"statusCode": 10204}}})
        );
        assert_eq!(
            parse(&removed).unwrap_err(),
            "This TikTok is private or was removed"
        );
    }

    #[test]
    fn media_hosts_are_tiktoks_own() {
        assert!(allowed_media("https://v16-webapp-prime.tiktok.com/video/x"));
        assert!(allowed_media("https://p16-sign-va.tiktokcdn.com/obj?x=1"));
        assert!(allowed_media("https://v19.tiktokcdn-us.com/a"));
        assert!(!allowed_media("http://v16.tiktokcdn.com/a"));
        assert!(!allowed_media("https://tiktokcdn.com.evil.example/a"));
        assert!(!allowed_media("https://user@evil.example/.tiktokcdn.com"));
        assert!(!allowed_media("https://faketiktok.com/a"));
    }

    #[test]
    fn cached_clips_are_served_without_the_network_and_pruned_whole() {
        let dir = std::env::temp_dir().join(format!("tiktok-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let link = "https://vm.tiktok.com/Cached/";
        let files = Files::new(&dir, link);
        let clip = Clip {
            author: "someone".into(),
            seconds: 7,
            ..Clip::default()
        };
        fs::write(&files.meta, serde_json::to_vec(&clip).unwrap()).unwrap();
        // Details alone answer a request without the video.
        let found = fetch(link, &dir, false).unwrap();
        assert_eq!((found.author.as_str(), found.video), ("someone", None));
        fs::write(&files.video, vec![0u8; 1000]).unwrap();
        let found = fetch(link, &dir, true).unwrap();
        assert_eq!(found.video.as_deref(), Some(files.video.as_path()));

        // A photo post is complete only with every picture.
        let photos = Files::new(&dir, "https://vm.tiktok.com/Photos/");
        let post = Clip {
            photo_sizes: vec![[1, 2], [2, 1]],
            ..Clip::default()
        };
        fs::write(&photos.meta, serde_json::to_vec(&post).unwrap()).unwrap();
        fs::write(photos.photo(0), b"jpeg").unwrap();
        let found = photos.cached().unwrap();
        assert!(found.is_photos() && !found.complete());
        fs::write(photos.photo(1), b"jpeg").unwrap();
        assert!(photos.cached().unwrap().complete());
        for index in 0..2 {
            let _ = fs::remove_file(photos.photo(index));
        }
        let _ = fs::remove_file(&photos.meta);

        let old = Files::new(&dir, "https://vm.tiktok.com/Old/");
        fs::write(&old.meta, b"{}").unwrap();
        fs::write(&old.video, vec![0u8; 1000]).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(3600);
        for path in [&old.meta, &old.video] {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        let abandoned = dir.join(".x.mp4.1.part");
        fs::write(&abandoned, b"partial").unwrap();
        prune(&dir, 1500, &files.key);
        assert!(!old.meta.exists() && !old.video.exists());
        assert!(files.meta.exists() && files.video.exists());
        assert!(!abandoned.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
