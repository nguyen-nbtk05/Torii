//! Framebuffer texture upload helper, `Fit` / `1:1` viewport placement, and exact inverse
//! pointer coordinate mapping for Remote Desktop surfaces.

use std::sync::Arc;

use domain::model::PointerButton;
use domain::{DomainError, DomainResult};
use gpui_kit::{MouseButton, NavigationDirection, RenderImage};
use remote::FrameBuffer;
use smallvec::smallvec;

/// Canvas scaling mode controlling how remote framebuffer pixels map onto the pane viewport.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CanvasScaleMode {
    #[default]
    Fit,
    Native,
}

/// Positioned image rectangle inside the local viewport container in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportPlacement {
    pub origin_x: f32,
    pub origin_y: f32,
    pub rendered_width: f32,
    pub rendered_height: f32,
}

/// Compute aspect-preserved `Fit` letterboxing or unscaled `1:1` (`Native`) pixel placement.
pub fn compute_viewport_placement(
    mode: CanvasScaleMode,
    container_w: f32,
    container_h: f32,
    fb_w: u32,
    fb_h: u32,
) -> ViewportPlacement {
    let fw = (fb_w.max(1)) as f32;
    let fh = (fb_h.max(1)) as f32;
    match mode {
        CanvasScaleMode::Native => ViewportPlacement {
            origin_x: 0.0,
            origin_y: 0.0,
            rendered_width: fw,
            rendered_height: fh,
        },
        CanvasScaleMode::Fit => {
            let cw = container_w.max(1.0);
            let ch = container_h.max(1.0);
            let scale = (cw / fw).min(ch / fh).max(0.0001);
            let rendered_width = (fw * scale).max(1.0);
            let rendered_height = (fh * scale).max(1.0);
            ViewportPlacement {
                origin_x: ((cw - rendered_width) * 0.5).max(0.0),
                origin_y: ((ch - rendered_height) * 0.5).max(0.0),
                rendered_width,
                rendered_height,
            }
        }
    }
}

/// Map local viewport pointer coordinates (incorporating active `1:1` scroll offset when
/// in [`CanvasScaleMode::Native`]) into remote framebuffer coordinates `(x, y)`.
pub fn map_native_scrolled_pointer(
    local_x: f32,
    local_y: f32,
    scroll_offset_x: f32,
    scroll_offset_y: f32,
    placement: ViewportPlacement,
    fb_w: u32,
    fb_h: u32,
) -> Option<(u32, u32)> {
    // `ScrollHandle::offset()` is negative when scrolled down/right, shifting viewport coordinates
    // deeper into the scrolled content canvas.
    let content_x = local_x - scroll_offset_x;
    let content_y = local_y - scroll_offset_y;
    map_pointer_to_remote(content_x, content_y, placement, fb_w, fb_h)
}

/// Accumulate fractional wheel deltas (touchpad pixel streams or fractional line counts) into
/// discrete integer scroll steps without losing sub-unit increments.
pub fn accumulate_scroll_delta(
    remainder_x: &mut f32,
    remainder_y: &mut f32,
    raw_dx: f32,
    raw_dy: f32,
) -> (i32, i32) {
    *remainder_x += raw_dx;
    *remainder_y += raw_dy;
    let step_x = remainder_x.trunc() as i32;
    let step_y = remainder_y.trunc() as i32;
    *remainder_x -= step_x as f32;
    *remainder_y -= step_y as f32;
    (step_x, step_y)
}

/// Map local pointer coordinates relative to the viewport top-left into remote framebuffer
/// pixel coordinates `(x, y)`, returning `None` for points in empty letterbox margins.
pub fn map_pointer_to_remote(
    local_x: f32,
    local_y: f32,
    placement: ViewportPlacement,
    fb_w: u32,
    fb_h: u32,
) -> Option<(u32, u32)> {
    if fb_w == 0 || fb_h == 0 || placement.rendered_width <= 0.0 || placement.rendered_height <= 0.0
    {
        return None;
    }
    let rel_x = local_x - placement.origin_x;
    let rel_y = local_y - placement.origin_y;
    if rel_x < 0.0
        || rel_y < 0.0
        || rel_x >= placement.rendered_width
        || rel_y >= placement.rendered_height
    {
        return None;
    }
    let remote_x = ((f64::from(rel_x) * f64::from(fb_w)) / f64::from(placement.rendered_width))
        .floor()
        .clamp(0.0, f64::from(fb_w - 1)) as u32;
    let remote_y = ((f64::from(rel_y) * f64::from(fb_h)) / f64::from(placement.rendered_height))
        .floor()
        .clamp(0.0, f64::from(fb_h - 1)) as u32;
    Some((remote_x, remote_y))
}

/// Convert a validated `Bgra8` [`FrameBuffer`] into a cached GPUI [`RenderImage`].
///
/// GPUI's `RenderImage` directly interprets `image::RgbaImage` backing bytes as `BGRA8`.
pub fn frame_to_render_image(frame: FrameBuffer) -> DomainResult<Arc<RenderImage>> {
    frame.validate()?;
    let width = frame.width;
    let height = frame.height;
    let rgba = image::RgbaImage::from_raw(width, height, frame.bgra).ok_or_else(|| {
        DomainError::RemoteDesktopProtocol(format!(
            "failed to construct {width}x{height} BGRA image buffer"
        ))
    })?;
    Ok(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        rgba
    )])))
}

