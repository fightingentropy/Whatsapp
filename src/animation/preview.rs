//! MP4 and egui adapters for Blood preview playback. The media reader and
//! ordinary eight-frame mailbox stay on the worker. Native callbacks can
//! only transfer pixels to a separate store that lives until the last wait.
use super::*;
use std::ffi::c_void;

#[repr(C)]
struct Packet {
    bytes: *const u8,
    length: usize,
    pts: i64,
    dts: i64,
    duration: u32,
}

#[repr(C)]
struct Clip {
    track: [u64; 6],
    sps: *const u8,
    sps_size: usize,
    pps: *const u8,
    pps_size: usize,
    source: *mut c_void,
    pixels: *const c_void,
    read: unsafe extern "C" fn(*mut c_void, u32, *mut Packet) -> u32,
    capture: unsafe extern "C" fn(*const c_void, *const u8, usize, usize) -> u32,
    publish: unsafe extern "C" fn(*mut c_void, u32, u64) -> u32,
}

#[repr(C)]
pub struct Playback {
    stream: unsafe extern "C" fn(*const Clip) -> u32,
    pub(super) annex: extern "C" fn(*mut u8, usize) -> u64,
    pub(super) tick: extern "C" fn(*const u64, usize, u64, u32, *mut u64, usize) -> u64,
    pub(super) cache: extern "C" fn(*mut u64, usize, u64, *mut u64, usize) -> u64,
    pub(super) canvas: extern "C" fn(u32, *const u8, usize) -> u32,
    pub(super) size: extern "C" fn(u32, u32) -> u64,
}

type Pixels = Mutex<Vec<Option<ColorImage>>>;
struct Source<'job, 'sink> {
    reader: mp4::Mp4Reader<std::io::BufReader<std::fs::File>>,
    track: u32,
    current: Option<mp4::Mp4Sample>,
    images: &'job Pixels,
    emit: &'job mut Sink<'sink>,
}

// A decoder failure on a build that supports unwinding must never
// unwind across the C callback boundary.
fn callback(f: impl FnOnce() -> u32) -> u32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(0)
}

unsafe extern "C" fn read(context: *mut c_void, index: u32, out: *mut Packet) -> u32 {
    callback(|| {
        // SAFETY: the worker borrows Source exclusively for each read or publish.
        // The adapter consumes these bytes before asking for the next sample.
        let src = unsafe { &mut *context.cast::<Source<'_, '_>>() };
        let Ok(Some(sample)) = src.reader.read_sample(src.track, index) else {
            return 0;
        };
        let Ok(dts) = i64::try_from(sample.start_time) else {
            return 0;
        };
        let Some(pts) = dts.checked_add(i64::from(sample.rendering_offset)) else {
            return 0;
        };
        let current = src.current.insert(sample);
        // SAFETY: the adapter provides one writable WAClipPacket.
        unsafe {
            out.write(Packet {
                bytes: current.bytes.as_ptr(),
                length: current.bytes.len(),
                pts,
                dts,
                duration: current.duration,
            });
        }
        1
    })
}

unsafe extern "C" fn capture(
    storage: *const c_void,
    base: *const u8,
    width: usize,
    height: usize,
) -> u32 {
    callback(|| {
        // SAFETY: Clip.m provides a packed, size-checked RGBA image. Its
        // session lock prevents the next callback from reusing this storage.
        let bytes = unsafe { std::slice::from_raw_parts(base, width * height * 4) };
        let frame = if width.max(height) <= MAX_WIDTH as usize {
            ColorImage::from_rgba_unmultiplied([width, height], bytes)
        } else {
            let Some(image) =
                image::RgbaImage::from_raw(width as u32, height as u32, bytes.to_vec())
            else {
                return 0;
            };
            to_color_image(&image)
        };
        // SAFETY: the store is shared by reference until the session has drained.
        let images = unsafe { &*storage.cast::<Pixels>() };
        let mut slots = images.lock().unwrap_or_else(|p| p.into_inner());
        if slots.len() >= MAX_FRAMES {
            return 0;
        }
        slots.push(Some(frame));
        slots.len() as u32
    })
}

