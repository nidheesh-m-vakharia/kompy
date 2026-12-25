//! Media IO: still images, and export through ffmpeg.

pub mod encode;
pub mod still;

pub use still::{Pixels, Transfer};
