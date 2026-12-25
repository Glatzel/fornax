use crate::{BayerChannel, BayerPattern, RawFloat, RgbImage};

pub(super) fn dense_from_vec<T>(width: u32, height: u32, values: Vec<T>) -> RgbImage<T>
where
    T: RawFloat,
{
    RgbImage::from_raw(width, height, values)
        .expect("demosaic output dimensions match the source image")
}

pub(super) const fn channel(pattern: BayerPattern, x: u32, y: u32) -> usize {
    match pattern.channel_at(x, y) {
        BayerChannel::R => 0,
        BayerChannel::GRedRow | BayerChannel::GBlueRow => 1,
        BayerChannel::B => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_dense_output_preserves_signed_hdr_samples() {
        let values = vec![-3.0_f64, 1.0 + 2.0_f64.powi(-40), 1.0e6];
        let image = dense_from_vec(1, 1, values.clone());
        assert_eq!(image.into_raw(), values);
    }
}
