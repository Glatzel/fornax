use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use fornax_colour::{ColourNode, ConversionPlan, IDENTITY_MAT3, RgbSpace, RouteFormat, mat3_mul};

use crate::RawFloat;
pub use crate::demosaic::{Demosaic, IDemosaic, IDemosaicPlan};
use crate::error::PostProcessError;
use crate::metadata::{Array3, ColorCalibration, Matrix3x3, WhiteSpec};
use crate::protocol::{IPostProcessMetadata, IPostProcessor};

/// Color space written by [`PostProcessor`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum OutputColorSpace {
    /// Camera-native RGB; white balance only, no output color-space conversion.
    #[default]
    Raw,

    /// sRGB (IEC 61966-2-1).
    Srgb,

    /// Adobe RGB (1998).
    AdobeRgb,

    /// Wide Gamut RGB (Adobe).
    WideGamutRgb,

    /// ProPhoto RGB (ROMM RGB).
    ProPhotoRgb,

    /// CIE XYZ tristimulus color space (D50 PCS).
    Xyz,

    /// ACES2065-1 (AP0, linear, D60).
    Aces2065_1,

    /// ACEScg (AP1, linear, D60).
    AcesCg,

    /// DCI-P3 (cinema white point).
    DciP3,

    /// ITU-R BT.2020.
    Rec2020,
}

impl OutputColorSpace {
    /// All supported output color spaces.
    pub const ALL: [Self; 10] = [
        Self::Raw,
        Self::Srgb,
        Self::AdobeRgb,
        Self::WideGamutRgb,
        Self::ProPhotoRgb,
        Self::Xyz,
        Self::Aces2065_1,
        Self::AcesCg,
        Self::DciP3,
        Self::Rec2020,
    ];

    /// Returns the canonical identifier for this color space.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Srgb => "srgb",
            Self::AdobeRgb => "adobe-rgb",
            Self::WideGamutRgb => "wide-gamut-rgb",
            Self::ProPhotoRgb => "prophoto-rgb",
            Self::Xyz => "xyz",
            Self::Aces2065_1 => "aces2065-1",
            Self::AcesCg => "acescg",
            Self::DciP3 => "dci-p3",
            Self::Rec2020 => "rec2020",
        }
    }

    /// Maps this output color space to the corresponding linear
    /// [`fornax_colour::ColourNode`], or `None` for [`OutputColorSpace::Raw`].
    pub const fn to_colour_node(self) -> Option<ColourNode> {
        match self {
            Self::Raw => None,
            Self::Srgb => Some(ColourNode::LinearRgb(RgbSpace::Srgb)),
            Self::AdobeRgb => Some(ColourNode::LinearRgb(RgbSpace::AdobeRgb)),
            Self::WideGamutRgb => Some(ColourNode::LinearRgb(RgbSpace::AdobeWideGamutRgb)),
            Self::ProPhotoRgb => Some(ColourNode::LinearRgb(RgbSpace::ProPhotoRgb)),
            Self::Xyz => Some(ColourNode::xyz_d50()),
            Self::Aces2065_1 => Some(ColourNode::LinearRgb(RgbSpace::Aces2065_1)),
            Self::AcesCg => Some(ColourNode::LinearRgb(RgbSpace::AcesCg)),
            Self::DciP3 => Some(ColourNode::LinearRgb(RgbSpace::DciP3)),
            Self::Rec2020 => Some(ColourNode::LinearRgb(RgbSpace::Bt2020)),
        }
    }

    /// Builds the [`ConversionPlan`] from D50 CIE XYZ PCS to this output color
    /// space, or `None` for [`OutputColorSpace::Raw`].
    pub fn conversion_plan(self) -> Option<ConversionPlan> {
        self.to_colour_node()
            .and_then(|dst| fornax_colour::plan(&ColourNode::xyz_d50(), &dst).ok())
    }

    /// Formats the conversion route from D50 CIE XYZ PCS to this output color
    /// space in `format`, or `None` for [`OutputColorSpace::Raw`].
    pub fn format_conversion_route(self, format: RouteFormat) -> Option<String> {
        self.conversion_plan().map(|plan| plan.format_route(format))
    }
}

