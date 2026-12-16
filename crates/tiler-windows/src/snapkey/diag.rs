#![forbid(unsafe_code)]
use super::chords::is_modifier_vk;
use super::*;

/// Where one callback event came from, for the trace-only callback summary.
/// `Physical` is a non-injected event; `InjectedFiltered` passed through
/// untouched by the product injection filter (including the untagged own
/// E8 reentry). Injected events are never accepted as physical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackSource {
    Physical,
    InjectedFiltered,
}

impl CallbackSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Physical => "physical",
            Self::InjectedFiltered => "injected-filtered",
        }
    }
}

/// Why the callback produced its verdict, for the trace-only summary.
/// `ModifierGuard` is the preheld Ctrl/Alt pass-through; `WinUpPass` is a
/// Win-up (always passes, mask handled separately); `Unclassified` never
/// touched the queue (extra modifiers, Win+L gate, non-catalog, or gate-off
/// fresh chords); `Consumed`/`Passed` mirror `classify_and_queue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackReason {
    InjectedFiltered,
    ModifierGuard,
    Unclassified,
    Consumed,
    Passed,
    WinUpPass,
    /// Recorder lane relayed a fresh chord for the armed lease
    /// (key values never enter the summary; only the closed Win-held
    /// vocabulary records, exactly like a consumed catalog chord).
    RecordRelayed,
    /// Recorder lane swallowed a paired repeat/up of a relayed hold.
    RecordSwallowed,
    /// Recorder lane refused the secure-attention family (Ctrl+Alt):
    /// fail-open, passed natively.
    RecordSecureGate,
    /// Recorder lane refused the unshifted Win+L lock chord: passed
    /// natively for the OS lock gate.
    RecordLockChord,
    /// Recorder lane captured a fresh chord while capture applied but
    /// the single outstanding slot was already occupied: the chord is
    /// suppressed (no relay, no tiling dispatch, pair swallowed) and
    /// manual entry is the fallback.
    RecordSuppressedOccupied,
}

impl CallbackReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InjectedFiltered => "injected-filtered",
            Self::ModifierGuard => "modifier-guard",
            Self::Unclassified => "unclassified",
            Self::Consumed => "consumed",
            Self::Passed => "passed",
            Self::WinUpPass => "win-up-pass",
            Self::RecordRelayed => "record-relayed",
            Self::RecordSwallowed => "record-swallowed",
            Self::RecordSecureGate => "record-secure-gate",
            Self::RecordLockChord => "record-lock-chord",
            Self::RecordSuppressedOccupied => "record-suppressed-occupied",
        }
    }
}

/// Trace-only callback summary for one hook event. `vk`/`scan` are recorded
/// ONLY for the closed vocabulary below (never typed content, HWNDs, PIDs,
/// tokens, or titles): Win keys, the Shift/Ctrl/Alt families, the unassigned
/// E8 mask, and catalog chord keys with Win held or armed.
/// `duration_us` is the local callback elapsed before passing onward
/// (classification/reserve only, excluding any mask `SendInput` plus the
/// downstream hook chain, whose latency is not ours: mask send latency is
/// reported separately via the hook mask-send aggregate, and time spent in
/// hooks below ours is never observable here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallbackDiag {
    pub vk: u32,
    pub scan: u32,
    pub is_up: bool,
    pub source: CallbackSource,
    pub reason: CallbackReason,
    pub win_before: bool,
    pub win_after: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// The preheld Ctrl/Alt guard fired for this fresh chord down.
    pub guard_disagree: bool,
    /// A catalog chord observed without tracked Win (preheld Win before
    /// install, or a bare repeat after Win-up on an armed hold).
    pub win_untracked: bool,
    /// `classify_and_queue` returned `Some(true)`.
    pub consumed: bool,
    /// Local callback microseconds before passing onward.
    pub duration_us: u32,
}

/// Bound on trace-only callback summaries per hook lifetime.
pub const CALLBACK_DIAG_CAP: usize = 128;

