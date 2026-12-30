//! GPU-friendly motion curves, spring physics helpers, and deterministic 30 FPS Home backdrop
//! kinematics aligned with `DESIGN.md`.
//!
//! Every animation constructed here runs through GPUI's native `AnimationExt` / `SpringAnimation`
//! primitives, which automatically respect `App::reduce_motion()`, stop scheduling frames once
//! settled, and never re-trigger while an element's `ElementId` remains mounted.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use gpui_kit::{Animation, SpringConfig, linear};

/// Tactile micro-interaction duration (`160ms` — focus rings, quick reveals, snap zones).
pub const DURATION_QUICK_MS: u64 = 160;

/// Interactive structural shift duration (`280ms` — sidebar collapse, toast arrival, meter glide).
pub const DURATION_MOVE_MS: u64 = 280;

/// Page and modal arrival glide duration (`160ms` — single-layer GPU reveal).
pub const DURATION_REVEAL_MS: u64 = 160;

/// Maximum frame rate for the drifting ambient starfield on the empty Home backdrop.
pub const HOME_BACKDROP_MAX_FPS: f32 = 60.0;

/// Seamless loop duration in seconds for the empty Home drifting backdrop.
///
/// Every star period (`20`, `24`, `30`, `36` s) divides `720.0` cleanly with zero remainder,
/// eliminating wrap seams.
pub const HOME_BACKDROP_LOOP_SECS: f32 = 720.0;

/// Number of soft drifting accent dots rendered on the empty Home backdrop.
pub const HOME_STAR_COUNT: usize = 18;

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
/// Used for sidebar collapse/expand (`196px <-> 56px`) and layout shifts: taut and responsive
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

/// One-shot `260ms` upward glide for the floating Closed Tab Undo toast.
pub fn toast_rise_animation() -> Animation {
    Animation::new(Duration::from_millis(260)).with_easing(ease_arrival)
}

/// Seamless `30 FPS` repeating clock animation for the empty Home drifting dots.
pub fn home_backdrop_animation() -> Animation {
    Animation::new(Duration::from_secs_f32(HOME_BACKDROP_LOOP_SECS))
        .repeat()
        .with_easing(linear)
        .with_max_fps(HOME_BACKDROP_MAX_FPS)
}

/// Static parameters for one ambient drifting dot on the empty Home backdrop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftingStar {
    pub angle_rad: f32,
    pub period_secs: f32,
    pub phase_secs: f32,
    pub reach_scale: f32,
    pub base_diameter_px: f32,
    pub peak_opacity: f32,
}

/// Evaluated screen-space geometry for one drifting dot at a given timestamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarFrame {
    pub center_x: f32,
    pub center_y: f32,
    pub diameter_px: f32,
    pub opacity: f32,
}

/// Deterministic 32-bit SplitMix hash mapped to `[0.0, 1.0)` so star angles, phases, sizes,
/// and opacities are uncorrelated (no spiral arms or grid alignment).
fn hash_unit(seed: u32) -> f32 {
    let mut z = seed.wrapping_add(0x9E37_79B9);
    z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
    z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
    z ^= z >> 16;
    (z >> 8) as f32 / ((1u32 << 24) as f32)
}

/// Deterministic 18-dot starfield with stratified uncorrelated angles whose radial periods
/// all divide [`HOME_BACKDROP_LOOP_SECS`].
pub fn home_backdrop_stars() -> [DriftingStar; HOME_STAR_COUNT] {
    const PERIODS: [f32; 4] = [20.0, 24.0, 30.0, 36.0];

    std::array::from_fn(|idx| {
        let base = (idx as u32).wrapping_mul(5);
        // Stratified angular sectors with uncorrelated jitter avoid both clumping and spirals.
        let sector = (idx as f32 + 0.15 + hash_unit(base) * 0.70) / HOME_STAR_COUNT as f32;
        let period_secs = PERIODS[idx % PERIODS.len()];
        let phase_unit = hash_unit(base + 1);
        let reach_unit = hash_unit(base + 2);
        let size_unit = hash_unit(base + 3);
        let alpha_unit = hash_unit(base + 4);
        DriftingStar {
            angle_rad: (sector * TAU).rem_euclid(TAU),
            period_secs,
            phase_secs: phase_unit * period_secs,
            reach_scale: 0.72 + reach_unit * 0.28,
            base_diameter_px: 2.4 + size_unit * 2.4,
            peak_opacity: 0.55 + alpha_unit * 0.35,
        }
    })
}

/// Compute screen-space position, diameter, and opacity of `star` gliding smoothly outward in a
/// pure straight radial ray from behind the centered Home emblem at loop time `time_secs`.
pub fn evaluate_star_frame(
    star: DriftingStar,
    width: f32,
    height: f32,
    time_secs: f32,
) -> StarFrame {
    let center_x = width * 0.5;
    let center_y = height * 0.42;
    let reach = width.hypot(height) * 0.5;

    let progress = ((time_secs + star.phase_secs) / star.period_secs).rem_euclid(1.0);
    let distance = 58.0 + progress * reach * star.reach_scale;
    let diameter_px = star.base_diameter_px * (1.0 + progress * 0.35);
    let opacity = (progress * PI).sin().clamp(0.0, 1.0) * star.peak_opacity;

    StarFrame {
        center_x: center_x + star.angle_rad.cos() * distance,
        center_y: center_y + star.angle_rad.sin() * distance,
        diameter_px,
        opacity,
    }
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

    #[test]
    fn home_backdrop_starfield_loops_seamlessly_across_full_cycle() {
        let stars = home_backdrop_stars();
        assert_eq!(stars.len(), HOME_STAR_COUNT);

        for star in stars {
            assert!((20.0..=36.0).contains(&star.period_secs));
            assert!((2.4..=4.8).contains(&star.base_diameter_px));
            assert!((0.55..=0.90).contains(&star.peak_opacity));

            let at_start = evaluate_star_frame(star, 1040.0, 660.0, 0.0);
            let at_wrap = evaluate_star_frame(star, 1040.0, 660.0, HOME_BACKDROP_LOOP_SECS);
            assert!((at_start.center_x - at_wrap.center_x).abs() < 1e-2);
            assert!((at_start.center_y - at_wrap.center_y).abs() < 1e-2);
            assert!((at_start.diameter_px - at_wrap.diameter_px).abs() < 1e-2);
            assert!((at_start.opacity - at_wrap.opacity).abs() < 1e-2);
            assert!((0.0..=1.0).contains(&at_start.opacity));

            // Verify pure straight radial drift (zero spiral curvature) via 2D cross product.
            let early = evaluate_star_frame(star, 1040.0, 660.0, 1.0);
            let later = evaluate_star_frame(star, 1040.0, 660.0, 2.0);
            let origin_x = 1040.0 * 0.5;
            let origin_y = 660.0 * 0.42;
            let early_dx = early.center_x - origin_x;
            let early_dy = early.center_y - origin_y;
            let later_dx = later.center_x - origin_x;
            let later_dy = later.center_y - origin_y;
            let cross = (early_dx * later_dy - early_dy * later_dx).abs();
            let norm = early_dx.hypot(early_dy) * later_dx.hypot(later_dy);
            let sin_delta = cross / norm.max(1.0);
            assert!(
                sin_delta < 1e-4,
                "star trajectory must stay purely radial without spiral curvature (sin_delta={sin_delta})"
            );
        }
    }
}
