//! The built-in carrier: where the next Phase 1 pull request plugs in.

use crate::VocadeParams;

/// The built-in carrier synth, played by the note input or by robot mode.
///
/// Not written yet. The next Phase 1 pull request of `docs/vocade-plan.md`
/// fills [`Self::render`] with the saw, pulse and noise blend, the sub
/// oscillator, robot mode and the MIDI voices. Until then it renders
/// silence, so with Carrier on Built-in the vocoder's wet signal is silent.
pub(crate) struct BuiltInCarrier;

impl BuiltInCarrier {
    /// A carrier for `sample_rate`. Everything it needs is sized here, never
    /// in [`Self::render`].
    pub(crate) fn new(_sample_rate: f64) -> Self {
        Self
    }

    /// Back to silence, at `sample_rate`.
    pub(crate) fn reset(&mut self, _sample_rate: f64) {}

    /// Writes the next `left.len()` samples of the stereo carrier to `left`
    /// and `right`, which are the same length. Silence for now.
    pub(crate) fn render(&mut self, _params: &VocadeParams, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.0);
        right.fill(0.0);
    }
}
