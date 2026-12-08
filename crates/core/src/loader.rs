//! Order in which the frames of a stack are downloaded.

/// Indices of `[0, len)` by distance to `current`: `current, +1, −1, +2, −2, …`.
/// `current` beyond the end is clamped to the last index.
pub fn fetch_order(current: usize, len: usize) -> impl Iterator<Item = usize> {
    let current = current.min(len.saturating_sub(1));
    (0..len)
        .flat_map(move |d| {
            let after = Some(current + d).filter(|&i| i < len);
            let before = (d > 0).then(|| current.checked_sub(d)).flatten();
            after.into_iter().chain(before)
        })
        .take(len)
}

/// Attempts per frame before it is given up (transient server errors).
pub const MAX_ATTEMPTS: u8 = 3;

/// Download state of one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    Missing,
    InFlight,
    /// Received, being decoded: no longer holds a request.
    Decoding,
    Loaded,
    Failed,
}

/// Tracks which frames to request next so the frames around the displayed
/// one arrive first, with a bounded number of concurrent requests.
#[derive(Debug, Clone)]
pub struct FetchQueue {
    state: Vec<SlotState>,
    failures: Vec<u8>,
    /// Frames farther than this from the current one are not requested.
    max_distance: Option<usize>,
    /// Only these frames are prefetched (one instance of a series).
    range: Option<std::ops::Range<usize>>,
    /// Every frame is wanted, whatever the prefetch distance: a copy of the
    /// whole series is being made as its frames are decoded (a volume).
    whole_series: bool,
    /// Frames handed to that copy since `whole_series` was set: not
    /// requested again when they leave the cache (see `take_missing`).
    delivered: Vec<bool>,
}

impl FetchQueue {
    pub fn new(len: usize) -> FetchQueue {
        FetchQueue {
            state: vec![SlotState::Missing; len],
            failures: vec![0; len],
            max_distance: None,
            range: None,
            whole_series: false,
            delivered: vec![false; len],
        }
    }

    /// Picks missing frames closest to `current` and marks them in flight,
    /// so that at most `max_in_flight` requests are pending in total.
    pub fn next_batch(&mut self, current: usize, max_in_flight: usize) -> Vec<usize> {
        let free = max_in_flight.saturating_sub(self.in_flight());
        self.take_missing(current, free, None)
    }

    /// Picks at most `count` missing frames closest to `current`, no farther
    /// than `within` (nor than the prefetch distance), and marks them in
    /// flight: requests are counted by the caller, e.g. across series.
    ///
    /// While the whole series is wanted (`set_whole_series`), the prefetch
    /// distance does not apply, and a frame already delivered is requested
    /// again only within `within` (the neighbourhood of the displayed frame,
    /// to show it): a series larger than the cache evicts its own first
    /// frames, which would otherwise come back before the farthest ones,
    /// forever.
    pub fn take_missing(
        &mut self,
        current: usize,
        count: usize,
        within: Option<usize>,
    ) -> Vec<usize> {
        let prefetch = if self.whole_series {
            None
        } else {
            self.max_distance
        };
        let max_distance = prefetch
            .unwrap_or(usize::MAX)
            .min(within.unwrap_or(usize::MAX));
        let skip_delivered = self.whole_series && within.is_none();
        let batch: Vec<usize> = fetch_order(current, self.state.len())
            .take_while(|&i| {
                i.abs_diff(current.min(self.state.len().saturating_sub(1))) <= max_distance
            })
            .filter(|&i| {
                self.state[i] == SlotState::Missing
                    && self.in_range(i)
                    && !(skip_delivered && self.delivered[i])
            })
            .take(count)
            .collect();
        for &i in &batch {
            self.state[i] = SlotState::InFlight;
        }
        batch
    }

    /// Picks at most `count` missing entries of `wanted`, in its order, and
    /// marks them in flight (e.g. the visible tiles of a slide, most central
    /// first). Entries out of range or already requested are skipped.
    pub fn take_listed(&mut self, wanted: &[usize], count: usize) -> Vec<usize> {
        let mut batch = Vec::new();
        for &i in wanted {
            if batch.len() >= count {
                break;
            }
            if self.state(i) == Some(SlotState::Missing) {
                self.state[i] = SlotState::InFlight;
                batch.push(i);
            }
        }
        batch
    }

