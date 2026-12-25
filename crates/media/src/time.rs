//! Time inside the crate: whole microseconds in an `i64`.
//!
//! Every value is kept below [`LIMIT`], including those a peer sends, so that
//! sums and differences of a few of them cannot overflow.

use std::time::Duration;

pub(crate) type Micros = i64;

pub(crate) const MS: Micros = 1_000;
pub(crate) const SECOND: Micros = 1_000_000;

/// About 35 years.
pub(crate) const LIMIT: Micros = 1 << 50;

/// Length of one audio frame.
pub(crate) const AUDIO_FRAME: Micros = 20 * MS;

pub(crate) fn from_duration(time: Duration) -> Micros {
    i64::try_from(time.as_micros()).map_or(LIMIT, |us| us.min(LIMIT))
}

pub(crate) fn to_duration(time: Micros) -> Duration {
    Duration::from_micros(time.max(0).unsigned_abs())
}

/// Capture time as sent: whole milliseconds. Wraps after 49 days, which only
/// disturbs playout for a moment.
pub(crate) fn to_wire_ms(time: Micros) -> u32 {
    u32::try_from((time / MS) & i64::from(u32::MAX)).unwrap_or(0)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "media times are far below 2^52 microseconds"
)]
pub(crate) fn seconds(time: Micros) -> f64 {
    time as f64 / 1e6
}

/// The value that `share` of `values` do not exceed. Reorders `values`.
pub(crate) fn quantile(values: &mut [Micros], share: f64) -> Option<Micros> {
    let last = values.len().checked_sub(1)?;
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a rounded index into a short list"
    )]
    let index = ((last as f64) * share).ceil() as usize;
    Some(*values.select_nth_unstable(index.min(last)).1)
}
