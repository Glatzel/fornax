#[cfg(test)]
mod test_support;

mod amaze;
mod buffer;
mod dht;
mod linear;
mod lmmse;
mod numerics;
mod ppg;
mod protocol;
mod rcd;
mod vng;

use std::fmt;
use std::num::NonZeroU8;
use std::str::FromStr;

use amaze::{AmazePlan, DemosaicAmaze};
use dht::{DemosaicDht, DhtPlan};
use linear::{DemosaicLinear, LinearPlan};
use lmmse::{DemosaicLmmse, LmmsePlan};
use ppg::{DemosaicPpg, PpgPlan};
pub use protocol::{IDemosaic, IDemosaicPlan};
use rcd::{DemosaicRcd, RcdPlan};
use vng::{DemosaicVng, VngPlan};

use crate::error::DemosaicError;
use crate::{BayerPattern, MonoImage, RawFloat};

/// Selects a Bayer demosaic implementation and its behavioral parameters.
///
/// Every implementation accepts normalized scene-linear samples and returns
/// normalized linear RGB without clamping to `[0, 1]`.
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::Demosaic;
///
/// assert_eq!(Demosaic::default(), Demosaic::rcd());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Demosaic {
    /// Aliasing minimization and zipper elimination.
    Amaze(AmazeOptions),
    /// Directional homogenization and Thomson-style demosaicing.
    Dht(DhtOptions),
    /// Bilinear interpolation.
    Linear,
    /// Linear minimum mean-square-error demosaicing.
    Lmmse(LmmseOptions),
    /// Patterned pixel grouping.
    Ppg,
    /// Ratio-corrected demosaicing.
    Rcd(RcdOptions),
    /// Variable-number-of-gradients demosaicing (3-color).
    Vng,
    /// Split-green VNG demosaicing (4-color).
    Vng4,
}

impl Default for Demosaic {
    fn default() -> Self { Self::rcd() }
}

/// Configuration for [`Demosaic::Amaze`].
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::AmazeOptions;
///
/// assert_eq!(
///     AmazeOptions::default().tile_size,
///     AmazeOptions::DEFAULT_TILE_SIZE
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AmazeOptions {
    /// Square tile size (including the 16-pixel border halo on each side).
    /// Must be even and at least 36.
    pub tile_size: usize,
}

impl AmazeOptions {
    /// Default square tile size (`160`).
    pub const DEFAULT_TILE_SIZE: usize = 160;

    /// Default AMaZE options (`tile_size: 160`).
    pub const DEFAULT: Self = Self {
        tile_size: Self::DEFAULT_TILE_SIZE,
    };
}

impl Default for AmazeOptions {
    fn default() -> Self { Self::DEFAULT }
}

/// Configuration for [`Demosaic::Dht`].
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::DhtOptions;
///
/// assert_eq!(
///     DhtOptions::default().tile_size,
///     DhtOptions::DEFAULT_TILE_SIZE
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DhtOptions {
    /// Square tile size (including the 10-pixel border halo on each side).
    /// Must be even and at least 24.
    pub tile_size: usize,
}

impl DhtOptions {
    /// Default square tile size (`128`).
    pub const DEFAULT_TILE_SIZE: usize = 128;

    /// Default DHT options (`tile_size: 128`).
    pub const DEFAULT: Self = Self {
        tile_size: Self::DEFAULT_TILE_SIZE,
    };
}

impl Default for DhtOptions {
    fn default() -> Self { Self::DEFAULT }
}

/// Configuration for [`Demosaic::Rcd`].
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::RcdOptions;
///
/// assert_eq!(
///     RcdOptions::default().tile_size,
///     RcdOptions::DEFAULT_TILE_SIZE
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RcdOptions {
    /// Square tile size (including the 10-pixel border halo on each side).
    /// Must be even and at least 22.
    pub tile_size: usize,
}

impl RcdOptions {
    /// Default square tile size (`112`).
    pub const DEFAULT_TILE_SIZE: usize = 112;

