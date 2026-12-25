use crate::{BayerChannel, BayerPattern};

pub(super) const fn channel(pattern: BayerPattern, x: u32, y: u32) -> usize {
    match pattern.channel_at(x, y) {
        BayerChannel::R => 0,
        BayerChannel::GRedRow | BayerChannel::GBlueRow => 1,
        BayerChannel::B => 2,
    }
}
