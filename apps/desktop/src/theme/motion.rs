//! GPU-friendly motion curves and spring physics helpers aligned with `DESIGN.md`.
//!
//! Every animation constructed here runs through GPUI's native `AnimationExt` / `SpringAnimation`
//! primitives, which automatically respect `App::reduce_motion()`, stop scheduling frames once
//! settled, and never re-trigger while an element's `ElementId` remains mounted.

use std::f32::consts::TAU;
use std::time::Duration;

use gpui_kit::{Animation, SpringConfig};

/// Tactile micro-interaction duration (`160ms` — focus rings, quick reveals, snap zones).
pub const DURATION_QUICK_MS: u64 = 160;

/// Interactive structural shift duration (`280ms` — sidebar collapse, toast arrival, meter glide).
pub const DURATION_MOVE_MS: u64 = 280;

/// Page and modal arrival glide duration (`160ms` — single-layer GPU reveal).
pub const DURATION_REVEAL_MS: u64 = 160;

/// Convert a perceptual spring `(response_secs, damping_ratio)` into GPUI's physical
/// `(stiffness, damping, mass = 1.0)` [`SpringConfig`].
pub fn spring_from_response(response_secs: f32, damping_ratio: f32) -> SpringConfig {
    let response = response_secs.max(0.01);
    let damping_ratio = damping_ratio.max(0.05);
    let omega = TAU / response;
    let stiffness = omega * omega;
    let damping = 2.0 * damping_ratio * omega;
    SpringConfig::new(stiffness, damping, 1.0)
}

/// Interactive structural spring (`response = 0.28s`, `damping_ratio = 0.86`).
///
/// Used for sidebar collapse/expand (`width <-> 56px`) and layout shifts: taut and responsive
/// without rubbery overshoot.
pub fn spring_move() -> SpringConfig {
    spring_from_response(0.28, 0.86)
}

/// Critically-damped telemetry meter spring (`response = 0.28s`, `damping_ratio = 1.0`).
///
/// Smoothly retargets live Monitor bars (`UsageBar`, `SplitBar`, `CoreTile`, GPU meters, and
/// `ServerCard` mini bars) while preserving velocity across samples and never overshooting `100%`.
pub fn spring_meter() -> SpringConfig {
    spring_from_response(0.28, 1.0)
}

/// Evaluate a standard CSS/CoreAnimation 1D cubic Bézier easing curve defined by its
/// two interior control points `(first_x, first_y)` and `(second_x, second_y)` at `t`.
pub fn cubic_bezier_ease(first_x: f32, first_y: f32, second_x: f32, second_y: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }

    let sample_x = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * first_x + 3.0 * inv * u * u * second_x + u * u * u
    };
    let sample_dx = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * first_x
            + 6.0 * inv * u * (second_x - first_x)
            + 3.0 * u * u * (1.0 - second_x)
    };
    let sample_y = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * first_y + 3.0 * inv * u * u * second_y + u * u * u
    };

    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut u = t;
    for _ in 0..8 {
        let err = sample_x(u) - t;
        if err.abs() < 1e-5 {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dx = sample_dx(u);
        if dx.abs() > 1e-5 {
            let candidate = u - err / dx;
            if candidate > lo && candidate < hi {
                u = candidate;
                continue;
            }
        }
        u = 0.5 * (lo + hi);
    }

    sample_y(u)
}

/// Crisp arrival easing curve matching `cubic-bezier(0.22, 1.0, 0.36, 1.0)`.
pub fn ease_arrival(delta: f32) -> f32 {
    cubic_bezier_ease(0.22, 1.0, 0.36, 1.0, delta)
}

/// One-shot `160ms` arrival animation for page transitions and quick inline panels.
pub fn page_arrival_animation() -> Animation {
    Animation::new(Duration::from_millis(DURATION_REVEAL_MS)).with_easing(ease_arrival)
}

/// One-shot `160ms` entrance animation for floating modals, security dialogs, and Command Palette.
pub fn modal_reveal_animation() -> Animation {
    Animation::new(Duration::from_millis(DURATION_QUICK_MS)).with_easing(ease_arrival)
}

/// One-shot `260ms` upward glide for floating bottom toasts.
pub fn toast_rise_animation() -> Animation {
    Animation::new(Duration::from_millis(260)).with_easing(ease_arrival)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_from_response_recovers_canonical_frequency_and_damping() {
        let cfg = spring_move();
        let (omega, zeta) = cfg.canonical();
        let expected_omega = TAU / 0.28;
        assert!((omega - expected_omega).abs() < 1e-3);
        assert!((zeta - 0.86).abs() < 1e-3);

        let meter = spring_meter();
        let (_, meter_zeta) = meter.canonical();
        assert!((meter_zeta - 1.0).abs() < 1e-3);
    }

    #[test]
    fn arrival_easing_is_bounded_monotonic_and_fast_out() {
        assert_eq!(ease_arrival(0.0), 0.0);
        assert_eq!(ease_arrival(1.0), 1.0);

        let mut prev = 0.0;
        for step in 1..=20 {
            let t = step as f32 / 20.0;
            let y = ease_arrival(t);
            assert!(y >= prev, "ease_arrival must be monotonic at t={t}");
            assert!(y <= 1.0001, "ease_arrival must stay <= 1.0 at t={t}");
            prev = y;
        }
        // Fast ease-out curve should pass 75% progress before halfway through duration.
        assert!(ease_arrival(0.5) > 0.75);
    }
}