/// Bounded FIFO for trace-only callback summaries. Past capacity the oldest
/// record is evicted and the loss is counted; privacy-denied chord candidates
/// bump `filtered` without recording any key identity. The owner drains this
/// trace-only (never production logs without `--trace`).
#[derive(Debug, Default)]
pub struct CallbackDiagBuf {
    inner: std::collections::VecDeque<CallbackDiag>,
    pub dropped: u32,
    pub filtered: u32,
}

impl CallbackDiagBuf {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: std::collections::VecDeque::with_capacity(CALLBACK_DIAG_CAP),
            dropped: 0,
            filtered: 0,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn push(&mut self, diag: CallbackDiag) {
        if self.inner.len() >= CALLBACK_DIAG_CAP {
            self.inner.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.inner.push_back(diag);
    }

    /// Privacy skip: a chord candidate denied by [`callback_diag_allows`]
    /// (catalog key without Win/armed). No key identity is recorded.
    pub fn note_filtered(&mut self) {
        self.filtered = self.filtered.saturating_add(1);
    }

    pub fn drain(&mut self) -> Vec<CallbackDiag> {
        self.inner.drain(..).collect()
    }
}

/// Upper edge of the keyless duration histogram, microseconds. Durations
/// above this share the overflow bucket; the exact maximum still records
/// separately (see [`CallbackDurationAgg::summary`]).
pub const CALLBACK_DURATION_HISTOGRAM_MAX_US: u32 = 1024;

/// Fine 1µs resolution only up to the G3 p99 gate edge, so the
/// nearest-rank p99 stays exact wherever the gate can pass. Above it,
/// coarse bands (edges below) bound the summary walk to ~65 buckets —
/// a per-pump-turn publish must not scan 1025 entries and distort the
/// very load it measures.
const CALLBACK_DURATION_FINE_MAX_US: u32 = 50;

/// Coarse internal band upper edges (µs) above the fine range, ending
/// at [`CALLBACK_DURATION_HISTOGRAM_MAX_US`]; one overflow bucket
/// follows. The 50µs and 500µs G3 gate boundaries are bucket edges.
const CALLBACK_DURATION_COARSE_EDGES_US: [u32; 13] = [
    64, 80, 100, 128, 160, 200, 256, 320, 400, 500, 640, 800, 1024,
];

const CALLBACK_DURATION_BUCKETS: usize =
    CALLBACK_DURATION_FINE_MAX_US as usize + 1 + CALLBACK_DURATION_COARSE_EDGES_US.len() + 1;

/// Published cumulative band edges (µs): `bands[i]` counts sampled
/// durations `<= edges[i]`. Every edge is an internal bucket boundary,
/// so published counts are exact cumulative sums of internal buckets.
/// Includes both G3 gate boundaries (50 and 500).
pub const CALLBACK_DURATION_BAND_EDGES_US: [u32; 14] = [
    5, 10, 20, 35, 50, 64, 100, 128, 200, 256, 400, 500, 800, 1024,
];

/// Number of published cumulative bands (see
/// [`CALLBACK_DURATION_BAND_EDGES_US`]).
pub const CALLBACK_DURATION_PUBLISHED_BAND_COUNT: usize = CALLBACK_DURATION_BAND_EDGES_US.len();

fn callback_duration_bucket_index(duration_us: u32) -> usize {
    if duration_us <= CALLBACK_DURATION_FINE_MAX_US {
        return duration_us as usize;
    }
    match CALLBACK_DURATION_COARSE_EDGES_US
        .iter()
        .position(|edge| duration_us <= *edge)
    {
        Some(pos) => CALLBACK_DURATION_FINE_MAX_US as usize + 1 + pos,
        None => CALLBACK_DURATION_BUCKETS - 1,
    }
}

/// Upper edge of one internal bucket; `u32::MAX` for the overflow
/// bucket, which has no finite edge.
fn callback_duration_bucket_upper(idx: usize) -> u32 {
    if (idx as u32) <= CALLBACK_DURATION_FINE_MAX_US {
        idx as u32
    } else if idx < CALLBACK_DURATION_BUCKETS - 1 {
        CALLBACK_DURATION_COARSE_EDGES_US[idx - (CALLBACK_DURATION_FINE_MAX_US as usize + 1)]
    } else {
        u32::MAX
    }
}

/// Keyless trace-only aggregate of callback-return durations. Records NO
/// key identity of any kind: no VKs, scan codes, sources, or verdicts —
/// only durations, so ordinary typed keys (naked WASD/Space) are covered
/// exactly like every other `WH_KEYBOARD_LL` invocation (including
/// non-`HC_ACTION` early forwarding and passthrough) while trace
/// collection is enabled, without ever entering the privacy-gated
/// [`CallbackDiagBuf`] entries above.
///
/// What a recorded duration measures is defined by the caller; the
/// production caller is the ffi trampoline, which supplies ceiling
/// microseconds from trampoline entry through `CallNextHookEx` to
/// return. That includes the downstream hook-chain segment below ours
/// (and any mask `SendInput` the policy performs) — honest total
/// callback-return latency, not solely our classifier's work. The
/// downstream contribution cannot be separated here; the policy's
/// per-entry `duration_us` remains the local-only attribution.
///
/// Fixed-size buckets: exact 1µs to 50µs, coarse bands to
/// [`CALLBACK_DURATION_HISTOGRAM_MAX_US`], then one overflow bucket
/// (65 total). Updates are checked increments in place: no allocation,
/// no logging, no waiting, safe to call per event. The aggregate is
/// cumulative for the hook-state lifetime (drains never reset it), so
/// the latest published summary supersedes earlier ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallbackDurationAgg {
    count: u64,
    max_us: u32,
    /// Events not fully recorded because a counter saturated. Zero in
    /// any reachable run; nonzero stays visible as drop evidence instead
    /// of silently vanishing.
    saturated: u32,
    buckets: [u64; CALLBACK_DURATION_BUCKETS],
}

