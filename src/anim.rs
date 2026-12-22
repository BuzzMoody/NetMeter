//! Tiny animation helpers. Everything is frame-rate independent.

/// Exponential approach ("critically damped feel" without overshoot).
/// Returns `true` while still moving.
pub fn approach(v: &mut f32, target: f32, dt: f32, tau: f32) -> bool {
    approach_eps(v, target, dt, tau, 0.002)
}

/// Like `approach`, but snaps once within `eps` (lets callers stop animating as soon
/// as the remaining difference can no longer be seen).
pub fn approach_eps(v: &mut f32, target: f32, dt: f32, tau: f32, eps: f32) -> bool {
    let k = 1.0 - (-dt / tau).exp();
    *v += (target - *v) * k;
    if (target - *v).abs() < eps {
        *v = target;
        false
    } else {
        true
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

pub fn ease_in_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
