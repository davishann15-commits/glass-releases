//! Track downloads that run next to the player thread.
//!
//! Everything goes through one runtime and one HTTP client, so a track reuses
//! the connections of the previous one, and a track that is already being
//! prefetched is picked up where it is instead of being downloaded twice.

use rustify_audio::GrowingAudio;
use rustify_core::{ApiClient, AudioCache, SpClient, SpotifyError};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

/// What a finished wait gives the player: audio to stream now, or the name of
/// a cache entry that is already on disk.
pub(crate) enum Loaded {
    Stream(u32, Arc<GrowingAudio>),
    Cached(String),
}

enum Progress {
    Waiting,
    Ready(u32, Arc<GrowingAudio>),
    Cached(String),
    Failed(Option<SpotifyError>),
}

pub(crate) struct Load {
    pub(crate) uri: String,
    progress: Mutex<Progress>,
    changed: Condvar,
    urgent: Notify,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Load {
    fn new(uri: &str) -> Self {
        Self {
            uri: uri.to_string(),
            progress: Mutex::new(Progress::Waiting),
            changed: Condvar::new(),
            urgent: Notify::new(),
            task: Mutex::new(None),
        }
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, next: Progress) {
        *self.progress() = next;
        self.changed.notify_all();
    }

    /// Waits up to `wait` for audio that can start playing.
    pub(crate) fn wait(&self, wait: Duration) -> Option<Result<Loaded, SpotifyError>> {
        let (mut progress, _) = self
            .changed
            .wait_timeout_while(self.progress(), wait, |p| matches!(p, Progress::Waiting))
            .unwrap_or_else(|e| e.into_inner());
        let (format, audio) = match &mut *progress {
            Progress::Waiting => return None,
            Progress::Failed(e) => {
                return Some(Err(e.take().unwrap_or_else(|| {
                    SpotifyError::Io(std::io::Error::other("download cancelled"))
                })))
            }
            Progress::Cached(uri) => return Some(Ok(Loaded::Cached(uri.clone()))),
            Progress::Ready(format, audio) => (*format, audio.clone()),
        };
        drop(progress);
        if !audio.wait_ready(wait) {
            return None;
        }
        Some(match audio.error() {
            Some(e) => Err(SpotifyError::Io(std::io::Error::other(e))),
            None => Ok(Loaded::Stream(format, audio)),
        })
    }

    /// Why a download that was already playing broke off.
    pub(crate) fn interrupted(&self) -> Option<String> {
        match &*self.progress() {
            Progress::Ready(_, audio) => audio.error(),
            _ => None,
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        match &*self.progress() {
            Progress::Waiting => false,
            Progress::Ready(_, audio) => !audio.is_running(),
            Progress::Cached(_) => true,
            Progress::Failed(_) => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn ready(&self, format: u32, audio: Arc<GrowingAudio>) {
        self.set(Progress::Ready(format, audio));
    }
}

type Loads = Arc<Mutex<HashMap<String, Arc<Load>>>>;

fn lock(loads: &Loads) -> MutexGuard<'_, HashMap<String, Arc<Load>>> {
    loads.lock().unwrap_or_else(|e| e.into_inner())
}

fn forget(loads: &Loads, load: &Arc<Load>) {
    let mut loads = lock(loads);
    if loads.get(&load.uri).is_some_and(|l| Arc::ptr_eq(l, load)) {
        loads.remove(&load.uri);
    }
}

pub(crate) struct Loader {
    rt: tokio::runtime::Runtime,
    pub(crate) api: ApiClient,
    pub(crate) sp: SpClient,
    cache: AudioCache,
    loads: Loads,
    background: Arc<Semaphore>,
}

impl Loader {
    pub(crate) fn new(api: ApiClient, cache: AudioCache) -> std::io::Result<Self> {
        Ok(Self {
            rt: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?,
            sp: SpClient::new(api.clone()),
            api,
            cache,
            loads: Default::default(),
            background: Arc::new(Semaphore::new(1)),
        })
    }

    /// Runs `task` next to the downloads.
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.rt.spawn(task);
    }

    /// Joins the running download of `uri` or starts one. Prefetches take turns
    /// so they do not slow down the track the user is waiting for; an urgent
    /// request starts at once, also when it was queued as a prefetch before.
    pub(crate) fn open(&self, uri: &str, urgent: bool) -> Arc<Load> {
        let sp = self.sp.clone();
        let cache = self.cache.clone();
        self.open_with(uri, urgent, move |load| async move {
            let cache_uri = load.uri.clone();
            if cache.open(&cache_uri).is_some() {
                load.set(Progress::Cached(cache_uri));
                return Ok(());
            }
            // Relinked tracks keep the requested URI as the cache key, so a
            // prefetch and playback of the same track share one download.
            // The relink lookup and the audio files are asked for together;
            // for a track that needs no relink the files are used as they are.
            let files = sp.audio_files_for_track(&cache_uri);
            let resolved = crate::resolve_track_uri(&sp, &cache_uri);
            let (resolved, files) = tokio::join!(resolved, files);
            if cache.open(&cache_uri).is_some() {
                load.set(Progress::Cached(cache_uri));
                return Ok(());
            }
            let files = if resolved == cache_uri { Some(files) } else { None };
            let ready = {
                let load = load.clone();
                move |format, audio| load.set(Progress::Ready(format, audio))
            };
            sp.stream_audio_under_with(&resolved, &cache_uri, Some(&cache), ready, files)
                .await
                .map(|_| ())
        })
    }

    fn open_with<F>(
        &self,
        uri: &str,
        urgent: bool,
        fetch: impl FnOnce(Arc<Load>) -> F + Send + 'static,
    ) -> Arc<Load>
    where
        F: Future<Output = Result<(), SpotifyError>> + Send + 'static,
    {
        let mut loads = lock(&self.loads);
        if let Some(load) = loads.get(uri) {
            if urgent {
                load.urgent.notify_one();
            }
            return load.clone();
        }
        let load = Arc::new(Load::new(uri));
        loads.insert(uri.to_string(), load.clone());
        let (this, all, background) = (load.clone(), self.loads.clone(), self.background.clone());
        let task = self.rt.spawn(async move {
            let mut _turn = None;
            if !urgent {
                tokio::select! {
                    turn = background.acquire_owned() => _turn = turn.ok(),
                    _ = this.urgent.notified() => {}
                }
            }
            let res = fetch(this.clone()).await;
            // The finished file is found in the cache from now on.
            forget(&all, &this);
            let error = res.err();
            // After playback started the audio itself carries the error.
            if matches!(&*this.progress(), Progress::Waiting) {
                this.set(Progress::Failed(error));
            }
        });
        *load.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(task.abort_handle());
        load
    }

    /// True while a track is still being fetched into the cache.
    pub(crate) fn loading(&self, uri: &str) -> bool {
        lock(&self.loads).contains_key(uri)
    }

    /// Stops a download nobody is waiting for any more.
    pub(crate) fn cancel(&self, load: &Arc<Load>) {
        if load.is_done() {
            return;
        }
        forget(&self.loads, load);
        if let Some(task) = load.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            task.abort();
        }
        if matches!(&*load.progress(), Progress::Waiting) {
            load.set(Progress::Failed(None));
        }
    }

    /// Stops everything, including prefetches, so the next request is fetched
    /// for the quality that is selected now.
    pub(crate) fn cancel_all(&self) {
        let loads: Vec<Arc<Load>> = lock(&self.loads).values().cloned().collect();
        for load in loads {
            self.cancel(&load);
        }
    }
}

#[cfg(test)]
impl Loader {
    /// A download that never delivers anything.
    pub(crate) fn stalled(&self, uri: &str) -> Arc<Load> {
        self.open_with(uri, true, |_| std::future::pending())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(20);

    fn loader() -> Loader {
        let dir = std::env::temp_dir().join("rustify-loader-test-unused");
        Loader::new(ApiClient::new("test"), AudioCache::new(dir, 1)).unwrap()
    }

    fn play(load: &Load) -> Arc<GrowingAudio> {
        let audio = GrowingAudio::in_memory();
        audio
            .push(&vec![0; rustify_audio::growing::START_BYTES as usize])
            .unwrap();
        load.set(Progress::Ready(2, audio.clone()));
        audio
    }

    #[test]
    fn playing_a_prefetched_track_joins_the_same_download() {
        let loader = loader();
        let runs = Arc::new(AtomicUsize::new(0));
        let start = |urgent| {
            let runs = runs.clone();
            loader.open_with("a", urgent, move |load| async move {
                runs.fetch_add(1, Ordering::SeqCst);
                let _audio = play(&load);
                std::future::pending().await
            })
        };
        let first = start(false);
        let second = start(true);
        assert!(Arc::ptr_eq(&first, &second));
        // Playable although the download never ends.
        let Some(Ok(Loaded::Stream(format, audio))) = second.wait(LONG) else {
            panic!("prefetched track should be playable");
        };
        assert!(format == 2 && audio.is_running() && !second.is_done());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_urgent_request_overtakes_the_prefetch_queue() {
        let loader = loader();
        let busy = loader.open_with("busy", false, |load| async move {
            play(&load);
            std::future::pending().await
        });
        busy.wait(LONG).unwrap().unwrap();
        let next = |urgent| {
            loader.open_with("next", urgent, |load| async move {
                play(&load);
                Ok(())
            })
        };
        let queued = next(false);
        assert!(queued.wait(Duration::from_millis(50)).is_none());
        next(true);
        assert!(queued.wait(LONG).unwrap().is_ok());
    }

    #[test]
    fn cancelling_wakes_waiters_and_allows_a_new_attempt() {
        let loader = loader();
        let load = loader.open_with("a", true, |_| std::future::pending());
        assert!(load.wait(Duration::from_millis(10)).is_none());
        let waiting = {
            let load = load.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                (load.wait(LONG).unwrap().is_err(), start.elapsed())
            })
        };
        loader.cancel(&load);
        let (failed, took) = waiting.join().unwrap();
        assert!(failed && took < LONG / 2);
        let again = loader.open_with("a", true, |load| async move {
            play(&load);
            Ok(())
        });
        assert!(!Arc::ptr_eq(&load, &again));
        assert!(again.wait(LONG).unwrap().is_ok());
    }

    #[test]
    fn loading_tracks_a_request_until_it_is_cancelled() {
        let loader = loader();
        assert!(!loader.loading("a"));
        let load = loader.open_with("a", true, |load| async move {
            play(&load);
            std::future::pending().await
        });
        assert!(loader.loading("a"));
        assert!(load.wait(LONG).unwrap().is_ok());
        loader.cancel(&load);
        assert!(!loader.loading("a"));
    }

    #[test]
    fn a_failed_request_reports_its_error() {
        let loader = loader();
        let load = loader.open_with("a", true, |_| async {
            Err(SpotifyError::Status {
                status: 403,
                body: String::new(),
            })
        });
        assert!(crate::license_restricted(
            &load.wait(LONG).unwrap().err().unwrap()
        ));
        assert!(load.is_done());
    }
}