    /// Default RCD options (`tile_size: 112`).
    pub const DEFAULT: Self = Self {
        tile_size: Self::DEFAULT_TILE_SIZE,
    };
}

impl Default for RcdOptions {
    fn default() -> Self { Self::DEFAULT }
}

/// Configuration for [`Demosaic::Lmmse`].
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::{LmmseMode, LmmseOptions};
///
/// let opts = LmmseOptions::default();
/// assert_eq!(opts.mode, LmmseMode::Median);
/// assert_eq!(opts.tile_size, LmmseOptions::DEFAULT_TILE_SIZE);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LmmseOptions {
    /// Post-interpolation median and refinement pass selection.
    pub mode: LmmseMode,
    /// Square tile size (including the reflected border halo on each side).
    /// Must be even and large enough for the selected `mode` halo.
    pub tile_size: usize,
}

impl LmmseOptions {
    /// Default square tile size (`136`).
    pub const DEFAULT_TILE_SIZE: usize = 136;

    /// Default LMMSE options (`mode: LmmseMode::Median`, `tile_size: 136`).
    pub const DEFAULT: Self = Self {
        mode: LmmseMode::Median,
        tile_size: Self::DEFAULT_TILE_SIZE,
    };
}

impl Default for LmmseOptions {
    fn default() -> Self { Self::DEFAULT }
}

/// Selects LMMSE median and edge-directed refinement passes.
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::LmmseMode;
///
/// assert_eq!(LmmseMode::default(), LmmseMode::Median);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LmmseMode {
    /// Directional LMMSE interpolation without median or refinement passes.
    Basic,
    /// Applies one 3x3 color-difference median pass.
    #[default]
    Median,
    /// Applies three 3x3 color-difference median passes without refinement.
    ThreeMedians,
    /// Applies three median passes followed by the given number of refinement
    /// passes.
    Refine(NonZeroU8),
}

impl Demosaic {
    /// Returns AMaZE with its default tile size (`160`).
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_raw::demosaic::{AmazeOptions, Demosaic};
    ///
    /// assert_eq!(Demosaic::amaze(), Demosaic::Amaze(AmazeOptions::DEFAULT));
    /// ```
    pub const fn amaze() -> Self { Self::Amaze(AmazeOptions::DEFAULT) }

    /// Returns DHT with its default tile size (`128`).
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_raw::demosaic::{Demosaic, DhtOptions};
    ///
    /// assert_eq!(Demosaic::dht(), Demosaic::Dht(DhtOptions::DEFAULT));
    /// ```
    pub const fn dht() -> Self { Self::Dht(DhtOptions::DEFAULT) }

    /// Returns RCD with its default tile size (`112`).
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_raw::demosaic::{Demosaic, RcdOptions};
    ///
    /// assert_eq!(Demosaic::rcd(), Demosaic::Rcd(RcdOptions::DEFAULT));
    /// ```
    pub const fn rcd() -> Self { Self::Rcd(RcdOptions::DEFAULT) }

    /// Returns LMMSE with its default options (`Median`, `tile_size: 136`).
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_raw::demosaic::{Demosaic, LmmseOptions};
    ///
    /// assert_eq!(Demosaic::lmmse(), Demosaic::Lmmse(LmmseOptions::DEFAULT));
    /// ```
    pub const fn lmmse() -> Self { Self::Lmmse(LmmseOptions::DEFAULT) }

    /// All built-in demosaic algorithms with their default options.
    pub const ALL: [Self; 8] = [
        Self::amaze(),
        Self::dht(),
        Self::Linear,
        Self::lmmse(),
        Self::Ppg,
        Self::rcd(),
        Self::Vng,
        Self::Vng4,
    ];

    /// Returns the canonical lowercase identifier for this algorithm.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Amaze(_) => "amaze",
            Self::Dht(_) => "dht",
            Self::Linear => "linear",
            Self::Lmmse(_) => "lmmse",
            Self::Ppg => "ppg",
            Self::Rcd(_) => "rcd",
            Self::Vng => "vng",
            Self::Vng4 => "vng4",
        }
    }
}

