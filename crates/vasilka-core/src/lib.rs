#![forbid(unsafe_code)]

//! Device-independent audio and timeline types.

use std::num::NonZeroU32;

/// A zero-based frame on the source timeline, before conversion to device rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceFrame(pub u64);

/// Interleaved left and right samples at a single point in time.
pub type StereoFrame = [f32; 2];

/// Source position and source frames per device frame, both in rational units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMap {
    pub frame: SourceFrame,
    phase: u32,
    source_rate: NonZeroU32,
    output_rate: NonZeroU32,
}

impl FrameMap {
    pub const fn new(frame: SourceFrame, source_rate: NonZeroU32, output_rate: NonZeroU32) -> Self {
        Self {
            frame,
            phase: 0,
            source_rate,
            output_rate,
        }
    }

    pub const fn same_rate(frame: SourceFrame) -> Self {
        Self::new(frame, NonZeroU32::MIN, NonZeroU32::MIN)
    }

    pub fn phase(self) -> (u32, NonZeroU32) {
        (self.phase, self.output_rate)
    }

    pub fn source_step(self) -> (NonZeroU32, NonZeroU32) {
        (self.source_rate, self.output_rate)
    }

    /// The producer uses this for full-audition offsets. A callback only
    /// advances within its current PCM block.
    pub fn advance(self, output_frames: u64) -> Option<Self> {
        let scale = self.source_rate.get() as u128;
        let divisor = self.output_rate.get() as u128;
        let offset = output_frames as u128 * scale + self.phase as u128;
        let whole = u64::try_from(offset / divisor).ok()?;
        Some(Self {
            frame: SourceFrame(self.frame.0.checked_add(whole)?),
            phase: (offset % divisor) as u32,
            ..self
        })
    }
}