    /// The frame's bytes arrived: its request is over, its decoding is not.
    pub fn mark_received(&mut self, index: usize) {
        if self.state(index) == Some(SlotState::InFlight) {
            self.set(index, SlotState::Decoding);
        }
    }

    pub fn mark_loaded(&mut self, index: usize) {
        self.set(index, SlotState::Loaded);
    }

    /// A failed frame is requested again until it has failed `MAX_ATTEMPTS` times.
    pub fn mark_failed(&mut self, index: usize) {
        let Some(failures) = self.failures.get_mut(index) else {
            return;
        };
        *failures = failures.saturating_add(1);
        let state = if *failures >= MAX_ATTEMPTS {
            SlotState::Failed
        } else {
            SlotState::Missing
        };
        self.set(index, state);
    }

    /// The frame can never be decoded: do not request it again.
    pub fn mark_failed_permanently(&mut self, index: usize) {
        self.set(index, SlotState::Failed);
    }

    /// The frames given up are requested again, from their first attempt
    /// (the user asked again for what needs them). Returns how many.
    pub fn retry_failed(&mut self) -> usize {
        let mut count = 0;
        for (state, failures) in self.state.iter_mut().zip(&mut self.failures) {
            if *state == SlotState::Failed {
                *state = SlotState::Missing;
                *failures = 0;
                count += 1;
            }
        }
        count
    }

    /// Whether every frame is wanted (a copy of the whole series is being
    /// made): see `take_missing` and `progress`. Changing it forgets which
    /// frames were delivered.
    pub fn set_whole_series(&mut self, whole: bool) {
        if self.whole_series != whole {
            self.whole_series = whole;
            self.delivered.fill(false);
        }
    }

    /// The frame was handed to the copy of the whole series; ignored when
    /// the whole series is not wanted.
    pub fn mark_delivered(&mut self, index: usize) {
        if self.whole_series
            && let Some(delivered) = self.delivered.get_mut(index)
        {
            *delivered = true;
        }
    }

    /// Limits prefetching to frames within `distance` of the current one,
    /// e.g. so the neighbourhood fits in the frame cache.
    pub fn set_max_distance(&mut self, distance: Option<usize>) {
        self.max_distance = distance;
    }

    /// Prefetches only frames in `range` (all when `None`); listed frames
    /// (`take_listed`) are still served.
    pub fn restrict(&mut self, range: Option<std::ops::Range<usize>>) {
        self.range = range;
    }

    fn in_range(&self, index: usize) -> bool {
        self.range.as_ref().is_none_or(|r| r.contains(&index))
    }

    /// The frame left the cache: it will be requested again when needed.
    pub fn mark_evicted(&mut self, index: usize) {
        self.set(index, SlotState::Missing);
    }

    fn set(&mut self, index: usize, state: SlotState) {
        if let Some(slot) = self.state.get_mut(index) {
            *slot = state;
        }
    }

    pub fn state(&self, index: usize) -> Option<SlotState> {
        self.state.get(index).copied()
    }

    pub fn in_flight(&self) -> usize {
        self.state
            .iter()
            .filter(|s| **s == SlotState::InFlight)
            .count()
    }

    pub fn decoding(&self) -> usize {
        self.state
            .iter()
            .filter(|s| **s == SlotState::Decoding)
            .count()
    }

    pub fn loaded(&self) -> usize {
        self.state
            .iter()
            .filter(|s| **s == SlotState::Loaded)
            .count()
    }

