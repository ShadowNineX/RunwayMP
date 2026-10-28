#[derive(Debug)]
pub struct RemoteContact {
    previous: [f64; 3],
    previous_time: f64,
    stable_since: f64,
    enabled: bool,
}
impl Default for RemoteContact {
    fn default() -> Self {
        Self {
            previous: [0.; 3],
            previous_time: -1.,
            stable_since: -1.,
            enabled: false,
        }
    }
}
impl RemoteContact {
    pub fn reset(&mut self) {
        *self = Self {
            previous_time: -1.,
            stable_since: -1.,
            ..Default::default()
        }
    }
    pub fn update(&mut self, remote: [f64; 3], local: [f64; 3], now: f64, eligible: bool) -> bool {
        if !now.is_finite() || remote.iter().chain(local.iter()).any(|v| !v.is_finite()) {
            self.reset();
            return false;
        }
        let step = (0..3)
            .map(|i| (remote[i] - self.previous[i]).powi(2))
            .sum::<f64>();
        let dt = now - self.previous_time;
        let allowed = 18000. * dt + 100.;
        let pdx = self.previous[0] - local[0];
        let pdy = self.previous[1] - local[1];
        let dx = remote[0] - local[0];
        let dy = remote[1] - local[1];
        let correction = step > 200f64.powi(2)
            && pdx * pdx + pdy * pdy > 600f64.powi(2)
            && dx * dx + dy * dy < 120f64.powi(2)
            && (remote[2] - local[2]).abs() < 300.;
        let discontinuity = self.previous_time < 0.
            || dt <= 0.
            || dt > 0.2
            || step > allowed * allowed
            || correction;
        self.previous = remote;
        self.previous_time = now;
        if !eligible || discontinuity {
            self.stable_since = -1.;
            self.enabled = false;
            return false;
        }
        if self.stable_since < 0. {
            self.stable_since = now
        }
        if now - self.stable_since < 0.75 {
            return false;
        }
        let overlap = dx * dx + dy * dy < 600f64.powi(2) && (remote[2] - local[2]).abs() < 300.;
        if !self.enabled && overlap {
            return false;
        }
        self.enabled = true;
        true
    }
}

#[cfg(test)]
#[path = "../../tests/unit/network/contact.rs"]
mod tests;