impl fmt::Display for Demosaic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Demosaic {
    type Err = DemosaicError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "amaze" => Ok(Self::amaze()),
            "dht" => Ok(Self::dht()),
            "linear" => Ok(Self::Linear),
            "lmmse" => Ok(Self::lmmse()),
            "ppg" => Ok(Self::Ppg),
            "rcd" => Ok(Self::rcd()),
            "vng" => Ok(Self::Vng),
            "vng4" => Ok(Self::Vng4),
            _ => Err(DemosaicError::InvalidInput(
                format!("unknown demosaic algorithm '{value}'").into(),
            )),
        }
    }
}

pub enum AnyDemosaicPlan<'a, T: RawFloat> {
    Amaze(AmazePlan<'a, T>),
    Dht(DhtPlan<'a, T>),
    Linear(LinearPlan<'a, T>),
    Lmmse(LmmsePlan<'a, T>),
    Ppg(PpgPlan<'a, T>),
    Rcd(RcdPlan<'a, T>),
    Vng(VngPlan<'a, T>),
    Vng4(VngPlan<'a, T>),
}

impl<T: RawFloat + Send + Sync> IDemosaicPlan<T> for AnyDemosaicPlan<'_, T> {
    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Linear(l) => l.dimensions(),
            Self::Ppg(p) => p.dimensions(),
            Self::Rcd(r) => r.dimensions(),
            Self::Vng(v) | Self::Vng4(v) => v.dimensions(),
            Self::Amaze(a) => a.dimensions(),
            Self::Dht(d) => d.dimensions(),
            Self::Lmmse(m) => m.dimensions(),
        }
    }

    fn render_into(
        self,
        dst: &mut [T],
        post: impl Fn(&mut [T]) + Sync,
    ) -> Result<(), DemosaicError> {
        match self {
            Self::Linear(l) => l.render_into(dst, post),
            Self::Ppg(p) => p.render_into(dst, post),
            Self::Rcd(r) => r.render_into(dst, post),
            Self::Vng(v) | Self::Vng4(v) => v.render_into(dst, post),
            Self::Amaze(a) => a.render_into(dst, post),
            Self::Dht(d) => d.render_into(dst, post),
            Self::Lmmse(m) => m.render_into(dst, post),
        }
    }

    fn render_into_mapped<Out: Send>(
        self,
        dst: &mut [Out],
        write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
    ) -> Result<(), DemosaicError> {
        match self {
            Self::Linear(l) => l.render_into_mapped(dst, write_segment),
            Self::Ppg(p) => p.render_into_mapped(dst, write_segment),
            Self::Rcd(r) => r.render_into_mapped(dst, write_segment),
            Self::Vng(v) | Self::Vng4(v) => v.render_into_mapped(dst, write_segment),
            Self::Amaze(a) => a.render_into_mapped(dst, write_segment),
            Self::Dht(d) => d.render_into_mapped(dst, write_segment),
            Self::Lmmse(m) => m.render_into_mapped(dst, write_segment),
        }
    }
}

impl<T: RawFloat + Send + Sync> IDemosaic<T> for Demosaic {
    #[allow(
        refining_impl_trait,
        reason = "callers holding a concrete `Demosaic` should be able to name `AnyDemosaicPlan`"
    )]
    fn demosaic<'a>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<AnyDemosaicPlan<'a, T>, DemosaicError> {
        Ok(match self {
            Self::Amaze(options) => {
                AnyDemosaicPlan::Amaze(DemosaicAmaze.plan_with_options(bayer, pattern, *options)?)
            }
            Self::Dht(options) => {
                AnyDemosaicPlan::Dht(DemosaicDht.plan_with_options(bayer, pattern, *options)?)
            }
            Self::Linear => AnyDemosaicPlan::Linear(DemosaicLinear.plan(bayer, pattern)?),
            Self::Lmmse(options) => {
                AnyDemosaicPlan::Lmmse(DemosaicLmmse.plan_with_options(bayer, pattern, *options)?)
            }
            Self::Ppg => AnyDemosaicPlan::Ppg(DemosaicPpg.plan(bayer, pattern)?),
            Self::Rcd(options) => {
                AnyDemosaicPlan::Rcd(DemosaicRcd.plan_with_options(bayer, pattern, *options)?)
            }
            Self::Vng => AnyDemosaicPlan::Vng(DemosaicVng.plan(bayer, pattern, false)?),
            Self::Vng4 => AnyDemosaicPlan::Vng4(DemosaicVng.plan(bayer, pattern, true)?),
        })
    }
}

#[cfg(test)]
mod rust_algorithm_tests {
    use std::num::NonZeroU8;

    use generic_num::num;

    use super::*;
    use crate::MonoImage;

    const RUST_ALGORITHMS: [Demosaic; 5] = [
        Demosaic::dht(),
        Demosaic::Vng,
        Demosaic::Vng4,
        Demosaic::amaze(),
        Demosaic::lmmse(),
    ];

    #[test]
    fn all_algorithms_preserve_linear_boundary() -> mischief::Result<()> {
        fn check<T>(value: T) -> mischief::Result<()>
        where
            T: RawFloat + Send + Sync + std::fmt::Debug,
        {
            let image = MonoImage::from_raw(64, 64, vec![value; 64 * 64]).unwrap();
            let algorithms = [
                Demosaic::amaze(),
                Demosaic::dht(),
                Demosaic::Linear,
                Demosaic::lmmse(),
                Demosaic::Ppg,
                Demosaic::rcd(),
                Demosaic::Vng,
                Demosaic::Vng4,
            ];
            for algorithm in algorithms {
                let output = algorithm.demosaic(&image, BayerPattern::RGGB)?.render()?;
                for y in 16..48 {
                    for x in 16..48 {
                        let pixel = output.get_pixel(x, y);
                        for (channel, sample) in pixel.0.iter().enumerate() {
                            assert!(
                                (*sample - value).abs() < num!(8.0e-5),
                                "{algorithm:?} channel {channel} at ({x}, {y}): {sample:?}"
                            );
                        }
                    }
                }
            }
            Ok(())
        }

        check(0.25_f32)?;
        check(0.25_f64)?;
        assert_ne!(
            LmmseMode::Basic,
            LmmseMode::Refine(NonZeroU8::new(1).unwrap())
        );
        assert_eq!(
            Demosaic::lmmse(),
            Demosaic::Lmmse(LmmseOptions {
                mode: LmmseMode::Median,
                tile_size: LmmseOptions::DEFAULT_TILE_SIZE,
            })
        );
        Ok(())
    }

    #[test]
    fn vng4_selects_split_green_vng_behavior() -> mischief::Result<()> {
        let samples = (0..16 * 16)
            .map(|idx| {
                let x = idx as u32 % 16;
                let y = idx as u32 / 16;
                match BayerPattern::GBRG.channel_at(x, y) {
                    crate::BayerChannel::R => 0.25_f64,
                    crate::BayerChannel::GRedRow => 0.4_f64,
                    crate::BayerChannel::GBlueRow => 0.8_f64,
                    crate::BayerChannel::B => 0.6_f64,
                }
            })
            .collect::<Vec<_>>();
        let image = MonoImage::from_raw(16, 16, samples).unwrap();
        let vng = Demosaic::Vng
            .demosaic(&image, BayerPattern::GBRG)?
            .render()?;
        let vng4 = Demosaic::Vng4
            .demosaic(&image, BayerPattern::GBRG)?
            .render()?;
        assert_ne!(vng, vng4);
        assert!((vng4.get_pixel(8, 8)[1] - 0.6).abs() < 1e-12);
        Ok(())
    }

    #[test]
    fn reference_algorithms_preserve_uniform_mosaics() -> mischief::Result<()> {
        let image = MonoImage::from_raw(64, 64, vec![0.25_f32; 64 * 64]).unwrap();
        for algorithm in RUST_ALGORITHMS {
            let output = algorithm.demosaic(&image, BayerPattern::RGGB)?.render()?;
            for y in 16..48 {
                for x in 16..48 {
                    assert!(
                        output
                            .get_pixel(x, y)
                            .0
                            .iter()
                            .all(|sample| (*sample - 0.25).abs() < 8.0e-5),
                        "{algorithm:?} at ({x}, {y}): {:?}",
                        output.get_pixel(x, y)
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn reference_algorithms_preserve_measured_bayer_samples() -> mischief::Result<()> {
        let samples = (0..64 * 64)
            .map(|sample| sample as f64 / f64::from(64 * 64 - 1))
            .collect::<Vec<_>>();
        let image = MonoImage::from_raw(64, 64, samples).unwrap();
        for algorithm in RUST_ALGORITHMS {
            let output = algorithm.demosaic(&image, BayerPattern::GRBG)?.render()?;
            for y in 16..48 {
                for x in 16..48 {
                    let channel = match image_channel(BayerPattern::GRBG, x, y) {
                        crate::BayerChannel::R => 0,
                        crate::BayerChannel::GRedRow | crate::BayerChannel::GBlueRow => 1,
                        crate::BayerChannel::B => 2,
                    };
                    assert!(
                        (output.get_pixel(x, y)[channel] - image.get_pixel(x, y)[0]).abs() < 2.0e-5,
                        "{algorithm:?} at ({x}, {y})"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn all_algorithms_match_across_render_sinks() -> mischief::Result<()> {
        for &(w, h) in &[(20_u32, 20_u32), (21, 21), (47, 53), (150, 130)] {
            let samples: Vec<f32> = (0..(w * h) as usize)
                .map(|i| ((i * 17) % 997) as f32 / 997.0 + 0.05)
                .collect();
            let image = MonoImage::from_raw(w, h, samples).unwrap();
            for algorithm in Demosaic::ALL {
                let via_render = algorithm.demosaic(&image, BayerPattern::RGGB)?.render()?;
                let via_with = algorithm
                    .demosaic(&image, BayerPattern::RGGB)?
                    .render_with(|row| {
                        for s in row {
                            *s = *s * 1.5 + 0.1;
                        }
                    })?;

                let mut into_buf = vec![0.0_f32; (w * h * 3) as usize];
                algorithm
                    .demosaic(&image, BayerPattern::RGGB)?
                    .render_into(&mut into_buf, |row| {
                        for s in row {
                            *s = *s * 1.5 + 0.1;
                        }
                    })?;
                assert_eq!(
                    into_buf.as_slice(),
                    via_with.as_raw().as_slice(),
                    "{algorithm:?} {w}x{h}"
                );

                let mut mapped_buf = vec![0.0_f32; (w * h * 3) as usize];
                algorithm
                    .demosaic(&image, BayerPattern::RGGB)?
                    .render_into_mapped(&mut mapped_buf, |src, dst| {
                        for (d, &s) in dst.iter_mut().zip(src.iter()) {
                            *d = s * 1.5 + 0.1;
                        }
                    })?;
                assert_eq!(
                    mapped_buf.as_slice(),
                    via_with.as_raw().as_slice(),
                    "{algorithm:?} mapped {w}x{h}"
                );

                let mut plain_buf = vec![0.0_f32; (w * h * 3) as usize];
                algorithm
                    .demosaic(&image, BayerPattern::RGGB)?
                    .render_into(&mut plain_buf, |_| {})?;
                assert_eq!(
                    plain_buf.as_slice(),
                    via_render.as_raw().as_slice(),
                    "{algorithm:?} plain {w}x{h}"
                );
            }
        }
        Ok(())
    }

    fn image_channel(pattern: BayerPattern, x: u32, y: u32) -> crate::BayerChannel {
        pattern.channel_at(x, y)
    }
}