impl CallbackDurationAgg {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            count: 0,
            max_us: 0,
            saturated: 0,
            buckets: [0; CALLBACK_DURATION_BUCKETS],
        }
    }

    /// Record one local duration. Saturation increments are the only
    /// failure mode and are counted in `saturated`, never panicked.
    pub fn record(&mut self, duration_us: u32) {
        match self.count.checked_add(1) {
            Some(count) => self.count = count,
            None => {
                self.saturated = self.saturated.saturating_add(1);
                return;
            }
        }
        self.max_us = self.max_us.max(duration_us);
        let idx = callback_duration_bucket_index(duration_us);
        match self.buckets[idx].checked_add(1) {
            Some(bucket) => self.buckets[idx] = bucket,
            None => {
                self.saturated = self.saturated.saturating_add(1);
            }
        }
    }

    /// Cumulative summary: total count, exact maximum, saturation drops,
    /// published cumulative band counts (see
    /// [`CALLBACK_DURATION_BAND_EDGES_US`]), and the p99 nearest-rank
    /// order statistic at `ceil(0.99 * count)` (1-based, the same
    /// definition as the broker burst report). Exact at 1µs resolution
    /// in the fine range (<= 50µs, the G3 gate region); above it,
    /// `p99_us` is the containing band's upper edge capped at the exact
    /// maximum — a conservative upper bound, never understated. When
    /// the rank lands in overflow, `p99_us` is `max_us` itself.
    /// `p99_us <= max_us` always. Zero count is all-zero. One pass
    /// over the 65 internal buckets (~79 steps with band edges).
    #[must_use]
    pub fn summary(&self) -> CallbackDurationSummary {
        if self.count == 0 {
            return CallbackDurationSummary::default();
        }
        // ceil(0.99 * count) 1-based == count - count / 100 for count >= 1.
        let rank = self.count - self.count / 100;
        let mut cumulative: u64 = 0;
        let mut p99_us = self.max_us;
        let mut p99_found = false;
        let mut bands = [0; CALLBACK_DURATION_PUBLISHED_BAND_COUNT];
        let mut band_pos = 0;
        for (idx, bucket) in self.buckets.iter().enumerate() {
            cumulative = cumulative.saturating_add(*bucket);
            let upper = callback_duration_bucket_upper(idx);
            if !p99_found && cumulative >= rank {
                p99_us = if upper == u32::MAX {
                    self.max_us
                } else {
                    upper.min(self.max_us)
                };
                p99_found = true;
            }
            while band_pos < CALLBACK_DURATION_BAND_EDGES_US.len()
                && CALLBACK_DURATION_BAND_EDGES_US[band_pos] == upper
            {
                bands[band_pos] = cumulative;
                band_pos += 1;
            }
        }
        CallbackDurationSummary {
            count: self.count,
            p99_us,
            max_us: self.max_us,
            saturated: self.saturated,
            bands,
        }
    }
}

