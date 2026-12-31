//! Desktop worker services. A window supplies a wake callback while attached.
//! Detached events continue to reach the background AppKit pump.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Synchronous worker interface. It can be installed and tested without the
/// renderer, an egui context, or any account or profile. The planner sees
/// operation numbers, elapsed times and schema facts. SQLite's owning
/// thread retains all row data.
#[repr(C)]
pub struct Engine {
    pub history_query: extern "C" fn(u32, u32, u64, u64, *mut u8, usize) -> u64,
    pub history_terms:
        extern "C" fn(*const u8, usize, *const u8, usize, *mut u8, usize, *mut u64, usize) -> u64,
    pub wake_delay: extern "C" fn(u32, u64) -> u64,
    pub store: extern "C" fn(u32, u32, u32, *mut u8, usize) -> u64,
}

static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();
pub fn install(engine: Engine) -> bool {
    ENGINE.set(engine).is_ok()
}
#[cfg(all(blood_text, not(test)))]
pub(crate) fn current() -> Option<&'static Engine> {
    ENGINE.get()
}

/// Shortest gap between frames drawn for worker events. Repaints are not
/// vsync-limited, so a burst of events (a reconnect catch-up, a history
/// chunk) would otherwise draw back-to-back frames.
#[cfg(any(not(blood_text), feature = "demo", test))]
pub(super) const EVENT_BATCH: std::time::Duration = std::time::Duration::from_millis(33);

/// When the frame for a worker event should run: at once after a quiet
/// spell, otherwise one [`EVENT_BATCH`] after the previous event frame.
/// Returns the delay from `now` and the time of that frame, which may still
/// lie ahead when a burst has already scheduled it.
#[cfg(any(not(blood_text), feature = "demo", test))]
pub(crate) fn original_frame(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
) -> (std::time::Duration, std::time::Instant) {
    match last {
        // A frame is already scheduled; ask again in case another repaint
        // superseded that request.
        Some(last) if last > now => (last - now, last),
        Some(last) if now - last < EVENT_BATCH => {
            let due = last + EVENT_BATCH;
            (due - now, due)
        }
        _ => (std::time::Duration::ZERO, now),
    }
}

#[cfg(any(not(blood_text), test))]
pub(crate) use original_frame as event_frame;

#[cfg(all(blood_text, not(test)))]
pub(crate) fn event_frame(last: Option<Instant>, now: Instant) -> (Duration, Instant) {
    let (phase, span) = match last {
        None => (0, Duration::ZERO),
        Some(at) if at > now => (2, at - now),
        Some(at) => (1, now - at),
    };
    let ns = span.as_nanos().min(u64::MAX as u128) as u64;
    let delay = Duration::from_nanos((current().expect("desktop worker installed").wake_delay)(
        phase, ns,
    ));
    let frame = (delay, now + delay);
    #[cfg(feature = "demo")]
    assert_eq!(frame, original_frame(last, now));
    frame
}

/// Holding the slot across a wake preserves the detach barrier. The callback
/// must only schedule work. The worker never holds the renderer or a context.
struct Listener {
    request: Box<dyn Fn(Option<Duration>) + Send + Sync>,
    frame: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct Waker(Arc<Mutex<Option<Listener>>>);

impl Waker {
    /// Attach a host scheduler and reset the frame deadline. `None` requests
    /// an immediate wake. The callback runs under the listener lock, so it
    /// must only schedule work and must not call back into this waker.
    pub fn listen(&self, request: impl Fn(Option<Duration>) + Send + Sync + 'static) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(Listener {
            request: Box::new(request),
            frame: None,
        })
    }
    pub fn detach(&self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
    pub fn wake(&self) {
        if let Some(listener) = self.0.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            (listener.request)(None)
        } else {
            crate::background::wake()
        }
    }
    pub fn wake_batched(&self) {
        if let Some(listener) = self.0.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            let (delay, frame) = event_frame(listener.frame, Instant::now());
            listener.frame = Some(frame);
            (listener.request)(Some(delay));
        } else {
            crate::background::wake()
        }
    }
    pub fn wake_after(&self, delay: Duration) {
        if let Some(listener) = self.0.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            (listener.request)(Some(delay))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_replacement_resets_the_clock_and_detachment_stops_timers() {
        let waker = Waker::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        for window in 0..2 {
            let sink = seen.clone();
            waker.listen(move |delay| sink.lock().unwrap().push((window, delay)));
            let worker = waker.clone();
            std::thread::spawn(move || {
                worker.wake_batched();
                worker.wake_after(Duration::from_millis(20));
                worker.wake();
            })
            .join()
            .unwrap();
            waker.detach();
            waker.wake_after(Duration::ZERO);
        }
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                (0, Some(Duration::ZERO)),
                (0, Some(Duration::from_millis(20))),
                (0, None),
                (1, Some(Duration::ZERO)),
                (1, Some(Duration::from_millis(20))),
                (1, None)
            ]
        );
    }
}