/// Translate GPUI [`MouseButton`] into domain [`PointerButton`].
pub fn map_gpui_mouse_button(button: MouseButton) -> Option<PointerButton> {
    match button {
        MouseButton::Left => Some(PointerButton::Left),
        MouseButton::Middle => Some(PointerButton::Middle),
        MouseButton::Right => Some(PointerButton::Right),
        MouseButton::Navigate(NavigationDirection::Back) => Some(PointerButton::Back),
        MouseButton::Navigate(NavigationDirection::Forward) => Some(PointerButton::Forward),
    }
}

#[cfg(test)]
mod tests {
    use domain::model::FramebufferFormat;

    use super::*;

    #[test]
    fn fit_mode_letterbox_and_pillarbox_inverse_pointer_mapping() {
        // 16:10 framebuffer (1280x800) inside a wider 1920x800 viewport -> side margins 320px each.
        let wide = compute_viewport_placement(CanvasScaleMode::Fit, 1920.0, 800.0, 1280, 800);
        assert!((wide.origin_x - 320.0).abs() < 0.01);
        assert!(wide.origin_y.abs() < 0.01);
        assert!((wide.rendered_width - 1280.0).abs() < 0.01);
        assert!((wide.rendered_height - 800.0).abs() < 0.01);

        assert_eq!(map_pointer_to_remote(100.0, 400.0, wide, 1280, 800), None);
        assert_eq!(
            map_pointer_to_remote(320.0, 0.0, wide, 1280, 800),
            Some((0, 0))
        );
        assert_eq!(
            map_pointer_to_remote(960.0, 400.0, wide, 1280, 800),
            Some((640, 400))
        );
        assert_eq!(
            map_pointer_to_remote(1599.9, 799.9, wide, 1280, 800),
            Some((1279, 799))
        );

        // Tall 800x1000 viewport for 800x400 framebuffer -> top/bottom bars 300px each.
        let tall = compute_viewport_placement(CanvasScaleMode::Fit, 800.0, 1000.0, 800, 400);
        assert!((tall.origin_y - 300.0).abs() < 0.01);
        assert_eq!(map_pointer_to_remote(400.0, 150.0, tall, 800, 400), None);
        assert_eq!(
            map_pointer_to_remote(400.0, 500.0, tall, 800, 400),
            Some((400, 200))
        );
    }

    #[test]
    fn native_mode_preserves_one_to_one_pixels_and_builds_render_image() {
        let placement =
            compute_viewport_placement(CanvasScaleMode::Native, 640.0, 480.0, 1920, 1080);
        assert_eq!(placement.origin_x, 0.0);
        assert_eq!(placement.origin_y, 0.0);
        assert_eq!(placement.rendered_width, 1920.0);
        assert_eq!(placement.rendered_height, 1080.0);
        assert_eq!(
            map_pointer_to_remote(1500.5, 900.5, placement, 1920, 1080),
            Some((1500, 900))
        );

        let image = frame_to_render_image(FrameBuffer {
            width: 2,
            height: 2,
            format: FramebufferFormat::Bgra8,
            bgra: vec![0xAA; 16],
            generation: 1,
            dirty_rect: None,
        })
        .expect("build RenderImage");
        assert_eq!(image.size(0).width.0, 2);
        assert_eq!(image.size(0).height.0, 2);
    }

    #[test]
    fn native_scroll_offset_and_fractional_wheel_deltas_accumulate_accurately() {
        let placement =
            compute_viewport_placement(CanvasScaleMode::Native, 640.0, 480.0, 1920, 1080);
        // Viewport scrolled right by 500px and down by 300px => GPUI ScrollHandle offset is (-500, -300).
        assert_eq!(
            map_native_scrolled_pointer(100.0, 50.0, -500.0, -300.0, placement, 1920, 1080),
            Some((600, 350))
        );

        let mut rem_x = 0.0;
        let mut rem_y = 0.0;
        assert_eq!(
            accumulate_scroll_delta(&mut rem_x, &mut rem_y, 0.0, 0.25),
            (0, 0)
        );
        assert_eq!(
            accumulate_scroll_delta(&mut rem_x, &mut rem_y, 0.0, 0.25),
            (0, 0)
        );
        assert_eq!(
            accumulate_scroll_delta(&mut rem_x, &mut rem_y, 0.0, 0.25),
            (0, 0)
        );
        assert_eq!(
            accumulate_scroll_delta(&mut rem_x, &mut rem_y, 0.0, 0.25),
            (0, 1)
        );
        assert!((rem_y).abs() < 1e-6);

        assert_eq!(
            accumulate_scroll_delta(&mut rem_x, &mut rem_y, -1.5, 0.75),
            (-1, 0)
        );
        assert_eq!(
            accumulate_scroll_delta(&mut rem_x, &mut rem_y, -0.5, 0.25),
            (-1, 1)
        );
    }
}
