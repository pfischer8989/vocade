//! The levels the faceplate's meters show, shared between the audio thread
//! and the editor.
//!
//! `process` writes them and the faceplate reads them once a frame. They are
//! plain atomics, so neither side ever waits for the other and the audio
//! thread never allocates. They are not parameters: nothing here is saved
//! with a project or seen by the host.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::vocoder::MAX_BANDS;

/// The meter levels. Every level is linear (1 is full scale) and stored as
/// the bits of an `f32`.
pub struct Meters {
    /// How many bands the vocoder is playing.
    band_count: AtomicU32,
    /// Each band's level: the voice's level in it, after the formant shift,
    /// held while frozen. The levels the vocoder applies to its bands.
    bands: [AtomicU32; MAX_BANDS],
    /// The output's peak in each channel since the faceplate last read it.
    peaks: [AtomicU32; 2],
    /// How many times the band levels were published, wrapping.
    publishes: AtomicU32,
}

impl Default for Meters {
    fn default() -> Self {
        Self {
            band_count: AtomicU32::new(0),
            bands: std::array::from_fn(|_| AtomicU32::new(0)),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            publishes: AtomicU32::new(0),
        }
    }
}

impl Meters {
    /// Publishes the band levels the vocoder applies now, one per band.
    pub(crate) fn publish_bands(&self, levels: &[f32]) {
        let count = levels.len().min(MAX_BANDS);
        for (slot, &level) in self.bands.iter().zip(&levels[..count]) {
            slot.store(level_bits(level), Ordering::Relaxed);
        }
        // `count` is at most 32.
        #[allow(clippy::cast_possible_truncation)]
        self.band_count.store(count as u32, Ordering::Relaxed);
        self.publishes.fetch_add(1, Ordering::Relaxed);
    }

    /// Raises the held output peaks to `left` and `right` where they are
    /// higher. Peaks are kept until [`Self::take_peaks`] reads them, so a
    /// short peak between two frames still shows.
    pub(crate) fn publish_peaks(&self, left: f32, right: f32) {
        // For levels of 0 or more, the order of the bits is the order of
        // the values, so the largest bits are the largest level.
        self.peaks[0].fetch_max(level_bits(left), Ordering::Relaxed);
        self.peaks[1].fetch_max(level_bits(right), Ordering::Relaxed);
    }

    /// How many times the band levels were published, wrapping: when it has
    /// not changed, nothing has run since.
    #[must_use]
    pub fn publishes(&self) -> u32 {
        self.publishes.load(Ordering::Relaxed)
    }

    /// How many bands the vocoder is playing: 0 before it has run.
    #[must_use]
    pub fn band_count(&self) -> usize {
        self.band_count.load(Ordering::Relaxed) as usize
    }

    /// Band `band`'s level, 0 for a band past [`MAX_BANDS`].
    #[must_use]
    pub fn band_level(&self, band: usize) -> f32 {
        self.bands.get(band).map_or(0.0, |slot| f32::from_bits(slot.load(Ordering::Relaxed)))
    }

    /// The output's left and right peaks since the last call, and starts
    /// holding the next ones from silence.
    #[must_use]
    pub fn take_peaks(&self) -> [f32; 2] {
        self.peaks.each_ref().map(|slot| f32::from_bits(slot.swap(0, Ordering::Relaxed)))
    }
}

/// The bits of a level, made a finite number of 0 or more first.
fn level_bits(level: f32) -> u32 {
    let level = if level.is_finite() { level.abs() } else { 0.0 };
    level.to_bits()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::float_cmp)]
    fn bands_are_published_with_their_count() {
        let meters = Meters::default();
        assert_eq!(meters.band_count(), 0);
        assert_eq!(meters.publishes(), 0);
        let levels: Vec<f32> = (0..12).map(|b| 0.01 * b as f32).collect();
        meters.publish_bands(&levels);
        assert_eq!(meters.band_count(), 12);
        assert_eq!(meters.publishes(), 1);
        for (b, &level) in levels.iter().enumerate() {
            assert_eq!(meters.band_level(b), level);
        }
        assert_eq!(meters.band_level(MAX_BANDS), 0.0);
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn peaks_hold_the_highest_until_read() {
        let meters = Meters::default();
        meters.publish_peaks(0.5, 0.1);
        meters.publish_peaks(0.2, -0.7);
        meters.publish_peaks(f32::NAN, f32::INFINITY);
        assert_eq!(meters.take_peaks(), [0.5, 0.7]);
        assert_eq!(meters.take_peaks(), [0.0, 0.0]);
    }
}
