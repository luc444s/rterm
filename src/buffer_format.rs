//! Pixel formats used by the Wayland shm backend.

use wayland_client::protocol::wl_shm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BufferFormat {
    Argb8888,
    Rgb565,
}

impl BufferFormat {
    pub(crate) const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Argb8888 => 4,
            Self::Rgb565 => 2,
        }
    }

    pub(crate) const fn wayland(self) -> wl_shm::Format {
        match self {
            Self::Argb8888 => wl_shm::Format::Argb8888,
            Self::Rgb565 => wl_shm::Format::Rgb565,
        }
    }
}
