//! Motion system. GPUI styles (`hover`, `active`) switch instantly and a
//! frame is only drawn on demand, so transitions live here: a tween registry
//! keyed by element id. A render asks `animate(id, tag, target, dur)` for the
//! current value and the registry moves it toward `target` with ease-out.
//! While any tween is running it raises a flag; the root view then asks for
//! one more frame. A finished tween costs nothing, so an idle window never
//! redraws.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Div, ElementId, Stateful, StatefulInteractiveElement as _};
use gpui::{Hsla, Rgba, Window};

use super::theme;

struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    dur: Duration,
}

impl Tween {
    fn value(&self, now: Instant) -> (f32, bool) {
        let t = (now - self.start).as_secs_f32() / self.dur.as_secs_f32().max(1e-3);
        if t >= 1.0 {
            (self.to, false)
        } else {
            (self.from + (self.to - self.from) * ease_out(t), true)
        }
    }
}

/// State of an exponentially approaching value.
struct Chase {
    value: f32,
    at: Instant,
}

#[derive(Default)]
struct Registry {
    chases: HashMap<ElementId, Chase>,
    tweens: HashMap<ElementId, Tween>,
    hovered: HashSet<ElementId>,
    active: bool,
}

thread_local! {
    static REG: RefCell<Registry> = RefCell::new(Registry::default());
}

/// Cubic ease-out.
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Quadratic ease-in-out.
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        2.0 * t * t
    } else {
        1.0 - (2.0 - 2.0 * t).powi(2) / 2.0
    }
}

fn child_id(id: &ElementId, tag: &'static str) -> ElementId {
    ElementId::NamedChild(Arc::new(id.clone()), tag.into())
}

/// Current value of the tween `(id, tag)` heading to `target`. A tween seen
/// for the first time starts at its target, so mounting never animates.
pub fn animate(id: &ElementId, tag: &'static str, target: f32, dur: Duration) -> f32 {
    let key = child_id(id, tag);
    let now = Instant::now();
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let tween = r.tweens.entry(key).or_insert(Tween {
            from: target,
            to: target,
            start: now,
            dur,
        });
        if (tween.to - target).abs() > f32::EPSILON {
            let (current, _) = tween.value(now);
            *tween = Tween {
                from: current,
                to: target,
                start: now,
                dur,
            };
        }
        let (value, running) = tween.value(now);
        if running {
            r.active = true;
        }
        value
    })
}

/// Value of `(id, tag)` chasing `target` exponentially: each frame closes a
/// share of the remaining gap, so a stream of target updates never restarts
/// or stalls the motion. `tau` is the time constant (about a third of the
/// time to settle). Starts at the target; requests frames only while moving.
pub fn chase(id: &ElementId, tag: &'static str, target: f32, tau: Duration) -> f32 {
    let key = child_id(id, tag);
    let now = Instant::now();
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let c = r.chases.entry(key).or_insert(Chase {
            value: target,
            at: now,
        });
        let dt = (now - c.at).as_secs_f32().min(0.25);
        c.at = now;
        let k = 1.0 - (-dt / tau.as_secs_f32().max(1e-3)).exp();
        c.value += (target - c.value) * k;
        if (target - c.value).abs() < 0.05 {
            c.value = target;
            c.value
        } else {
            let v = c.value;
            r.active = true;
            v
        }
    })
}

/// True once if a tween ran since the last call; the caller then requests
/// another frame.
pub fn take_active() -> bool {
    REG.with(|r| std::mem::take(&mut r.borrow_mut().active))
}

/// Request a frame in the current view if a tween is running.
pub fn drive(window: &Window) {
    if take_active() {
        window.request_animation_frame();
    }
}

pub fn set_hovered(id: &ElementId, hovered: bool) {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        if hovered {
            r.hovered.insert(id.clone());
        } else {
            r.hovered.remove(id);
        }
    });
}

/// Forget hover state after the UI under the mouse was replaced: GPUI does
/// not report "mouse left" for elements that vanish.
pub fn clear_hover() {
    REG.with(|r| r.borrow_mut().hovered.clear());
}

/// Smoothed hover amount, 0 to 1.
pub fn hover_amount(id: &ElementId) -> f32 {
    let hovered = REG.with(|r| r.borrow().hovered.contains(id));
    animate(
        id,
        "hover",
        f32::from(u8::from(hovered)),
        theme::MOTION_FAST,
    )
}

/// Linear blend of two colours, correct for transparent endpoints.
pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let (a, b): (Rgba, Rgba) = (a.into(), b.into());
    let alpha = a.a + (b.a - a.a) * t;
    if alpha <= 0.0 {
        return Hsla::from(Rgba { a: 0.0, ..b });
    }
    let channel = |x: f32, y: f32, ax: f32, ay: f32| (x * ax * (1.0 - t) + y * ay * t) / alpha;
    Hsla::from(Rgba {
        r: channel(a.r, b.r, a.a, b.a),
        g: channel(a.g, b.g, a.a, b.a),
        b: channel(a.b, b.b, a.a, b.a),
        a: alpha,
    })
}

/// Hover-fading background for interactive divs.
pub trait HoverFade: Sized {
    /// Fades the background from `base` to `hover` while the mouse is over
    /// the element. Pressed styling stays instant (`.active`).
    fn fade_bg(self, id: &ElementId, base: Hsla, hover: Hsla) -> Self;
    /// Reports hover to the registry without changing any style.
    fn track_hover(self, id: &ElementId) -> Self;
}

impl HoverFade for Stateful<Div> {
    fn fade_bg(self, id: &ElementId, base: Hsla, hover: Hsla) -> Self {
        use gpui::Styled;
        let bg = mix(base, hover, hover_amount(id));
        self.track_hover(id).bg(bg)
    }

    fn track_hover(self, id: &ElementId) -> Self {
        let id = id.clone();
        self.on_hover(move |hovered, window, _| {
            set_hovered(&id, *hovered);
            window.refresh();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_endpoints() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn chase_starts_at_target_and_approaches() {
        let id = ElementId::from("c-test");
        assert_eq!(chase(&id, "x", 10.0, Duration::from_millis(100)), 10.0);
        let v = chase(&id, "x", 50.0, Duration::from_millis(100));
        assert!((10.0..50.0).contains(&v));
        assert!(take_active());
    }

    #[test]
    fn mix_keeps_colour_across_transparent() {
        let clear = gpui::transparent_black();
        let white = theme::white(0.5);
        let m = mix(clear, white, 0.5);
        assert!((m.l - 1.0).abs() < 1e-3);
        assert!((m.a - 0.25).abs() < 1e-3);
    }

    #[test]
    fn tween_starts_at_target_then_moves() {
        let id = ElementId::from("t-test");
        assert_eq!(animate(&id, "x", 1.0, Duration::from_secs(10)), 1.0);
        let v = animate(&id, "x", 0.0, Duration::from_secs(10));
        assert!(v <= 1.0 && v > 0.9);
        assert!(take_active());
    }
}
