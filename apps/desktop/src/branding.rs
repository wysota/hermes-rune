//! Embedded Hermes Rune brand artwork: window/app icon and the sidebar logo.
//!
//! The original 2000×2000 source JPEGs live in `assets/icons/source/`; the PNGs decoded here are
//! generated from them by `scripts/gen-icons.py`.

use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;

use rune::{ImageLimits, Pixels};

const LOGO_PNG: &[u8] = include_bytes!("../assets/icons/logo-64.png");
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/icons/linux/256.png");

/// Set the application/window icon before Rune opens its first window.
pub fn install_window_icon() {
    if let Err(error) = rune::set_app_icon(WINDOW_ICON_PNG.to_vec()) {
        eprintln!("hermes-rune: window icon unavailable: {error}");
    }
}

/// The sidebar logo, decoded once from the embedded simplified mark.
pub fn logo_pixels() -> &'static Pixels {
    static LOGO: OnceLock<Pixels> = OnceLock::new();
    LOGO.get_or_init(|| {
        let (width, height, rgba) = block_on(rune::decode_rgba_scaled(
            LOGO_PNG.to_vec(),
            64,
            ImageLimits::default(),
        ))
        .expect("embedded logo PNG decodes");
        Pixels::from_rgba(width, height, rgba)
    })
}

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_logo_decodes_to_the_expected_square() {
        let pixels = logo_pixels();
        assert_eq!(pixels.size(), (64, 64));
        let rgba = pixels.rgba();
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert!(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] > 180 && px[1] > 120 && px[2] < 130),
            "gold artwork missing from decoded logo"
        );
    }

    #[test]
    fn embedded_window_icon_is_a_valid_256px_png() {
        let icon = rune::TrayIcon::from_png(WINDOW_ICON_PNG).expect("window icon PNG decodes");
        assert_eq!((icon.width, icon.height), (256, 256));
    }
}