impl Default for CallbackDurationAgg {
    fn default() -> Self {
        Self::new()
    }
}

/// Point-in-time keyless callback-duration summary (see
/// [`CallbackDurationAgg::summary`]). Plain counts only: no key identity
/// can appear here by construction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallbackDurationSummary {
    pub count: u64,
    pub p99_us: u32,
    pub max_us: u32,
    pub saturated: u32,
    /// Cumulative published band counts in
    /// [`CALLBACK_DURATION_BAND_EDGES_US`] order (`<=` edge each).
    pub bands: [u64; CALLBACK_DURATION_PUBLISHED_BAND_COUNT],
}

/// True for Win keys plus the Shift/Ctrl/Alt families: the closed modifier
/// vocabulary the trace-only callback buffer may record. Everything else
/// (catalog keys, E8 mask, ordinary keys) is never recorded there.
#[must_use]
pub fn is_win_or_modifier_vk(vk: u32) -> bool {
    is_win_vk(vk) || is_modifier_vk(vk)
}

/// True for VKs the trace-only callback buffer may ever record: Win keys plus
/// the Shift/Ctrl/Alt families (closed modifier vocabulary, no content), the
/// unassigned E8 mask, and catalog chord keys. Ordinary keys are never
/// candidates: they skip the buffer entirely without a borrow.
#[must_use]
pub fn is_callback_diag_candidate(vk: u32) -> bool {
    is_win_or_modifier_vk(vk) || vk == VK_MASK || is_chord_vk(vk)
}

/// Privacy gate for a candidate VK: modifiers/Win/E8 are always safe closed
/// vocabulary; catalog chord keys only with Win held or an armed hold
/// (repeat/up riding the down verdict). Typed letters without Win are
/// never recorded: letter catalog keys without any of these conditions
/// return false, and ordinary keys never reach here.
#[must_use]
pub fn callback_diag_allows(vk: u32, win_before: bool, key_armed: bool) -> bool {
    if is_win_or_modifier_vk(vk) || vk == VK_MASK {
        return true;
    }
    if is_chord_vk(vk) {
        return win_before || key_armed;
    }
    false
}

/// A catalog chord observed without tracked Win is relevant on either path
/// (preheld Win before install, or a bare repeat after Win-up on an armed
/// hold).
#[must_use]
pub fn callback_win_untracked(vk: u32, win_before: bool) -> bool {
    is_chord_vk(vk) && !win_before
}