impl fmt::Display for OutputColorSpace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for OutputColorSpace {
    type Err = PostProcessError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "raw" => Ok(Self::Raw),
            "srgb" => Ok(Self::Srgb),
            "adobe-rgb" | "adobergb" => Ok(Self::AdobeRgb),
            "wide-gamut-rgb" | "widegamutrgb" => Ok(Self::WideGamutRgb),
            "prophoto-rgb" | "prophotorgb" => Ok(Self::ProPhotoRgb),
            "xyz" => Ok(Self::Xyz),
            "aces2065-1" | "aces" => Ok(Self::Aces2065_1),
            "acescg" => Ok(Self::AcesCg),
            "dci-p3" | "dcip3" => Ok(Self::DciP3),
            "rec2020" | "bt2020" => Ok(Self::Rec2020),
            _ => Err(PostProcessError::InvalidColorTransform(
                format!("unknown output color space '{value}'").into(),
            )),
        }
    }
}

/// Resolved per-pixel linear color operation (white balance + color matrix).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResolvedColorOp {
    /// Identity (no-op).
    Identity,
    /// Per-channel white-balance gains in camera-native space.
    Gains(Array3),
    /// Fused 3x3 matrix from camera-native RGB to target color space.
    Matrix(Matrix3x3),
}

impl ResolvedColorOp {
    /// Casts this color operation into target float precision `T`.
    pub fn cast<T: RawFloat>(&self) -> Result<CastColorOp<T>, PostProcessError> {
        match *self {
            Self::Identity => Ok(CastColorOp::Identity),
            Self::Gains(gains) => Ok(CastColorOp::Gains(cast_vec3(gains)?)),
            Self::Matrix(matrix) => Ok(CastColorOp::Matrix(cast_matrix(matrix)?)),
        }
    }
}

/// Precision-cast per-pixel color operation ready for hot-loop execution.
#[derive(Debug, Clone, Copy)]
pub enum CastColorOp<T: RawFloat> {
    /// Identity (no-op).
    Identity,
    /// Per-channel white-balance gains.
    Gains([T; 3]),
    /// Fused 3x3 color matrix.
    Matrix([[T; 3]; 3]),
}

impl<T: RawFloat> CastColorOp<T> {
    /// Applies this color operation in place to an interleaved RGB row slice.
    #[inline]
    pub fn apply_row(&self, row: &mut [T]) {
        match *self {
            Self::Identity => {}
            Self::Gains(gains) => {
                if let Some(row_f32) = crate::simd::try_cast_slice_mut::<T, f32>(row) {
                    let g = crate::simd::try_cast_slice::<T, f32>(&gains).unwrap();
                    crate::simd::apply_gains_rgb_f32(row_f32, [g[0], g[1], g[2]]);
                    return;
                }
                if let Some(row_f64) = crate::simd::try_cast_slice_mut::<T, f64>(row) {
                    let g = crate::simd::try_cast_slice::<T, f64>(&gains).unwrap();
                    crate::simd::apply_gains_rgb_f64(row_f64, [g[0], g[1], g[2]]);
                    return;
                }
                for px in row.as_chunks_mut::<3>().0 {
                    px[0] = px[0] * gains[0];
                    px[1] = px[1] * gains[1];
                    px[2] = px[2] * gains[2];
                }
            }
            Self::Matrix(matrix) => {
                if let Some(row_f32) = crate::simd::try_cast_slice_mut::<T, f32>(row) {
                    let m = crate::simd::try_cast_slice::<T, f32>(matrix.as_flattened()).unwrap();
                    crate::simd::apply_matrix_rgb_f32(
                        row_f32,
                        [[m[0], m[1], m[2]], [m[3], m[4], m[5]], [m[6], m[7], m[8]]],
                    );
                    return;
                }
                if let Some(row_f64) = crate::simd::try_cast_slice_mut::<T, f64>(row) {
                    let m = crate::simd::try_cast_slice::<T, f64>(matrix.as_flattened()).unwrap();
                    crate::simd::apply_matrix_rgb_f64(
                        row_f64,
                        [[m[0], m[1], m[2]], [m[3], m[4], m[5]], [m[6], m[7], m[8]]],
                    );
                    return;
                }
                for px in row.as_chunks_mut::<3>().0 {
                    let red = matrix[0][0] * px[0] + matrix[0][1] * px[1] + matrix[0][2] * px[2];
                    let green = matrix[1][0] * px[0] + matrix[1][1] * px[1] + matrix[1][2] * px[2];
                    let blue = matrix[2][0] * px[0] + matrix[2][1] * px[1] + matrix[2][2] * px[2];
                    *px = [red, green, blue];
                }
            }
        }
    }
}

