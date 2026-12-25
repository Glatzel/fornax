use std::path::Path;

use fornax_core::{MonoImage, RgbImage};

use crate::error::{DecodeError, PostProcessError, PreprocessError};
use crate::metadata::{
    ColorCalibration, ColorTransform, EncodingMetadata, Levels, ProcessMetadata,
};
use crate::{BayerPattern, CroppedMosaic, NormalizedMosaic, RawFloat, RawMosaic};
pub trait IDecoder: Send + Sync {
    fn decode(input: &Path) -> Result<Self, DecodeError>
    where
        Self: Sized;
    fn raw_mosaic(&self) -> Result<RawMosaic, DecodeError>;
    fn cropped_mosaic<T>(&self) -> Result<CroppedMosaic<T>, DecodeError>
    where
        T: RawFloat;
    /// Decodes, crops to `active_area`, and normalizes black/white levels in
    /// one fused pass.
    fn normalized_mosaic<T>(&self) -> Result<NormalizedMosaic<T>, DecodeError>
    where
        T: RawFloat,
    {
        let meta = self.process_metadata()?;
        self.raw_mosaic()?
            .crop_and_normalize(meta.active_area, &meta.levels)
    }
    fn process_metadata(&self) -> Result<ProcessMetadata, DecodeError>;
    fn encoding_metadata(&self) -> EncodingMetadata { EncodingMetadata::unknown() }
}

pub trait IPreprocessor<T>: Sized
where
    T: RawFloat,
{
    fn process(
        &self,
        decoded: CroppedMosaic<T>,
        levels: &Levels,
    ) -> Result<NormalizedMosaic<T>, PreprocessError>;
}
pub trait IPostProcessMetadata: Sync {
    fn bayer_pattern(&self) -> BayerPattern;

    /// Normalized color calibration (white balance, profiles, camera -> XYZ
    /// D50).
    fn color_calibration(&self) -> &ColorCalibration;

    /// Convenience: build the transforms for a white point.
    fn resolve_color(&self) -> ColorTransform { self.color_calibration().resolve() }
}
pub trait IPostProcessor<T, M>
where
    T: RawFloat,
    M: IPostProcessMetadata,
{
    fn process(
        &self,
        bayer_image: MonoImage<T>,
        metadata: &M,
    ) -> Result<RgbImage<T>, PostProcessError>;
}