/// Owner-log evidence for one trace-only callback summary. Closed key
/// vocabulary plus tracked state and local timing only: no HWNDs, PIDs,
/// tokens, titles, or any native identity.
#[must_use]
pub fn callback_diag_evidence(diag: &CallbackDiag) -> serde_json::Value {
    serde_json::json!({
        "vk": diag.vk,
        "scan": diag.scan,
        "edge": if diag.is_up { "up" } else { "down" },
        "source": diag.source.as_str(),
        "reason": diag.reason.as_str(),
        "win_before": diag.win_before,
        "win_after": diag.win_after,
        "shift": diag.shift,
        "ctrl": diag.ctrl,
        "alt": diag.alt,
        "guard_disagree": diag.guard_disagree,
        "win_untracked": diag.win_untracked,
        "consumed": diag.consumed,
        "duration_us": diag.duration_us,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(durations: &[u32]) -> CallbackDurationSummary {
        let mut agg = CallbackDurationAgg::new();
        for duration in durations {
            agg.record(*duration);
        }
        agg.summary()
    }

    #[test]
    fn callback_duration_empty_summary_is_zero() {
        assert_eq!(
            CallbackDurationAgg::new().summary(),
            CallbackDurationSummary::default()
        );
    }

    #[test]
    fn callback_duration_p99_is_nearest_rank_ceil() {
        // 99 samples at 10µs plus one at 600µs: rank ceil(0.99*100)=99
        // lands on the 10µs order statistic, max stays exact.
        let mut durations = vec![10; 99];
        durations.push(600);
        let summary = recorded(&durations);
        assert_eq!(summary.count, 100);
        assert_eq!(summary.p99_us, 10);
        assert_eq!(summary.max_us, 600);
        assert_eq!(summary.saturated, 0);
        // n=101: rank ceil(0.99*101)=100 (1-based) is the first 7µs
        // sample; a truncating index would wrongly report 5µs.
        let mut durations = vec![5; 99];
        durations.extend([7, 7]);
        let summary = recorded(&durations);
        assert_eq!(summary.count, 101);
        assert_eq!(summary.p99_us, 7);
        assert_eq!(summary.max_us, 7);
    }

    #[test]
    fn callback_duration_overflow_reports_max_as_conservative_p99() {
        // Every sample overflows the histogram edge: p99 is the exact
        // maximum (an upper bound), never the bucket edge understated.
        let summary = recorded(&[5000, 5000, 5000]);
        assert_eq!(summary.p99_us, 5000);
        assert_eq!(summary.max_us, 5000);
        // A lone overflow sample does not move p99 off the fine buckets.
        let mut durations = vec![3; 100];
        durations.push(5000);
        let summary = recorded(&durations);
        assert_eq!(summary.p99_us, 3);
        assert_eq!(summary.max_us, 5000);
        // The histogram edge itself stays exact on both sides (band
        // upper capped at the exact maximum).
        assert_eq!(recorded(&[1023]).p99_us, 1023);
        assert_eq!(recorded(&[1024]).p99_us, 1024);
        assert_eq!(recorded(&[2000]).p99_us, 2000);
    }

    #[test]
    fn callback_duration_coarse_p99_is_band_upper_above_gate() {
        // 99 samples at 90µs (coarse band (80,100]) plus one outlier:
        // rank 99 lands in that band, so p99 is its upper edge 100 —
        // a conservative upper bound, still capped by max.
        let mut durations = vec![90; 99];
        durations.push(5000);
        let summary = recorded(&durations);
        assert_eq!(summary.p99_us, 100);
        assert_eq!(summary.max_us, 5000);
        // With no outlier the cap makes it exact again.
        assert_eq!(recorded(&[90; 100]).p99_us, 90);
    }

    #[test]
    fn callback_duration_bands_are_cumulative_with_gate_edges() {
        // Edges: [5,10,20,35,50,64,100,128,200,256,400,500,800,1024]
        let summary = recorded(&[0, 5, 10, 50, 51, 64, 100, 500, 501, 1024, 1025, 5000]);
        assert_eq!(summary.count, 12);
        assert_eq!(summary.bands, [2, 3, 3, 3, 4, 6, 7, 7, 7, 7, 7, 8, 9, 10]);
        // Bands never exceed count and never decrease.
        assert!(summary.bands.windows(2).all(|w| w[0] <= w[1]));
        assert!(summary.bands.iter().all(|b| *b <= summary.count));
    }
}
