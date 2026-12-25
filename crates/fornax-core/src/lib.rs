#![deny(unsafe_code)]

mod alias;
pub use alias::{MonoImage, MultiPlaneImage, RgbImage, RgbaImage, UvImage};
pub use image::math::Rect;