unsafe extern "C" fn publish(context: *mut c_void, slot: u32, millis: u64) -> u32 {
    callback(|| {
        // SAFETY: same exclusive worker borrow as read. Drop the store lock
        // before invoking the potentially blocking, cancellable mailbox.
        let src = unsafe { &mut *context.cast::<Source<'_, '_>>() };
        let image = src
            .images
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(slot.wrapping_sub(1) as usize)
            .and_then(Option::take);
        let Some(image) = image else { return 0 };
        u32::from((src.emit)(Update::Frame(image, Duration::from_millis(millis))).is_some())
    })
}

impl Playback {
    pub(super) fn stream(&self, path: &Path, policy: bool, emit: &mut Sink<'_>) -> Option<()> {
        let file = std::fs::File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let reader = mp4::Mp4Reader::read_header(std::io::BufReader::new(file), size).ok()?;
        let track = reader
            .tracks()
            .values()
            .find(|track| track.track_type().ok() == Some(mp4::TrackType::Video))?;
        let avcc = &track.trak.mdia.minf.stbl.stsd.avc1.as_ref()?.avcc;
        let info = [
            u64::from(track.width()),
            u64::from(track.height()),
            u64::from(track.sample_count()),
            u64::from(track.timescale()),
            u64::from((avcc.length_size_minus_one & 3) + 1),
            u64::from(policy),
        ];
        let sps = track.sequence_parameter_set().ok()?.to_vec();
        let pps = track.picture_parameter_set().ok()?.to_vec();
        let images = Pixels::default();
        let mut source = Source {
            track: track.track_id(),
            reader,
            current: None,
            images: &images,
            emit,
        };
        let input = Clip {
            track: info,
            sps: sps.as_ptr(),
            sps_size: sps.len(),
            pps: pps.as_ptr(),
            pps_size: pps.len(),
            source: std::ptr::from_mut(&mut source).cast(),
            pixels: std::ptr::from_ref(&images).cast(),
            read,
            capture,
            publish,
        };
        // SAFETY: all borrows last through this synchronous call. The adapter
        // waits for callbacks and invalidates the session before returning.
        (unsafe { (self.stream)(&input) } == 1).then_some(())
    }

    pub(super) fn retire(
        &self,
        entries: &mut HashMap<PathBuf, Playing>,
        now: Instant,
        budget: usize,
    ) -> (usize, Option<Duration>) {
        // Use the stack in the ordinary case. Keep path references paired
        // with their original row, including for equal last-drawn times.
        let n = entries.len();
        let mut local = [0u64; 48];
        let mut local_keys = [Path::new(""); 16];
        let mut rows;
        let mut keys;
        let (table, paths) = if n <= 16 {
            (&mut local[..3 * n], &mut local_keys[..n])
        } else {
            rows = vec![0; 3 * n];
            keys = vec![Path::new(""); n];
            (rows.as_mut_slice(), keys.as_mut_slice())
        };
        for (i, (path, playing)) in entries.iter().enumerate() {
            let age = now.saturating_duration_since(playing.last_drawn);
            paths[i] = path;
            table[i * 3] = u64::try_from(age.as_nanos()).unwrap_or(u64::MAX);
            table[i * 3 + 1] = playing.bytes as u64;
            table[i * 3 + 2] = u64::from(playing.complete);
        }
        let mut wait = u64::MAX;
        let resident = (self.cache)(table.as_mut_ptr(), table.len(), budget as u64, &mut wait, 1);
        let expired: Vec<_> = paths
            .iter()
            .enumerate()
            .filter(|(i, _)| table[3 * i + 2] == 0)
            .map(|(_, path)| path.to_path_buf())
            .collect();
        // Dropping an expired entry disconnects a blocked decoder.
        for path in expired {
            entries.remove(&path);
        }
        (
            resident as usize,
            (wait != u64::MAX).then(|| Duration::from_nanos(wait)),
        )
    }
}
