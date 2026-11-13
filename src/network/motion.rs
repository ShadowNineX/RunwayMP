use crate::protocol::{PlayerPacket, VehicleAnimation};
use std::collections::VecDeque;
#[derive(Clone, Debug, PartialEq)]
pub struct RemotePose {
    pub position: [f64; 3],
    pub rotation: [f64; 3],
    pub progress: f32,
    pub animation: VehicleAnimation,
    pub camera: Option<RemoteCamera>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RemoteCamera {
    pub position: [f64; 3],
    pub rotation: [f32; 3],
    pub fov: f32,
}
impl Default for RemotePose {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            rotation: [0.; 3],
            progress: -1.,
            animation: VehicleAnimation::default(),
            camera: None,
        }
    }
}
#[derive(Clone, Debug)]
struct Sample {
    time: f64,
    pose: RemotePose,
}
#[derive(Debug, Default)]
pub struct RemoteMotion {
    samples: VecDeque<Sample>,
    identity: Option<(u32, u32, u32, u32)>,
}
impl RemoteMotion {
    pub const DELAY: f64 = 0.1;
    pub fn push(&mut self, p: &PlayerPacket, at: f64) {
        let identity = (p.player_id, p.map_epoch, p.round_id, p.spawn_generation);
        if self.identity != Some(identity) {
            // Interpolate only snapshots from the same map and authorized life.
            // A short respawn must snap even below the teleport threshold.
            self.samples.clear();
            self.identity = Some(identity);
        }
        let pose = RemotePose {
            position: [
                p.origin_x as f64 + p.pos_x as f64,
                p.origin_y as f64 + p.pos_y as f64,
                p.origin_z as f64 + p.pos_z as f64,
            ],
            rotation: [p.pitch as f64, p.yaw as f64, p.roll as f64],
            progress: p.progress,
            animation: p.animation,
            camera: p.camera.map(|camera| RemoteCamera {
                position: [
                    f64::from(p.origin_x) + f64::from(camera.location.x),
                    f64::from(p.origin_y) + f64::from(camera.location.y),
                    f64::from(p.origin_z) + f64::from(camera.location.z),
                ],
                rotation: [
                    camera.rotation.pitch,
                    camera.rotation.yaw,
                    camera.rotation.roll,
                ],
                fov: camera.fov,
            }),
        };
        if let Some(last) = self.samples.back_mut() {
            let d = (0..3)
                .map(|i| (pose.position[i] - last.pose.position[i]).powi(2))
                .sum::<f64>();
            if d > 2500f64.powi(2) || at - last.time > 0.5 {
                self.samples.clear()
            } else if at <= last.time {
                last.pose = pose;
                return;
            }
        }
        self.samples.push_back(Sample { time: at, pose });
        while self.samples.len() > 32 {
            self.samples.pop_front();
        }
    }
    pub fn sample(&self, now: f64) -> RemotePose {
        let Some(first) = self.samples.front() else {
            return RemotePose::default();
        };
        let target = now - Self::DELAY;
        if target <= first.time {
            return first.pose.clone();
        }
        for i in 1..self.samples.len() {
            let next = &self.samples[i];
            if next.time < target {
                continue;
            }
            let prev = &self.samples[i - 1];
            let a = ((target - prev.time) / (next.time - prev.time)).clamp(0., 1.);
            let mut r = prev.pose.clone();
            for axis in 0..3 {
                r.position[axis] = prev.pose.position[axis]
                    + (next.pose.position[axis] - prev.pose.position[axis]) * a;
                r.rotation[axis] = prev.pose.rotation[axis]
                    + f64::from(short_angle(
                        (next.pose.rotation[axis] - prev.pose.rotation[axis]) as f32,
                    )) * a;
            }
            r.progress = if prev.pose.progress < 0. || next.pose.progress < 0. {
                next.pose.progress
            } else {
                prev.pose.progress + (next.pose.progress - prev.pose.progress) * a as f32
            };
            let x = prev.pose.animation;
            let y = next.pose.animation;
            if x.flags & 1 != 0 && y.flags & 1 != 0 {
                for j in 0..5 {
                    r.animation.wheel_z[j] = x.wheel_z[j] + (y.wheel_z[j] - x.wheel_z[j]) * a as f32
                }
                for j in 0..4 {
                    r.animation.wheel_hover[j] =
                        x.wheel_hover[j] + (y.wheel_hover[j] - x.wheel_hover[j]) * a as f32;
                    r.animation.wheel_spin[j] =
                        x.wheel_spin[j] + short_angle(y.wheel_spin[j] - x.wheel_spin[j]) * a as f32
                }
                r.animation.wheel_steer =
                    x.wheel_steer + short_angle(y.wheel_steer - x.wheel_steer) * a as f32;
                r.animation.drift_lift = x.drift_lift + (y.drift_lift - x.drift_lift) * a as f32;
                r.animation.drift_bounce =
                    x.drift_bounce + (y.drift_bounce - x.drift_bounce) * a as f32;
                r.animation.body_roll =
                    x.body_roll + short_angle(y.body_roll - x.body_roll) * a as f32;
                r.animation.body_pitch =
                    x.body_pitch + short_angle(y.body_pitch - x.body_pitch) * a as f32;
            }
            if a >= 1. {
                r.animation = y
            }
            r.camera = match (prev.pose.camera, next.pose.camera) {
                (_, next) if a >= 1.0 => next,
                (Some(from), Some(to)) => Some(interpolate_camera(from, to, a)),
                (previous, _) => previous,
            };
            return r;
        }
        self.samples.back().unwrap().pose.clone()
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn between_moving_snapshots(&self, now: f64) -> bool {
        let target = now - Self::DELAY;
        self.samples
            .iter()
            .zip(self.samples.iter().skip(1))
            .any(|(a, b)| {
                a.time < target
                    && target < b.time
                    && (0..3)
                        .map(|axis| (b.pose.position[axis] - a.pose.position[axis]).powi(2))
                        .sum::<f64>()
                        > 25.0
            })
    }
}

fn interpolate_camera(from: RemoteCamera, to: RemoteCamera, alpha: f64) -> RemoteCamera {
    let rotation_delta =
        std::array::from_fn::<_, 3, _>(|axis| short_angle(to.rotation[axis] - from.rotation[axis]));
    // A view change such as looking straight backwards is a cut in Neodash.
    // Preserve that cut without resetting the car's interpolation history.
    if rotation_delta.iter().any(|delta| delta.abs() > 120.0) {
        return from;
    }
    RemoteCamera {
        position: std::array::from_fn(|axis| {
            from.position[axis] + (to.position[axis] - from.position[axis]) * alpha
        }),
        rotation: std::array::from_fn(|axis| {
            from.rotation[axis] + rotation_delta[axis] * alpha as f32
        }),
        fov: from.fov + (to.fov - from.fov) * alpha as f32,
    }
}
fn short_angle(d: f32) -> f32 {
    ((d + 180.).rem_euclid(360.)) - 180.
}
#[cfg(test)]
#[path = "../../tests/unit/network/motion.rs"]
mod tests;
