mod bench;
pub mod canon_crx_audit;
mod dirs;

use std::ops::Deref;
use std::path::Path;

pub use bench::*;
pub use dirs::*;
use generic_num::num;
use image::{ImageBuffer, Pixel, PixelWithColorType, Primitive as ImagePrimitive};
use mischief::{IntoMischief, WrapErr};
use num_traits::Float;

pub fn setup() { clerk::init_log_with_level(clerk::LevelFilter::TRACE); }

pub fn save_image<T, P, Q, C>(
    image: &ImageBuffer<P, C>,
    path: &Path,
    scale: T,
) -> mischief::Result<()>
where
    T: ImagePrimitive + Float,
    P: Pixel<Subpixel = T>,
    Q: Pixel<Subpixel = u16> + PixelWithColorType,
    C: Deref<Target = [P::Subpixel]>,
    ImageBuffer<Q, Vec<u16>>: image::GenericImageView,
{
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .into_mischief()
            .wrap_err_with(|| format!("failed to create directory {}", parent.display()))?;
    }
    let (width, height) = image.dimensions();
    ImageBuffer::<Q, Vec<u16>>::from_raw(
        width,
        height,
        image
            .as_raw()
            .iter()
            .map(|p| {
                (*p * scale)
                    .round()
                    .min(num!(u16::MAX))
                    .max(num!(0))
                    .to_u16()
                    .unwrap()
            })
            .collect(),
    )
    .ok_or_else(|| {
        mischief::mischief!(
            "f32 plane dimensions {}x{} are inconsistent",
            width,
            height,
            code = "fornax::devtool::invalid_dimensions"
        )
    })?
    .save(path)
    .into_mischief()
    .wrap_err_with(|| format!("failed to save image {}", path.display()))?;
    Ok(())
}