    /// Frames loaded or given up, and frames to download, among those within
    /// the prefetch distance of `current`: loading is over when they match.
    /// While the whole series is wanted: among all the frames (in range),
    /// those delivered counting as loaded.
    pub fn progress(&self, current: usize) -> (usize, usize) {
        let current = current.min(self.state.len().saturating_sub(1));
        let max_distance = if self.whole_series {
            usize::MAX
        } else {
            self.max_distance.unwrap_or(usize::MAX)
        };
        let window = self
            .state
            .iter()
            .enumerate()
            .filter(|(i, _)| i.abs_diff(current) <= max_distance && self.in_range(*i));
        let (mut settled, mut total) = (0, 0);
        for (i, state) in window {
            total += 1;
            if matches!(state, SlotState::Loaded | SlotState::Failed) || self.delivered[i] {
                settled += 1;
            }
        }
        (settled, total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_queue_skips_frames_outside_the_range() {
        let mut q = FetchQueue::new(10);
        q.restrict(Some(4..7));
        assert_eq!(q.next_batch(0, 10), vec![4, 5, 6]);
        assert!(q.next_batch(0, 10).is_empty());
        assert_eq!(q.progress(5), (0, 3));
        for i in 4..7 {
            q.mark_loaded(i);
        }
        assert_eq!(q.progress(5), (3, 3));
        // Listed frames are still served.
        assert_eq!(q.take_listed(&[1], 1), vec![1]);
        q.restrict(None);
        assert_eq!(q.next_batch(0, 10).len(), 6);
    }

    #[test]
    fn fetch_order_alternates_around_current() {
        assert_eq!(
            fetch_order(5, 8).collect::<Vec<_>>(),
            [5, 6, 4, 7, 3, 2, 1, 0]
        );
    }

    #[test]
    fn fetch_order_at_edges() {
        assert_eq!(fetch_order(0, 3).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(fetch_order(2, 3).collect::<Vec<_>>(), [2, 1, 0]);
        assert_eq!(fetch_order(7, 3).collect::<Vec<_>>(), [2, 1, 0]);
        assert_eq!(fetch_order(0, 0).count(), 0);
    }

    #[test]
    fn next_batch_respects_concurrency() {
        let mut q = FetchQueue::new(10);
        assert_eq!(q.next_batch(0, 6), [0, 1, 2, 3, 4, 5]);
        assert!(q.next_batch(0, 6).is_empty());
        assert_eq!(q.in_flight(), 6);
        q.mark_loaded(3);
        assert_eq!(q.next_batch(0, 6), [6]);
        assert_eq!(q.loaded(), 1);
    }

    #[test]
    fn received_frames_free_their_request_until_decoded() {
        let mut q = FetchQueue::new(4);
        assert_eq!(q.next_batch(0, 2), [0, 1]);
        q.mark_received(0);
        assert_eq!((q.in_flight(), q.decoding()), (1, 1));
        assert_eq!(q.next_batch(0, 2), [2]);
        q.mark_loaded(0);
        assert_eq!((q.decoding(), q.state(0)), (0, Some(SlotState::Loaded)));
        // Only a frame in flight becomes received.
        q.mark_received(3);
        assert_eq!(q.state(3), Some(SlotState::Missing));
        q.mark_received(1);
        q.mark_failed(1);
        assert_eq!(q.state(1), Some(SlotState::Missing));
    }

    #[test]
    fn take_missing_stays_near_current() {
        let mut q = FetchQueue::new(20);
        assert_eq!(q.take_missing(10, 100, Some(1)), [10, 11, 9]);
        assert!(q.take_missing(10, 100, Some(1)).is_empty());
        assert_eq!(q.take_missing(10, 2, Some(2)), [12, 8]);
        assert_eq!(q.take_missing(10, 3, None), [13, 7, 14]);
        assert_eq!(q.in_flight(), 8);
        q.set_max_distance(Some(5));
        assert_eq!(q.take_missing(10, 100, None), [6, 15, 5]);
    }

    #[test]
    fn take_listed_follows_the_list_and_skips_busy_slots() {
        let mut q = FetchQueue::new(10);
        assert_eq!(q.take_listed(&[3], 1), [3]);
        assert_eq!(q.take_listed(&[5, 3, 1, 7], 2), [5, 1]);
        q.mark_loaded(5);
        assert_eq!(q.take_listed(&[5, 7, 7, 42], 5), [7]);
        assert!(q.take_listed(&[0], 0).is_empty());
        assert_eq!(q.in_flight(), 3);
    }

    #[test]
    fn next_batch_follows_current_index() {
        let mut q = FetchQueue::new(10);
        assert_eq!(q.next_batch(0, 2), [0, 1]);
        q.mark_loaded(0);
        q.mark_loaded(1);
        assert_eq!(q.next_batch(9, 2), [9, 8]);
    }

    #[test]
    fn failed_slots_are_retried_up_to_max_attempts() {
        let mut q = FetchQueue::new(2);
        for _ in 0..MAX_ATTEMPTS {
            assert_eq!(q.next_batch(0, 1), [0]);
            q.mark_failed(0);
        }
        assert_eq!(q.state(0), Some(SlotState::Failed));
        assert_eq!(q.next_batch(0, 1), [1]);
        q.mark_loaded(1);
        assert!(q.next_batch(0, 1).is_empty());
    }

    #[test]
    fn permanent_failures_are_not_retried() {
        let mut q = FetchQueue::new(2);
        assert_eq!(q.next_batch(0, 1), [0]);
        q.mark_failed_permanently(0);
        assert_eq!(q.state(0), Some(SlotState::Failed));
        assert_eq!(q.next_batch(0, 1), [1]);
    }

    #[test]
    fn next_batch_respects_max_distance() {
        let mut q = FetchQueue::new(100);
        q.set_max_distance(Some(2));
        let mut batch = q.next_batch(50, 10);
        batch.sort();
        assert_eq!(batch, [48, 49, 50, 51, 52]);
        // Moving on brings the new neighbourhood into range.
        assert_eq!(q.next_batch(60, 10).len(), 5);
    }

    #[test]
    fn evicted_slots_are_fetched_again() {
        let mut q = FetchQueue::new(2);
        q.next_batch(0, 2);
        q.mark_loaded(0);
        q.mark_loaded(1);
        q.mark_evicted(0);
        assert_eq!(q.loaded(), 1);
        assert_eq!(q.next_batch(1, 2), [0]);
    }

    #[test]
    fn progress_counts_settled_frames() {
        let mut q = FetchQueue::new(4);
        assert_eq!(q.progress(0), (0, 4));
        q.next_batch(0, 4);
        q.mark_loaded(0);
        q.mark_failed_permanently(1);
        assert_eq!(q.progress(0), (2, 4));
        q.mark_loaded(2);
        q.mark_loaded(3);
        assert_eq!(q.progress(0), (4, 4));
    }

    #[test]
    fn whole_series_requests_every_frame_once_whatever_the_distance() {
        let mut q = FetchQueue::new(100);
        q.set_max_distance(Some(2));
        q.set_whole_series(true);
        let batch = q.take_missing(50, 1000, None);
        assert_eq!(batch, fetch_order(50, 100).collect::<Vec<_>>());
        for &i in &batch {
            q.mark_received(i);
            q.mark_delivered(i);
            q.mark_loaded(i);
        }
        assert!(q.take_missing(50, 1000, None).is_empty());
        assert_eq!(q.progress(50), (100, 100));
        // The near pass of the scheduler still stops at its distance.
        let mut q = FetchQueue::new(100);
        q.set_max_distance(Some(2));
        q.set_whole_series(true);
        assert_eq!(q.take_missing(50, 1000, Some(1)), [50, 51, 49]);
    }

    #[test]
    fn delivered_frames_are_not_requested_again_once_evicted() {
        let mut q = FetchQueue::new(10);
        q.set_max_distance(Some(1));
        q.set_whole_series(true);
        for i in q.take_missing(5, 10, None) {
            q.mark_delivered(i);
            q.mark_loaded(i);
        }
        // Frame 3 left the cache before the copy got it: wanted again.
        q.set_whole_series(false);
        q.set_whole_series(true);
        for i in [4, 5, 6, 7] {
            q.mark_delivered(i);
        }
        for i in [3, 4, 5, 6, 7] {
            q.mark_evicted(i);
        }
        assert_eq!(q.take_missing(5, 10, None), [3]);
        assert_eq!(q.progress(5), (9, 10));
        // Near the displayed frame, a delivered frame is shown: requested.
        assert_eq!(q.take_missing(5, 10, Some(1)), [5, 6, 4]);
        assert!(q.take_missing(5, 10, Some(1)).is_empty());
        assert!(q.take_missing(5, 10, None).is_empty());
    }

    #[test]
    fn whole_series_larger_than_the_cache_completes() {
        // 40 frames, a cache of 8 (least recently inserted evicted first),
        // 3 requests at a time: the frames nearest the current one leave the
        // cache first and must not come back before the far ones.
        const LEN: usize = 40;
        const CACHE: usize = 8;
        let mut q = FetchQueue::new(LEN);
        q.set_max_distance(Some(CACHE / 2 - 1));
        q.set_whole_series(true);
        let mut cache = std::collections::VecDeque::new();
        let mut requests = [0usize; LEN];
        let mut copy = [false; LEN];
        for _ in 0..1000 {
            let near = q.take_missing(20, 3, Some(2));
            let rest = q.take_missing(20, 3 - near.len(), None);
            if near.is_empty() && rest.is_empty() {
                break;
            }
            for i in near.into_iter().chain(rest) {
                requests[i] += 1;
                q.mark_received(i);
                copy[i] = true;
                q.mark_delivered(i);
                q.mark_loaded(i);
                cache.push_back(i);
                if cache.len() > CACHE {
                    let evicted = cache.pop_front().unwrap();
                    q.mark_evicted(evicted);
                }
            }
        }
        assert!(copy.iter().all(|&c| c));
        assert_eq!(q.progress(20), (LEN, LEN));
        assert!(q.take_missing(20, 3, None).is_empty());
        // Only the frames near the displayed one (the near pass, to show
        // them) were requested more than once.
        for (i, &n) in requests.iter().enumerate() {
            assert!(n == 1 || i.abs_diff(20) <= 2, "frame {i}: {requests:?}");
        }
    }

    #[test]
    fn clearing_whole_series_goes_back_to_the_prefetch_distance() {
        let mut q = FetchQueue::new(20);
        q.set_max_distance(Some(1));
        q.set_whole_series(true);
        for i in q.take_missing(10, 20, None) {
            q.mark_delivered(i);
            q.mark_loaded(i);
        }
        q.mark_evicted(10);
        q.mark_evicted(0);
        assert!(q.take_missing(10, 20, None).is_empty());
        q.set_whole_series(false);
        // The neighbourhood of the displayed frame is prefetched again, the
        // rest not; deliveries are not recorded any more.
        assert_eq!(q.take_missing(10, 20, None), [10]);
        assert_eq!(q.progress(10), (2, 3));
        q.mark_delivered(0);
        q.set_max_distance(None);
        assert_eq!(q.take_missing(10, 20, None), [0]);
    }

    #[test]
    fn failed_frames_can_be_retried() {
        let mut q = FetchQueue::new(3);
        for _ in 0..MAX_ATTEMPTS {
            assert_eq!(q.next_batch(0, 1), [0]);
            q.mark_failed(0);
        }
        assert_eq!(q.next_batch(1, 1), [1]);
        q.mark_failed_permanently(1);
        q.mark_failed(2);
        assert_eq!(q.retry_failed(), 2);
        assert_eq!(q.state(2), Some(SlotState::Missing));
        // From the first attempt again.
        for _ in 0..MAX_ATTEMPTS - 1 {
            assert_eq!(q.next_batch(0, 1), [0]);
            q.mark_failed(0);
            assert_eq!(q.state(0), Some(SlotState::Missing));
        }
        assert_eq!(q.next_batch(1, 2), [1, 2]);
        assert_eq!(q.retry_failed(), 0);
    }

    #[test]
    fn progress_is_limited_to_the_prefetched_neighbourhood() {
        let mut q = FetchQueue::new(100);
        q.set_max_distance(Some(2));
        for i in q.next_batch(50, 10) {
            q.mark_loaded(i);
        }
        assert_eq!(q.progress(50), (5, 5));
        assert_eq!(q.progress(0), (0, 3));
    }
}
