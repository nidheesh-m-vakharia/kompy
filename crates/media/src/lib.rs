//! Media IO: still images, and video decode through ffmpeg.

pub mod still;
pub mod video;

pub use still::{Pixels, Transfer};