/// Resolves white balance and output color space conversion into one
/// [`ResolvedColorOp`].
pub fn resolve_color_op(
    calibration: &ColorCalibration,
    white: Option<WhiteSpec>,
    output_color: OutputColorSpace,
) -> ResolvedColorOp {
    let transform = match white {
        Some(spec) => calibration.resolve_with(spec),
        None => calibration.resolve(),
    };

    if output_color == OutputColorSpace::Raw {
        if gains_are_identity(&transform.gains) {
            ResolvedColorOp::Identity
        } else {
            ResolvedColorOp::Gains(transform.gains)
        }
    } else {
        ResolvedColorOp::Matrix(mat3_mul(
            &xyz_to_output(output_color),
            &transform.cam_to_xyz_d50,
        ))
    }
}

/// Resolves output color space conversion for camera RGB samples that have
/// **already** been white-balanced (using `cam_to_xyz_d50_post_wb`).
pub fn resolve_post_wb_color_op(
    calibration: &ColorCalibration,
    white: Option<WhiteSpec>,
    output_color: OutputColorSpace,
) -> ResolvedColorOp {
    if output_color == OutputColorSpace::Raw {
        return ResolvedColorOp::Identity;
    }
    let transform = match white {
        Some(spec) => calibration.resolve_with(spec),
        None => calibration.resolve(),
    };
    ResolvedColorOp::Matrix(mat3_mul(
        &xyz_to_output(output_color),
        &transform.cam_to_xyz_d50_post_wb,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostProcessor<T, D>
where
    T: RawFloat,
    D: IDemosaic<T>,
{
    pub demosaic: D,
    pub white_balance: Option<WhiteSpec>,
    pub output_color: OutputColorSpace,
    _mark: PhantomData<T>,
}

impl<T, D> PostProcessor<T, D>
where
    T: RawFloat,
    D: IDemosaic<T>,
{
    /// Creates a post-processor with the given demosaicer, as-shot white
    /// balance, and camera-native [`OutputColorSpace::Raw`].
    pub const fn new(demosaic: D) -> Self {
        Self {
            demosaic,
            white_balance: None,
            output_color: OutputColorSpace::Raw,
            _mark: PhantomData,
        }
    }

    /// Sets the target output color space.
    pub const fn with_output_color(mut self, output_color: OutputColorSpace) -> Self {
        self.output_color = output_color;
        self
    }

    /// Sets an explicit white-balance override.
    pub const fn with_white_balance(mut self, white_balance: WhiteSpec) -> Self {
        self.white_balance = Some(white_balance);
        self
    }
}

impl<T, D, M> IPostProcessor<T, M> for PostProcessor<T, D>
where
    T: RawFloat,
    M: IPostProcessMetadata,
    D: IDemosaic<T>,
{
    fn process(
        &self,
        bayer_image: crate::MonoImage<T>,
        metadata: &M,
    ) -> Result<crate::RgbImage<T>, PostProcessError> {
        let plan = self
            .demosaic
            .demosaic(&bayer_image, metadata.bayer_pattern())?;
        let op = resolve_color_op(
            metadata.color_calibration(),
            self.white_balance,
            self.output_color,
        )
        .cast::<T>()?;

        plan.render_with(|row| op.apply_row(row))
    }
}

impl<T> Default for PostProcessor<T, Demosaic>
where
    T: RawFloat,
{
    fn default() -> Self { Self::new(Demosaic::default()) }
}

// ---------------------------------------------------------------------------
// Output color spaces: XYZ D50 -> linear RGB (via fornax-colour)
// ---------------------------------------------------------------------------

fn xyz_to_output(output_color: OutputColorSpace) -> Matrix3x3 {
    output_color
        .conversion_plan()
        .and_then(|plan| plan.fused_matrix())
        .unwrap_or(IDENTITY_MAT3)
}

fn gains_are_identity(gains: &Array3) -> bool {
    gains.iter().all(|g| (g - 1.0).abs() < f64::EPSILON)
}

fn cast_value<T>(value: f64) -> Result<T, PostProcessError>
where
    T: RawFloat,
{
    num_traits::cast(value).ok_or_else(|| {
        PostProcessError::InvalidColorTransform("color transform exceeds output precision".into())
    })
}

fn cast_vec3<T>(vector: Array3) -> Result<[T; 3], PostProcessError>
where
    T: RawFloat,
{
    Ok([
        cast_value(vector[0])?,
        cast_value(vector[1])?,
        cast_value(vector[2])?,
    ])
}

fn cast_matrix<T>(matrix: Matrix3x3) -> Result<[[T; 3]; 3], PostProcessError>
where
    T: RawFloat,
{
    Ok([
        cast_vec3(matrix[0])?,
        cast_vec3(matrix[1])?,
        cast_vec3(matrix[2])?,
    ])
}

#[cfg(test)]
mod tests {
    use image::math::Rect;

    use super::*;
    use crate::metadata::{
        ColorCalibration, Levels, LightSource, MetadataSource, ProcessMetadata, RawColorMeta,
        RawProfile,
    };
    use crate::{BayerPattern, MonoImage};

    fn d50() -> [f64; 3] { fornax_colour::Illuminant::<f64>::D50.xyz() }

    fn metadata(color: RawColorMeta) -> ProcessMetadata {
        ProcessMetadata {
            active_area: Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            },
            default_crop: Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            },
            levels: Levels {
                black: MonoImage::from_raw(1, 1, vec![0.0]).unwrap(),
                black_delta_h: Vec::new(),
                black_delta_v: Vec::new(),
                white: 1.0,
            },
            bayer_pattern: BayerPattern::RGGB,
            color_calibration: ColorCalibration::new(color),
            wb_source: MetadataSource::Default,
            black_source: MetadataSource::Default,
        }
    }

    /// `as_shot_neutral = [1, 1, 1]` means "no white balance": the camera's
    /// (1, 1, 1) is the scene white. Without it the as-shot white falls back
    /// to an assumed D65, and the pipeline (correctly) balances to that.
    fn single_profile(profile: RawProfile) -> RawColorMeta {
        RawColorMeta {
            as_shot_neutral: Some([1.0; 3]),
            profiles: vec![RawProfile {
                illuminant: Some(LightSource::D65),
                ..profile
            }],
            ..Default::default()
        }
    }

    /// FM = CM = identity: camera RGB is XYZ, so the output is just the
    /// XYZ D50 -> output matrix applied to the camera pixel.
    fn identity_profile() -> RawColorMeta {
        single_profile(RawProfile {
            color_matrix: Some(IDENTITY_MAT3),
            forward_matrix: Some(IDENTITY_MAT3),
            ..Default::default()
        })
    }

    fn processor(output_color: OutputColorSpace) -> PostProcessor<f32, Demosaic> {
        PostProcessor::new(Demosaic::Linear).with_output_color(output_color)
    }

    fn gray() -> MonoImage<f32> { MonoImage::from_raw(8, 8, vec![0.1_f32; 8 * 8]).unwrap() }

    #[test]
    fn default_output_color_is_raw() {
        assert_eq!(
            PostProcessor::<f32, Demosaic>::default().output_color,
            OutputColorSpace::Raw
        );
    }

    #[test]
    fn d50_pcs_maps_to_neutral_in_each_rgb_output_space() {
        let output_spaces = [
            OutputColorSpace::Srgb,
            OutputColorSpace::AdobeRgb,
            OutputColorSpace::WideGamutRgb,
            OutputColorSpace::ProPhotoRgb,
            OutputColorSpace::Aces2065_1,
            OutputColorSpace::AcesCg,
            OutputColorSpace::DciP3,
            OutputColorSpace::Rec2020,
        ];

        for output_color in output_spaces {
            let matrix = xyz_to_output(output_color);
            for (row, expected) in matrix.into_iter().zip([1.0; 3]) {
                let d50 = d50();
                let actual = f64::mul_add(
                    row[0],
                    d50[0],
                    f64::mul_add(row[1], d50[1], row[2] * d50[2]),
                );
                assert!(
                    (actual - expected).abs() < 1.0e-6,
                    "{output_color:?}: {actual}"
                );
            }
        }
    }

    #[test]
    fn raw_output_preserves_demosaicked_camera_rgb() -> mischief::Result<()> {
        let metadata = metadata(single_profile(RawProfile {
            color_matrix: Some([[2.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 4.0]]),
            ..Default::default()
        }));

        let output = processor(OutputColorSpace::Raw).process(gray(), &metadata)?;
        let pixel = output.get_pixel(4, 4);

        assert!((pixel[0] - 0.1).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[1] - 0.1).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[2] - 0.1).abs() < 1.0e-6, "{pixel:?}");
        Ok(())
    }

    #[test]
    fn each_output_color_space_uses_its_xyz_transform() -> mischief::Result<()> {
        let metadata = metadata(identity_profile());
        let cases = [
            (OutputColorSpace::Srgb, [1.0263748, 0.9708271, 1.2481966]),
            (
                OutputColorSpace::AdobeRgb,
                [1.0105528, 0.9708271, 1.2367771],
            ),
            (
                OutputColorSpace::WideGamutRgb,
                [1.0043837, 0.9931675, 1.2264511],
            ),
            (
                OutputColorSpace::ProPhotoRgb,
                [1.039224, 0.9841036, 1.2118128],
            ),
            (OutputColorSpace::Xyz, [1.0, 1.0, 1.0]),
            (
                OutputColorSpace::Aces2065_1,
                [1.0444465, 1.0026578, 1.2133602],
            ),
            (OutputColorSpace::AcesCg, [1.0180256, 0.9784567, 1.2132266]),
            (OutputColorSpace::DciP3, [1.0197702, 0.9737568, 1.224766]),
            (OutputColorSpace::Rec2020, [1.0176925, 0.9778161, 1.2201425]),
        ];

        for (output_color, expected) in cases {
            let output = processor(output_color).process(gray(), &metadata)?;
            let pixel = output.get_pixel(4, 4);
            let expected_from_plan =
                fornax_colour::mat3_mul_vec3(&xyz_to_output(output_color), [0.1, 0.1, 0.1]);

            for (actual, exp) in pixel.0.into_iter().zip(expected_from_plan) {
                assert!(
                    (f64::from(actual) - exp).abs() < 1.0e-6,
                    "{output_color:?}: {pixel:?} vs {expected_from_plan:?}"
                );
            }
            for (actual, exp_ref) in pixel.0.into_iter().zip(expected) {
                assert!(
                    f32::mul_add(exp_ref, -0.1, actual).abs() < 1.0e-3,
                    "{output_color:?}: {pixel:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn output_color_space_prints_mermaid_route_via_fornax_colour() {
        let route = OutputColorSpace::Srgb
            .format_conversion_route(RouteFormat::Mermaid)
            .expect("sRGB has a conversion route");
        assert!(route.starts_with("flowchart LR"));
        assert!(route.contains("CIE XYZ (D50)"));
        assert!(route.contains("Linear sRGB"));
        assert!(
            OutputColorSpace::Raw
                .format_conversion_route(RouteFormat::Mermaid)
                .is_none()
        );
    }

    /// ColorMatrix path: whatever AB/CC/CM are, the neutral must land on the
    /// D50 white (Y = 1), so a gray camera pixel becomes 0.1 * D50.
    #[test]
    fn color_matrix_path_maps_neutral_to_d50() -> mischief::Result<()> {
        let metadata = metadata(single_profile(RawProfile {
            color_matrix: Some(IDENTITY_MAT3),
            camera_calibration: Some([[2.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0, 0.0, 5.0]]),
            ..Default::default()
        }));

        let output = processor(OutputColorSpace::Xyz).process(gray(), &metadata)?;
        let pixel = output.get_pixel(4, 4);

        for (actual, expected) in pixel.0.into_iter().zip(d50()) {
            assert!(
                0.1_f64.mul_add(-expected, f64::from(actual)).abs() < 1.0e-5,
                "{pixel:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn forward_matrix_is_used_when_every_profile_has_one() -> mischief::Result<()> {
        let metadata = metadata(single_profile(RawProfile {
            forward_matrix: Some([[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]]),
            color_matrix: Some([[0.5, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.0, 0.5]]),
            ..Default::default()
        }));

        let output = processor(OutputColorSpace::Xyz).process(gray(), &metadata)?;
        let pixel = output.get_pixel(4, 4);

        assert!((pixel[0] - 0.2).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[1] - 0.2).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[2] - 0.2).abs() < 1.0e-6, "{pixel:?}");
        Ok(())
    }

    /// Maker gains (R, B; G = 1) become a neutral, and the raw output
    /// multiplies every channel by 1 / neutral.
    #[test]
    fn white_balance_multiplies_each_channel_by_its_gain() -> mischief::Result<()> {
        let metadata = metadata(RawColorMeta {
            maker_gains: Some((2.0, 1.5)),
            ..Default::default()
        });

        let output = processor(OutputColorSpace::Raw).process(gray(), &metadata)?;
        let pixel = output.get_pixel(4, 4);

        assert!((pixel[0] - 0.2).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[1] - 0.1).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[2] - 0.15).abs() < 1.0e-6, "{pixel:?}");
        Ok(())
    }

    /// With color output the white balance lives inside the matrix, applied
    /// once: FM = I and neutral (0.5, 1, 0.5) give a diagonal (2, 1, 2).
    #[test]
    fn white_balance_is_applied_once_with_color_output() -> mischief::Result<()> {
        let mut color = identity_profile();
        color.as_shot_neutral = Some([0.5, 1.0, 0.5]);
        let metadata = metadata(color);

        let output = processor(OutputColorSpace::Xyz).process(gray(), &metadata)?;
        let pixel = output.get_pixel(4, 4);

        assert!((pixel[0] - 0.2).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[1] - 0.1).abs() < 1.0e-6, "{pixel:?}");
        assert!((pixel[2] - 0.2).abs() < 1.0e-6, "{pixel:?}");
        Ok(())
    }
}
