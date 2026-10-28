#![allow(clippy::collapsible_if, clippy::needless_range_loop)]

#[derive(Clone, Copy, Debug, Default)]
pub struct Wheel {
    pub center: [f64; 3],
    pub radius: f64,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct WheelContactResult {
    pub delta_velocity: [f32; 3],
    pub valid_contact: bool,
}
#[derive(Debug, Default)]
pub struct WheelContactEstimator {
    previous_local: [Wheel; 4],
    previous_remote: [Wheel; 4],
    previous_time: f64,
    has_previous: bool,
    spawn_overlapping: bool,
}
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn scale(a: [f64; 3], x: f64) -> [f64; 3] {
    [a[0] * x, a[1] * x, a[2] * x]
}
fn finite(a: [f64; 3]) -> bool {
    a.iter().all(|x| x.is_finite())
}
fn normal(a: [f64; 3]) -> Option<([f64; 3], f64)> {
    let s = dot(a, a);
    if !s.is_finite() || s <= 1e-8 {
        return None;
    }
    let n = s.sqrt();
    Some((scale(a, 1. / n), n))
}
impl WheelContactEstimator {
    pub fn reset(&mut self) {
        *self = Self {
            previous_time: -1.,
            ..Default::default()
        }
    }
    fn valid(w: &[Wheel; 4]) -> bool {
        w.iter()
            .all(|x| finite(x.center) && x.radius.is_finite() && x.radius > 0. && x.radius <= 1000.)
    }
    fn capture(&mut self, l: [Wheel; 4], r: [Wheel; 4], t: f64) {
        self.previous_local = l;
        self.previous_remote = r;
        self.previous_time = t;
        self.has_previous = true
    }
    fn overlapping(l: &[Wheel; 4], r: &[Wheel; 4]) -> bool {
        l.iter().any(|a| {
            r.iter().any(|b| {
                let d = sub(a.center, b.center);
                dot(d, d) < (a.radius + b.radius).powi(2)
            })
        })
    }
    pub fn update(
        &mut self,
        l: [Wheel; 4],
        r: [Wheel; 4],
        v: [f64; 3],
        t: f64,
        e: bool,
    ) -> WheelContactResult {
        self.update_with_velocities(l, r, [v; 4], t, e)
    }
    pub fn update_with_velocities(
        &mut self,
        l: [Wheel; 4],
        r: [Wheel; 4],
        vel: [[f64; 3]; 4],
        t: f64,
        eligible: bool,
    ) -> WheelContactResult {
        if !eligible
            || !Self::valid(&l)
            || !Self::valid(&r)
            || !t.is_finite()
            || vel.iter().any(|x| !finite(*x))
        {
            self.reset();
            return Default::default();
        }
        if !self.has_previous {
            self.capture(l, r, t);
            self.spawn_overlapping = Self::overlapping(&l, &r);
            return Default::default();
        }
        let dt = t - self.previous_time;
        if !dt.is_finite() || dt <= 0. || dt > 0.2 {
            self.reset();
            return Default::default();
        }
        for i in 0..4 {
            let ls = sub(l[i].center, self.previous_local[i].center);
            let rs = sub(r[i].center, self.previous_remote[i].center);
            if (l[i].radius - self.previous_local[i].radius).abs() > 0.001
                || (r[i].radius - self.previous_remote[i].radius).abs() > 0.001
                || dot(ls, ls) > 2500f64.powi(2)
                || dot(rs, rs) > 2500f64.powi(2)
                || dot(ls, ls).sqrt() / dt > 30000.
                || dot(rs, rs).sqrt() / dt > 30000.
            {
                self.reset();
                return Default::default();
            }
        }
        let mut choice: Option<([f64; 3], f64, usize, usize, bool)> = None;
        let mut earliest = 2.;
        let mut deep = 0.;
        let mut overlapping = false;
        for li in 0..4 {
            for ri in 0..4 {
                let radius = l[li].radius + r[ri].radius;
                let start = sub(
                    self.previous_local[li].center,
                    self.previous_remote[ri].center,
                );
                let relative = sub(
                    sub(l[li].center, self.previous_local[li].center),
                    sub(r[ri].center, self.previous_remote[ri].center),
                );
                let a = dot(relative, relative);
                let b = dot(start, relative);
                let c = dot(start, start) - radius * radius;
                let response = |dir: [f64; 3], pen: f64| {
                    let rv = scale(sub(r[ri].center, self.previous_remote[ri].center), 1. / dt);
                    let closing = -dot(sub(vel[li], rv), dir);
                    closing.is_finite() && closing >= 0. && closing + pen.clamp(0., 30.) * 2. > 1e-6
                };
                if c > 0. && a > 1e-8 {
                    let disc = b * b - a * c;
                    if disc >= 0. {
                        let entry = (-b - disc.sqrt()) / a;
                        if (0. ..=1.).contains(&entry) && entry < earliest {
                            let at = [
                                start[0] + relative[0] * entry,
                                start[1] + relative[1] * entry,
                                start[2] + relative[2] * entry,
                            ];
                            if let Some((n, _)) = normal(at) {
                                if response(n, 0.) {
                                    earliest = entry;
                                    choice = Some((n, 0., li, ri, true));
                                }
                            }
                        }
                    }
                }
                let cur = sub(l[li].center, r[ri].center);
                if dot(cur, cur) < radius * radius {
                    overlapping = true
                }
                if choice.as_ref().is_none_or(|c| !c.4) {
                    if let Some((n, d)) = normal(cur) {
                        let pen = radius - d;
                        if pen > 0. && pen > deep && response(n, pen) {
                            deep = pen;
                            choice = Some((n, pen, li, ri, false));
                        }
                    }
                }
            }
        }
        let suppress =
            self.spawn_overlapping && overlapping && choice.as_ref().is_none_or(|x| !x.4);
        if !overlapping {
            self.spawn_overlapping = false
        }
        let Some((n, pen, li, ri, _)) = choice else {
            self.capture(l, r, t);
            return Default::default();
        };
        if suppress {
            self.capture(l, r, t);
            return Default::default();
        }
        let rv = scale(sub(r[ri].center, self.previous_remote[ri].center), 1. / dt);
        let closing = -dot(sub(vel[li], rv), n);
        self.capture(l, r, t);
        let mag = (closing + pen.clamp(0., 30.) * 2.).min(300.);
        if !mag.is_finite() || mag <= 0. {
            return Default::default();
        }
        WheelContactResult {
            delta_velocity: [
                (n[0] * mag) as f32,
                (n[1] * mag) as f32,
                (n[2] * mag) as f32,
            ],
            valid_contact: true,
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/network/wheel.rs"]
mod tests;
