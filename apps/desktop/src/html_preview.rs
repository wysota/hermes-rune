//! Static HTML preview (HER-173), drawn by Blitz on the CPU.
//!
//! Blitz parses, styles and lays out the document and paints it into RGBA pixels. The result is a
//! picture: no JavaScript runs, nothing is fetched (no network provider, no base URL), and links,
//! forms and scripts are not active. The page is composited onto white, so transparent pages keep a
//! readable background.

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};

/// Largest HTML source the preview accepts; bigger files are refused before parsing.
pub const MAX_HTML_BYTES: usize = 512 * 1024;
/// Largest edge of a rendered page, in pixels.
pub const MAX_EDGE: u32 = 2048;
/// Width of the sidebar preview: a sidebar-sized page stays readable without scrolling.
pub const PREVIEW_WIDTH: u32 = 400;
/// Height of the sidebar preview: only the first part of a long page is drawn.
pub const PREVIEW_HEIGHT: u32 = 1200;

/// A rendered page as opaque RGBA8 pixels, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Renders `html` at `width` x `height` (clamped to [`MAX_EDGE`]). Returns a readable error for an
/// oversized source or a render that produced no pixels.
pub fn render_static_html(html: &str, width: u32, height: u32) -> Result<RenderedPage, String> {
    if html.len() > MAX_HTML_BYTES {
        return Err(format!(
            "The HTML is larger than the {} KiB preview limit.",
            MAX_HTML_BYTES / 1024
        ));
    }
    let width = width.clamp(1, MAX_EDGE);
    let height = height.clamp(1, MAX_EDGE);
    let config = DocumentConfig {
        viewport: Some(Viewport::new(width, height, 1.0, ColorScheme::Light)),
        ..DocumentConfig::default()
    };
    let mut doc = HtmlDocument::from_html(html, config).into_inner();
    doc.resolve_at_time_origin();

    let mut renderer = <VelloCpuImageRenderer as ImageRenderer>::new(width, height);
    let mut premultiplied = Vec::new();
    renderer.render_to_vec(
        |painter| blitz_paint::paint_scene(painter, &mut doc, 1.0, width, height, 0, 0),
        &mut premultiplied,
    );
    let expected = width as usize * height as usize * 4;
    if premultiplied.len() != expected {
        return Err("The preview renderer returned no pixels.".to_owned());
    }
    Ok(RenderedPage {
        width,
        height,
        rgba: composite_on_white(&premultiplied),
    })
}

/// Premultiplied RGBA over a white backdrop: `c + (255 - a)` per colour channel, opaque alpha.
fn composite_on_white(premultiplied: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(premultiplied.len());
    for pixel in premultiplied.as_chunks::<4>().0 {
        let inverse = 255 - pixel[3];
        out.push(pixel[0].saturating_add(inverse));
        out.push(pixel[1].saturating_add(inverse));
        out.push(pixel[2].saturating_add(inverse));
        out.push(255);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(page: &RenderedPage, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * page.width + x) * 4) as usize;
        [
            page.rgba[at],
            page.rgba[at + 1],
            page.rgba[at + 2],
            page.rgba[at + 3],
        ]
    }

    #[test]
    fn a_red_background_paints_red_and_the_page_is_opaque() {
        let page = render_static_html(
            // The red is on a div: a body background would paint the whole canvas (CSS propagation).
            r#"<html><body style="margin:0"><div style="background:#ff0000;width:100px;height:60px"></div></body></html>"#,
            120,
            80,
        )
        .expect("render");
        assert_eq!((page.width, page.height), (120, 80));
        assert_eq!(pixel(&page, 10, 10)[0], 255, "red background must paint");
        assert_eq!(pixel(&page, 10, 10)[1], 0);
        assert_eq!(pixel(&page, 10, 10)[3], 255, "output is opaque");
        // Outside the box the page is white, not transparent.
        assert_eq!(pixel(&page, 110, 75), [255, 255, 255, 255]);
    }

    #[test]
    fn scripts_do_not_run_and_do_not_fail_the_render() {
        let page = render_static_html(
            r#"<body style="margin:0;background:#00ff00;width:50px;height:50px"><script>document.body.style.background='#0000ff'</script></body>"#,
            60,
            60,
        )
        .expect("render");
        assert_eq!(
            pixel(&page, 5, 5),
            [0, 255, 0, 255],
            "the script must not change the page"
        );
    }

    #[test]
    fn an_oversized_source_is_refused_before_parsing() {
        let html = "x".repeat(MAX_HTML_BYTES + 1);
        let error = render_static_html(&html, 100, 100).unwrap_err();
        assert!(error.contains("preview limit"), "{error}");
    }

    #[test]
    fn requested_size_is_clamped_to_the_maximum_edge() {
        let page = render_static_html("<p>hi</p>", 10_000, 0).expect("render");
        assert_eq!((page.width, page.height), (MAX_EDGE, 1));
    }
}
