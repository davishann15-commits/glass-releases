//! Best-effort A/B repeat using only the already supported remote seek operation.
//! A pending command has a bounded lifetime and is scoped to a single playback occurrence.
use super::{ConnectState, RemotePlayerView};
use rustify_player::{AbRepeat, AbRepeatAction, MIN_AB_GAP_MS};
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc};
use std::time::{Duration, Instant};

pub(super) const SEEK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AbKey {
    pub device: String,
    uri: String,
    uid: String,
    playback: String,
    session: String,
    context: String,
    index: u32,
    duration_ms: u64,
}

impl AbKey {
    pub(crate) fn current(state: &ConnectState, device: &str) -> Option<Self> {
        let cluster = state.cluster.as_ref()?;
        let p = &cluster.player;
        let d = cluster.active()?;
        let supported_track = ["spotify:track:", "spotify:episode:", "spotify:local:"]
            .iter().any(|prefix| p.track.uri.starts_with(*prefix));
        if !state.connected || !state.enabled || device.is_empty()
            || cluster.active_device_id != device || d.id != device || d.is_self
            || d.is_offline || !d.can_be_controlled || p.restrictions.remote_control || p.restrictions.seek
            || !supported_track || !(p.is_playing || p.is_paused || p.is_buffering)
            || p.duration_ms < MIN_AB_GAP_MS as i64
            // If the occurrence cannot be identified, do not risk seeking a different track.
            || (p.playback_id.is_empty() && (p.track.uid.is_empty() || p.session_id.is_empty()))
        {
            return None;
        }
        Some(Self {
            device: device.into(),
            uri: p.track.uri.clone(),
            uid: p.track.uid.clone(),
            playback: p.playback_id.clone(),
            session: p.session_id.clone(),
            context: p.context_uri.clone(),
            index: p.index_track,
            duration_ms: p.duration_ms as u64,
        })
    }
}

/// Cancellation flag is checked before dispatch. Already-sent seeks cannot be recalled.
pub(crate) struct SeekReceipt {
    pub(super) completion: mpsc::Receiver<Option<u64>>,
    pub(super) valid: Arc<AtomicBool>,
}

impl Drop for SeekReceipt {
    fn drop(&mut self) {
        self.valid.store(false, Ordering::Release);
    }
}

struct Pending {
    receipt: SeekReceipt,
    at: Instant,
    acknowledged: Option<u64>,
    target: u64,
}

#[derive(Default)]
pub(crate) struct RemoteAbRepeat {
    key: Option<AbKey>,
    markers: AbRepeat,
    pending: Option<Pending>,
}

impl RemoteAbRepeat {
    pub(crate) fn markers(&self) -> AbRepeat { self.markers }

    /// Markers never survive a device/track occurrence or capability change.
    pub(crate) fn clear(&mut self) {
        self.markers.clear();
        self.pending = None;
    }

    fn align(&mut self, key: Option<AbKey>) {
        if self.key != key {
            self.clear();
            self.key = key;
        }
    }

    pub(crate) fn action(
        &mut self, key: Option<AbKey>, action: AbRepeatAction, p: &RemotePlayerView, now_ms: u64,
    ) -> Option<(AbKey, u64)> {
        self.align(key);
        if action == AbRepeatAction::Clear {
            self.clear();
            return None;
        }
        if self.pending.is_some() || p.is_buffering {
            return None;
        }
        let key = self.key.clone()?;
        if self.markers.apply(action, p.position_at(now_ms), key.duration_ms) {
            return self.markers.bounds().map(|(start, _)| (key, start));
        }
        None
    }

    pub(crate) fn seek(&mut self, key: Option<AbKey>, target_ms: u64) -> Option<(AbKey, u64)> {
        self.align(key);
        if self.pending.is_some() {
            return None;
        }
        let key = self.key.clone()?;
        let target = self.markers.seek_target(target_ms.min(key.duration_ms));
        Some((key, target))
    }

    pub(crate) fn requested(&mut self, receipt: SeekReceipt, at: Instant, target: u64) {
        self.pending = Some(Pending { receipt, at, acknowledged: None, target });
    }

    /// At most one automatic seek is in flight. A rejected/expired seek disarms the
    /// loop rather than repeating requests or controlling a new playback occurrence.
    pub(crate) fn tick(
        &mut self, state: &ConnectState, device: Option<&str>, now_ms: u64, now: Instant,
    ) -> Option<(AbKey, u64)> {
        self.align(device.and_then(|id| AbKey::current(state, id)));
        let key = self.key.clone()?;
        let p = &state.cluster.as_ref()?.player;
        if let Some(pending) = self.pending.as_mut() {
            if now.saturating_duration_since(pending.at) >= SEEK_TIMEOUT {
                self.clear();
                return None;
            }
            if pending.acknowledged.is_none() {
                match pending.receipt.completion.try_recv() {
                    Ok(Some(revision)) => pending.acknowledged = Some(revision),
                    Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                        self.clear();
                        return None;
                    }
                    Err(mpsc::TryRecvError::Empty) => return None,
                }
            }
            if !pending.acknowledged.is_some_and(|revision| state.revision >= revision) {
                return None;
            }
            // If a stale/contradictory snapshot has replaced the optimistic seek
            // position, stop the loop instead of repeatedly sending commands.
            let target = pending.target;
            let pos = p.position_at(now_ms);
            let elapsed = now.saturating_duration_since(pending.at).as_millis() as u64;
            if pos.abs_diff(target) > elapsed.saturating_add(300) {
                self.clear();
            } else {
                self.pending = None;
            }
            // Wait for another tick after acknowledgement; no back-to-back seeks.
            return None;
        }
        if p.is_buffering {
            return None;
        }
        self.markers.loop_target(p.position_at(now_ms), key.duration_ms, p.is_active_playing(), false)
            .map(|target| (key, target))
    }
}

