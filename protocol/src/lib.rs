//! Version 12 RunwayMP wire protocol.  This deliberately uses explicit
//! little-endian readers/writers instead of `repr(packed)`: packed Rust fields
//! are too easy to access unsafely and the protocol is small enough to spell
//! out completely.

pub const MAGIC: u32 = 0x504d_5752;
pub const VERSION: u8 = 12;
pub const DELETER_ENABLED: u8 = 0b0000_0001;
pub const DEFAULT_RULES: u8 = DELETER_ENABLED | 0b0000_0010;
pub const CAR_BUMPS_ENABLED: u8 = 0b0000_0100;
pub const VALID_RULES_MASK: u8 = DEFAULT_RULES | CAR_BUMPS_ENABLED;
/// Values offered by custom lobbies. Zero leaves a round open-ended.
pub const CUSTOM_ROUND_LIMIT_MINUTES: [u8; 6] = [0, 1, 2, 3, 5, 10];
pub mod validation;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketType {
    Welcome = 1,
    PlayerJoined = 2,
    PlayerLeft = 3,
    ClientTransform = 4,
    ServerTransform = 5,
    MapSelect = 6,
    SessionState = 7,
    SetRules = 8,
    SetName = 9,
    PlayerName = 10,
    SetAppearance = 11,
    PlayerAppearance = 12,
    CarBump = 13,
    LevelClock = 14,
    Authenticate = 15,
    MatchState = 16,
    SpawnGrant = 17,
    PlayerLifecycle = 18,
    Ready = 19,
    Retry = 20,
    Finish = 21,
    Death = 22,
    TimePing = 23,
    TimePong = 24,
    NativeNotReady = 25,
    DevTeleport = 26,
    /// Server-authoritative remote crash visual at the player's last accepted pose.
    RemoteCrash = 27,
}
impl TryFrom<u8> for PacketType {
    type Error = ();
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        use PacketType::*;
        Ok(match v {
            1 => Welcome,
            2 => PlayerJoined,
            3 => PlayerLeft,
            4 => ClientTransform,
            5 => ServerTransform,
            6 => MapSelect,
            7 => SessionState,
            8 => SetRules,
            9 => SetName,
            10 => PlayerName,
            11 => SetAppearance,
            12 => PlayerAppearance,
            13 => CarBump,
            14 => LevelClock,
            15 => Authenticate,
            16 => MatchState,
            17 => SpawnGrant,
            18 => PlayerLifecycle,
            19 => Ready,
            20 => Retry,
            21 => Finish,
            22 => Death,
            23 => TimePing,
            24 => TimePong,
            25 => NativeNotReady,
            26 => DevTeleport,
            27 => RemoteCrash,
            _ => return Err(()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketHeader {
    pub magic: u32,
    pub version: u8,
    pub packet_type: PacketType,
    pub size: u16,
}
impl PacketHeader {
    pub fn new(packet_type: PacketType, size: usize) -> Self {
        Self {
            magic: MAGIC,
            version: VERSION,
            packet_type,
            size: size as u16,
        }
    }
}
pub fn header(data: &[u8]) -> Option<PacketHeader> {
    if data.len() < 8 {
        return None;
    }
    Some(PacketHeader {
        magic: u32::from_le_bytes(data[0..4].try_into().ok()?),
        version: data[4],
        packet_type: data[5].try_into().ok()?,
        size: u16::from_le_bytes(data[6..8].try_into().ok()?),
    })
}
pub fn valid_header(data: &[u8], typ: PacketType, size: usize) -> bool {
    header(data).is_some_and(|h| {
        data.len() == size
            && h.magic == MAGIC
            && h.version == VERSION
            && h.packet_type == typ
            && h.size as usize == size
    })
}
fn begin(typ: PacketType, size: usize) -> Vec<u8> {
    let mut out = vec![0; size];
    out[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    out[4] = VERSION;
    out[5] = typ as u8;
    out[6..8].copy_from_slice(&(size as u16).to_le_bytes());
    out
}
fn u32_at(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(data[i..i + 4].try_into().expect("validated packet"))
}
fn i32_at(data: &[u8], i: usize) -> i32 {
    i32::from_le_bytes(data[i..i + 4].try_into().expect("validated packet"))
}
fn u64_at(data: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(data[i..i + 8].try_into().expect("validated packet"))
}
fn f32_at(data: &[u8], i: usize) -> f32 {
    f32::from_bits(u32_at(data, i))
}
fn put_u32(out: &mut [u8], i: usize, v: u32) {
    out[i..i + 4].copy_from_slice(&v.to_le_bytes())
}
fn put_i32(out: &mut [u8], i: usize, v: i32) {
    put_u32(out, i, v as u32)
}
fn put_u64(out: &mut [u8], i: usize, v: u64) {
    out[i..i + 8].copy_from_slice(&v.to_le_bytes())
}
fn put_f32(out: &mut [u8], i: usize, v: f32) {
    put_u32(out, i, v.to_bits())
}

/// Origin-local camera location used only for remote presentation. Consumers
/// combine it with the snapshot origin in f64, exactly as for vehicle pose.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// Unreal-style camera rotation in degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rot {
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
}

/// Optional remote-camera sample attached to a racer snapshot. It is never
/// used for vehicle movement, collision, or finish authority.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraPose {
    pub location: Vec3,
    pub rotation: Rot,
    /// Native horizontal field-of-view in degrees.
    pub fov: f32,
}

impl CameraPose {
    const SIZE: usize = 32;

    fn encode_into(self, out: &mut [u8], offset: usize) {
        out[offset] = 1;
        put_f32(out, offset + 4, self.location.x);
        put_f32(out, offset + 8, self.location.y);
        put_f32(out, offset + 12, self.location.z);
        put_f32(out, offset + 16, self.rotation.pitch);
        put_f32(out, offset + 20, self.rotation.yaw);
        put_f32(out, offset + 24, self.rotation.roll);
        put_f32(out, offset + 28, self.fov);
    }

    fn decode_optional(data: &[u8], offset: usize) -> Option<Option<Self>> {
        match data[offset] {
            0 if data[offset + 1..offset + Self::SIZE]
                .iter()
                .all(|byte| *byte == 0) =>
            {
                Some(None)
            }
            1 if data[offset + 1..offset + 4].iter().all(|byte| *byte == 0) => Some(Some(Self {
                location: Vec3 {
                    x: f32_at(data, offset + 4),
                    y: f32_at(data, offset + 8),
                    z: f32_at(data, offset + 12),
                },
                rotation: Rot {
                    pitch: f32_at(data, offset + 16),
                    yaw: f32_at(data, offset + 20),
                    roll: f32_at(data, offset + 24),
                },
                fov: f32_at(data, offset + 28),
            })),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleAnimation {
    pub wheel_z: [f32; 5],
    pub wheel_spin: [f32; 4],
    pub wheel_hover: [f32; 4],
    pub wheel_steer: f32,
    pub drift_lift: f32,
    pub drift_bounce: f32,
    pub body_roll: f32,
    pub body_pitch: f32,
    pub flags: u32,
}
impl VehicleAnimation {
    pub const SIZE: usize = 76;
    pub fn encode_into(self, o: &mut [u8], p: usize) {
        for i in 0..5 {
            put_f32(o, p + i * 4, self.wheel_z[i])
        }
        for i in 0..4 {
            put_f32(o, p + 20 + i * 4, self.wheel_spin[i]);
            put_f32(o, p + 36 + i * 4, self.wheel_hover[i])
        }
        put_f32(o, p + 52, self.wheel_steer);
        put_f32(o, p + 56, self.drift_lift);
        put_f32(o, p + 60, self.drift_bounce);
        put_f32(o, p + 64, self.body_roll);
        put_f32(o, p + 68, self.body_pitch);
        put_u32(o, p + 72, self.flags)
    }
    pub fn decode(data: &[u8], p: usize) -> Self {
        let mut s = Self::default();
        for i in 0..5 {
            s.wheel_z[i] = f32_at(data, p + i * 4)
        }
        for i in 0..4 {
            s.wheel_spin[i] = f32_at(data, p + 20 + i * 4);
            s.wheel_hover[i] = f32_at(data, p + 36 + i * 4)
        }
        s.wheel_steer = f32_at(data, p + 52);
        s.drift_lift = f32_at(data, p + 56);
        s.drift_bounce = f32_at(data, p + 60);
        s.body_roll = f32_at(data, p + 64);
        s.body_pitch = f32_at(data, p + 68);
        s.flags = u32_at(data, p + 72);
        s
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClientTransformPacket {
    pub sequence: u32,
    pub map_epoch: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub origin_z: i32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub progress: f32,
    pub animation: VehicleAnimation,
    pub round_id: u32,
    pub spawn_generation: u32,
    pub camera: Option<CameraPose>,
}
impl ClientTransformPacket {
    pub const SIZE: usize = 172;
    pub fn encode(self) -> Vec<u8> {
        let mut o = begin(PacketType::ClientTransform, Self::SIZE);
        put_u32(&mut o, 8, self.sequence);
        put_u32(&mut o, 12, self.map_epoch);
        put_i32(&mut o, 16, self.origin_x);
        put_i32(&mut o, 20, self.origin_y);
        put_i32(&mut o, 24, self.origin_z);
        put_f32(&mut o, 28, self.pos_x);
        put_f32(&mut o, 32, self.pos_y);
        put_f32(&mut o, 36, self.pos_z);
        put_f32(&mut o, 40, self.pitch);
        put_f32(&mut o, 44, self.yaw);
        put_f32(&mut o, 48, self.roll);
        put_f32(&mut o, 52, self.progress);
        self.animation.encode_into(&mut o, 56);
        put_u32(&mut o, 132, self.round_id);
        put_u32(&mut o, 136, self.spawn_generation);
        if let Some(camera) = self.camera {
            camera.encode_into(&mut o, 140);
        }
        o
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        if !valid_header(d, PacketType::ClientTransform, Self::SIZE) {
            return None;
        }
        Some(Self {
            sequence: u32_at(d, 8),
            map_epoch: u32_at(d, 12),
            origin_x: i32_at(d, 16),
            origin_y: i32_at(d, 20),
            origin_z: i32_at(d, 24),
            pos_x: f32_at(d, 28),
            pos_y: f32_at(d, 32),
            pos_z: f32_at(d, 36),
            pitch: f32_at(d, 40),
            yaw: f32_at(d, 44),
            roll: f32_at(d, 48),
            progress: f32_at(d, 52),
            animation: VehicleAnimation::decode(d, 56),
            round_id: u32_at(d, 132),
            spawn_generation: u32_at(d, 136),
            camera: CameraPose::decode_optional(d, 140)?,
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerPacket {
    pub player_id: u32,
    pub sequence: u32,
    pub map_epoch: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub origin_z: i32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub progress: f32,
    pub animation: VehicleAnimation,
    pub round_id: u32,
    pub spawn_generation: u32,
    pub camera: Option<CameraPose>,
}
impl PlayerPacket {
    pub const SIZE: usize = 176;
    pub fn from_client(player_id: u32, input: ClientTransformPacket) -> Self {
        Self {
            player_id,
            sequence: input.sequence,
            map_epoch: input.map_epoch,
            origin_x: input.origin_x,
            origin_y: input.origin_y,
            origin_z: input.origin_z,
            pos_x: input.pos_x,
            pos_y: input.pos_y,
            pos_z: input.pos_z,
            pitch: input.pitch,
            yaw: input.yaw,
            roll: input.roll,
            progress: input.progress,
            animation: input.animation,
            round_id: input.round_id,
            spawn_generation: input.spawn_generation,
            camera: input.camera,
        }
    }
    pub fn encode(self) -> Vec<u8> {
        let mut o = begin(PacketType::ServerTransform, Self::SIZE);
        put_u32(&mut o, 8, self.player_id);
        put_u32(&mut o, 12, self.sequence);
        put_u32(&mut o, 16, self.map_epoch);
        put_i32(&mut o, 20, self.origin_x);
        put_i32(&mut o, 24, self.origin_y);
        put_i32(&mut o, 28, self.origin_z);
        for (index, value) in [
            self.pos_x,
            self.pos_y,
            self.pos_z,
            self.pitch,
            self.yaw,
            self.roll,
            self.progress,
        ]
        .into_iter()
        .enumerate()
        {
            put_f32(&mut o, 32 + index * 4, value);
        }
        self.animation.encode_into(&mut o, 60);
        put_u32(&mut o, 136, self.round_id);
        put_u32(&mut o, 140, self.spawn_generation);
        if let Some(camera) = self.camera {
            camera.encode_into(&mut o, 144);
        }
        o
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        if !valid_header(d, PacketType::ServerTransform, Self::SIZE) {
            return None;
        }
        Some(Self {
            player_id: u32_at(d, 8),
            sequence: u32_at(d, 12),
            map_epoch: u32_at(d, 16),
            origin_x: i32_at(d, 20),
            origin_y: i32_at(d, 24),
            origin_z: i32_at(d, 28),
            pos_x: f32_at(d, 32),
            pos_y: f32_at(d, 36),
            pos_z: f32_at(d, 40),
            pitch: f32_at(d, 44),
            yaw: f32_at(d, 48),
            roll: f32_at(d, 52),
            progress: f32_at(d, 56),
            animation: VehicleAnimation::decode(d, 60),
            round_id: u32_at(d, 136),
            spawn_generation: u32_at(d, 140),
            camera: CameraPose::decode_optional(d, 144)?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpawnGrantPacket {
    pub player_id: u32,
    pub round_id: u32,
    pub spawn_generation: u32,
    pub map_epoch: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub origin_z: i32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub dev_teleport: bool,
    pub spawn_slot: u8,
    /// Elapsed shared race time when the server issued this life. Neodash's
    /// Deleter gets a fresh chase from this point while the race clock runs on.
    pub race_elapsed_ms: u32,
}
impl SpawnGrantPacket {
    pub const SIZE: usize = 68;
    pub fn encode(self) -> Vec<u8> {
        let mut o = begin(PacketType::SpawnGrant, Self::SIZE);
        put_u32(&mut o, 8, self.player_id);
        put_u32(&mut o, 12, self.round_id);
        put_u32(&mut o, 16, self.spawn_generation);
        put_u32(&mut o, 20, self.map_epoch);
        put_i32(&mut o, 24, self.origin_x);
        put_i32(&mut o, 28, self.origin_y);
        put_i32(&mut o, 32, self.origin_z);
        for (index, value) in [
            self.pos_x, self.pos_y, self.pos_z, self.pitch, self.yaw, self.roll,
        ]
        .into_iter()
        .enumerate()
        {
            put_f32(&mut o, 36 + index * 4, value);
        }
        o[60] = u8::from(self.dev_teleport);
        o[61] = self.spawn_slot;
        put_u32(&mut o, 64, self.race_elapsed_ms);
        o
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        if !valid_header(d, PacketType::SpawnGrant, Self::SIZE)
            || d[60] > 1
            || d[61] >= 8
            || (d[60] == 1 && d[61] != 0)
            || d[62..64] != [0; 2]
        {
            return None;
        }
        Some(Self {
            player_id: u32_at(d, 8),
            round_id: u32_at(d, 12),
            spawn_generation: u32_at(d, 16),
            map_epoch: u32_at(d, 20),
            origin_x: i32_at(d, 24),
            origin_y: i32_at(d, 28),
            origin_z: i32_at(d, 32),
            pos_x: f32_at(d, 36),
            pos_y: f32_at(d, 40),
            pos_z: f32_at(d, 44),
            pitch: f32_at(d, 48),
            yaw: f32_at(d, 52),
            roll: f32_at(d, 56),
            dev_teleport: d[60] == 1,
            spawn_slot: d[61],
            race_elapsed_ms: u32_at(d, 64),
        })
    }
}

/// A reliable, once-per-life crash visual. The worker builds this from the
/// player's last authoritative pose when it accepts a native death action.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RemoteCrashPacket {
    pub map_epoch: u32,
    pub player_id: u32,
    pub round_id: u32,
    pub spawn_generation: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub origin_z: i32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
}

impl RemoteCrashPacket {
    pub const SIZE: usize = 60;

    pub fn encode(self) -> Vec<u8> {
        let mut packet = begin(PacketType::RemoteCrash, Self::SIZE);
        put_u32(&mut packet, 8, self.map_epoch);
        put_u32(&mut packet, 12, self.player_id);
        put_u32(&mut packet, 16, self.round_id);
        put_u32(&mut packet, 20, self.spawn_generation);
        put_i32(&mut packet, 24, self.origin_x);
        put_i32(&mut packet, 28, self.origin_y);
        put_i32(&mut packet, 32, self.origin_z);
        for (index, value) in [
            self.pos_x, self.pos_y, self.pos_z, self.pitch, self.yaw, self.roll,
        ]
        .into_iter()
        .enumerate()
        {
            put_f32(&mut packet, 36 + index * 4, value);
        }
        packet
    }

    pub fn decode(packet: &[u8]) -> Option<Self> {
        if !valid_header(packet, PacketType::RemoteCrash, Self::SIZE) {
            return None;
        }
        let player_id = u32_at(packet, 12);
        let map_epoch = u32_at(packet, 8);
        (player_id != 0 && map_epoch != 0).then(|| Self {
            map_epoch,
            player_id,
            round_id: u32_at(packet, 16),
            spawn_generation: u32_at(packet, 20),
            origin_x: i32_at(packet, 24),
            origin_y: i32_at(packet, 28),
            origin_z: i32_at(packet, 32),
            pos_x: f32_at(packet, 36),
            pos_y: f32_at(packet, 40),
            pos_z: f32_at(packet, 44),
            pitch: f32_at(packet, 48),
            yaw: f32_at(packet, 52),
            roll: f32_at(packet, 56),
        })
    }
}

/// Stagger the cars forward from the authored start so both the native
/// campaign placement and the worker's correction seed use the same grid.
pub fn spawn_grid_offset(slot: u8, yaw: f32) -> [f32; 2] {
    let row = f32::from(slot.div_ceil(2)) * 360.0;
    let side = match slot {
        0 => 0.0,
        n if n % 2 == 1 => 155.0,
        _ => -155.0,
    };
    let (sin, cos) = yaw.to_radians().sin_cos();
    [row * cos - side * sin, row * sin + side * cos]
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarBumpPacket {
    pub map_epoch: u32,
    pub event_sequence: u32,
    pub issued_ms: u64,
    pub delta_velocity: [f32; 3],
}
impl CarBumpPacket {
    pub const SIZE: usize = 36;
    pub fn encode(self) -> Vec<u8> {
        let mut o = begin(PacketType::CarBump, Self::SIZE);
        put_u32(&mut o, 8, self.map_epoch);
        put_u32(&mut o, 12, self.event_sequence);
        put_u64(&mut o, 16, self.issued_ms);
        for (index, value) in self.delta_velocity.into_iter().enumerate() {
            put_f32(&mut o, 24 + index * 4, value);
        }
        o
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        if !valid_header(d, PacketType::CarBump, Self::SIZE) {
            return None;
        }
        Some(Self {
            map_epoch: u32_at(d, 8),
            event_sequence: u32_at(d, 12),
            issued_ms: u64_at(d, 16),
            delta_velocity: [f32_at(d, 24), f32_at(d, 28), f32_at(d, 32)],
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LevelClockPacket {
    pub map_epoch: u32,
    pub event_sequence: u32,
    pub elapsed_ms: u64,
}
impl LevelClockPacket {
    pub const SIZE: usize = 24;
    pub fn encode(self) -> Vec<u8> {
        let mut o = begin(PacketType::LevelClock, Self::SIZE);
        put_u32(&mut o, 8, self.map_epoch);
        put_u32(&mut o, 12, self.event_sequence);
        put_u64(&mut o, 16, self.elapsed_ms);
        o
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        if !valid_header(d, PacketType::LevelClock, Self::SIZE) {
            return None;
        }
        Some(Self {
            map_epoch: u32_at(d, 8),
            event_sequence: u32_at(d, 12),
            elapsed_ms: u64_at(d, 16),
        })
    }
}

pub fn welcome(d: &[u8]) -> Option<(u32, u32)> {
    if valid_header(d, PacketType::Welcome, 16) {
        Some((u32_at(d, 8), u32_at(d, 12)))
    } else {
        None
    }
}
pub fn player_event(d: &[u8], typ: PacketType) -> Option<(u32, u32)> {
    if matches!(typ, PacketType::PlayerJoined | PacketType::PlayerLeft) && valid_header(d, typ, 16)
    {
        Some((u32_at(d, 8), u32_at(d, 12)))
    } else {
        None
    }
}
pub fn session_state(d: &[u8]) -> Option<(u32, u32, u32, String, u8)> {
    if !valid_header(d, PacketType::SessionState, 88) {
        return None;
    }
    let n = d[20] as usize;
    if n > 64 || d[22] != 0 || d[23] != 0 || d[24 + n..88].iter().any(|&x| x != 0) {
        return None;
    }
    Some((
        u32_at(d, 8),
        u32_at(d, 12),
        u32_at(d, 16),
        String::from_utf8(d[24..24 + n].to_vec()).ok()?,
        d[21],
    ))
}
pub fn player_name(d: &[u8]) -> Option<(u32, String)> {
    if !valid_header(d, PacketType::PlayerName, 48) {
        return None;
    }
    let n = d[12] as usize;
    if n == 0
        || n > 32
        || d[13..16].iter().any(|&x| x != 0)
        || d[16 + n..48].iter().any(|&x| x != 0)
    {
        return None;
    }
    Some((
        u32_at(d, 8),
        String::from_utf8(d[16..16 + n].to_vec()).ok()?,
    ))
}
pub fn player_appearance(d: &[u8]) -> Option<(u32, String)> {
    if !valid_header(d, PacketType::PlayerAppearance, 1040) {
        return None;
    }
    let n = u16::from_le_bytes(d[12..14].try_into().ok()?) as usize;
    if n == 0 || n > 1024 || d[14] != 0 || d[15] != 0 || d[16 + n..].iter().any(|&x| x != 0) {
        return None;
    }
    Some((
        u32_at(d, 8),
        String::from_utf8(d[16..16 + n].to_vec()).ok()?,
    ))
}
pub fn match_state(d: &[u8]) -> Option<(u8, u8, u32, u32, u64, String, u64)> {
    if !valid_header(d, PacketType::MatchState, 112) {
        return None;
    }
    let n = d[10] as usize;
    if n > 64
        || d[11] != 0
        || d[20..24].iter().any(|&x| x != 0)
        || d[32 + n..96].iter().any(|&x| x != 0)
        || d[104..112].iter().any(|&x| x != 0)
    {
        return None;
    }
    Some((
        d[8],
        d[9],
        u32_at(d, 12),
        u32_at(d, 16),
        u64_at(d, 24),
        String::from_utf8(d[32..32 + n].to_vec()).ok()?,
        u64_at(d, 96),
    ))
}
pub fn time_sync(d: &[u8], typ: PacketType) -> Option<(u64, u64)> {
    if matches!(typ, PacketType::TimePing | PacketType::TimePong) && valid_header(d, typ, 24) {
        Some((u64_at(d, 8), u64_at(d, 16)))
    } else {
        None
    }
}
pub fn set_name(name: &str) -> Option<Vec<u8>> {
    if name.len() > 32 {
        return None;
    }
    let mut o = begin(PacketType::SetName, 44);
    o[8] = name.len() as u8;
    o[12..12 + name.len()].copy_from_slice(name.as_bytes());
    Some(o)
}
pub fn set_appearance(a: &str) -> Option<Vec<u8>> {
    if a.len() > 1024 {
        return None;
    }
    let mut o = begin(PacketType::SetAppearance, 1036);
    o[8..10].copy_from_slice(&(a.len() as u16).to_le_bytes());
    o[12..12 + a.len()].copy_from_slice(a.as_bytes());
    Some(o)
}
pub fn map_select(id: &str) -> Option<Vec<u8>> {
    if id.len() > 64 {
        return None;
    }
    let mut o = begin(PacketType::MapSelect, 76);
    o[8] = id.len() as u8;
    o[12..12 + id.len()].copy_from_slice(id.as_bytes());
    Some(o)
}
pub fn set_rules(rules: u8) -> Vec<u8> {
    let mut o = begin(PacketType::SetRules, 12);
    o[8] = rules;
    o
}
pub const MAX_ADMISSION_TOKEN_BYTES: usize = 508;
pub fn authenticate(token: &str) -> Option<Vec<u8>> {
    if token.len() > MAX_ADMISSION_TOKEN_BYTES {
        return None;
    }
    let mut o = begin(PacketType::Authenticate, 520);
    o[8..10].copy_from_slice(&(token.len() as u16).to_le_bytes());
    o[12..12 + token.len()].copy_from_slice(token.as_bytes());
    Some(o)
}
pub fn match_action(typ: PacketType, round_id: u32, spawn_generation: u32) -> Option<Vec<u8>> {
    if !matches!(
        typ,
        PacketType::Ready
            | PacketType::Retry
            | PacketType::Finish
            | PacketType::Death
            | PacketType::NativeNotReady
    ) {
        return None;
    }
    let mut o = begin(typ, 20);
    put_u32(&mut o, 8, round_id);
    put_u32(&mut o, 12, spawn_generation);
    Some(o)
}
pub fn time_ping(client_ms: u64) -> Vec<u8> {
    let mut o = begin(PacketType::TimePing, 24);
    put_u64(&mut o, 8, client_ms);
    o
}

fn encode_identity(typ: PacketType, id: u32, count: u32) -> Vec<u8> {
    let mut o = begin(typ, 16);
    put_u32(&mut o, 8, id);
    put_u32(&mut o, 12, count);
    o
}

pub fn encode_welcome(id: u32, count: u32) -> Vec<u8> {
    encode_identity(PacketType::Welcome, id, count)
}

pub fn encode_player_event(typ: PacketType, id: u32, count: u32) -> Option<Vec<u8>> {
    matches!(typ, PacketType::PlayerJoined | PacketType::PlayerLeft)
        .then(|| encode_identity(typ, id, count))
}

pub fn encode_session_state(
    host: u32,
    count: u32,
    epoch: u32,
    map: &str,
    rules: u8,
) -> Option<Vec<u8>> {
    if !validation::valid_map_id(map) || rules & !VALID_RULES_MASK != 0 {
        return None;
    }
    let mut o = begin(PacketType::SessionState, 88);
    put_u32(&mut o, 8, host);
    put_u32(&mut o, 12, count);
    put_u32(&mut o, 16, epoch);
    o[20] = map.len() as u8;
    o[21] = rules;
    o[24..24 + map.len()].copy_from_slice(map.as_bytes());
    Some(o)
}

pub fn encode_player_name(id: u32, name: &str) -> Option<Vec<u8>> {
    if !validation::valid_player_name(name) {
        return None;
    }
    let mut o = begin(PacketType::PlayerName, 48);
    put_u32(&mut o, 8, id);
    o[12] = name.len() as u8;
    o[16..16 + name.len()].copy_from_slice(name.as_bytes());
    Some(o)
}

pub fn encode_player_appearance(id: u32, appearance: &str) -> Option<Vec<u8>> {
    if !validation::valid_appearance(appearance) {
        return None;
    }
    let mut o = begin(PacketType::PlayerAppearance, 1040);
    put_u32(&mut o, 8, id);
    o[12..14].copy_from_slice(&(appearance.len() as u16).to_le_bytes());
    o[16..16 + appearance.len()].copy_from_slice(appearance.as_bytes());
    Some(o)
}

pub fn encode_match_state(
    phase: u8,
    mode: u8,
    round: u32,
    epoch: u32,
    deadline: u64,
    map: &str,
    race: u64,
) -> Option<Vec<u8>> {
    if phase > 6 || mode > 1 || !validation::valid_map_id(map) {
        return None;
    }
    let mut o = begin(PacketType::MatchState, 112);
    o[8] = phase;
    o[9] = mode;
    o[10] = map.len() as u8;
    put_u32(&mut o, 12, round);
    put_u32(&mut o, 16, epoch);
    put_u64(&mut o, 24, deadline);
    o[32..32 + map.len()].copy_from_slice(map.as_bytes());
    put_u64(&mut o, 96, race);
    Some(o)
}

pub fn encode_time_pong(client_ms: u64, server_ms: u64) -> Vec<u8> {
    let mut o = begin(PacketType::TimePong, 24);
    put_u64(&mut o, 8, client_ms);
    put_u64(&mut o, 16, server_ms);
    o
}

pub const LIFECYCLE_READY: u8 = 1;
pub const LIFECYCLE_DISCONNECTED: u8 = 2;
pub const LIFECYCLE_ELIMINATED: u8 = 3;
pub const LIFECYCLE_FINISHED: u8 = 4;

pub fn encode_lifecycle(id: u32, round: u32, generation: u32, event: u8) -> Option<Vec<u8>> {
    if !(LIFECYCLE_READY..=LIFECYCLE_FINISHED).contains(&event) {
        return None;
    }
    let mut o = begin(PacketType::PlayerLifecycle, 24);
    put_u32(&mut o, 8, id);
    put_u32(&mut o, 12, round);
    put_u32(&mut o, 16, generation);
    o[20] = event;
    Some(o)
}

pub fn decode_lifecycle(d: &[u8]) -> Option<(u32, u32, u32, u8)> {
    if !valid_header(d, PacketType::PlayerLifecycle, 24)
        || d[21..24] != [0; 3]
        || !(LIFECYCLE_READY..=LIFECYCLE_FINISHED).contains(&d[20])
    {
        return None;
    }
    let id = u32_at(d, 8);
    (id != 0).then(|| (id, u32_at(d, 12), u32_at(d, 16), d[20]))
}

fn client_string(
    d: &[u8],
    typ: PacketType,
    size: usize,
    maximum: usize,
    two_byte_length: bool,
) -> Option<&str> {
    if !valid_header(d, typ, size) {
        return None;
    }
    let n = if two_byte_length {
        u16::from_le_bytes([d[8], d[9]]) as usize
    } else {
        d[8] as usize
    };
    let reserved = if two_byte_length { 10 } else { 9 };
    if n > maximum || d[reserved..12].iter().any(|&b| b != 0) || d[12 + n..].iter().any(|&b| b != 0)
    {
        return None;
    }
    std::str::from_utf8(&d[12..12 + n]).ok()
}

pub fn decode_set_name(d: &[u8]) -> Option<&str> {
    client_string(d, PacketType::SetName, 44, 32, false)
        .filter(|s| validation::valid_player_name(s))
}

pub fn decode_set_appearance(d: &[u8]) -> Option<&str> {
    client_string(d, PacketType::SetAppearance, 1036, 1024, true)
        .filter(|s| validation::valid_appearance(s))
}

pub fn decode_map_select(d: &[u8]) -> Option<&str> {
    client_string(d, PacketType::MapSelect, 76, 64, false).filter(|s| validation::valid_map_id(s))
}

pub fn decode_set_rules(d: &[u8]) -> Option<u8> {
    (valid_header(d, PacketType::SetRules, 12)
        && d[8] & !VALID_RULES_MASK == 0
        && d[9..12] == [0; 3])
        .then(|| d[8])
}

pub fn decode_authenticate(d: &[u8]) -> Option<&str> {
    client_string(
        d,
        PacketType::Authenticate,
        520,
        MAX_ADMISSION_TOKEN_BYTES,
        true,
    )
    .filter(|s| !s.is_empty())
}

pub fn decode_time_ping(d: &[u8]) -> Option<u64> {
    time_sync(d, PacketType::TimePing)
        .filter(|(_, reserved)| *reserved == 0)
        .map(|(client, _)| client)
}

pub fn decode_match_action(d: &[u8], typ: PacketType) -> Option<(u32, u32)> {
    (matches!(
        typ,
        PacketType::Ready
            | PacketType::Retry
            | PacketType::Finish
            | PacketType::Death
            | PacketType::NativeNotReady
    ) && valid_header(d, typ, 20)
        && d[16..20] == [0; 4])
        .then(|| (u32_at(d, 8), u32_at(d, 12)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevTeleportRequest {
    pub map_epoch: u32,
    pub round_id: u32,
    pub spawn_generation: u32,
    pub target: u32,
}

impl DevTeleportRequest {
    const SIZE: usize = 24;

    pub fn encode(self) -> Vec<u8> {
        let mut packet = begin(PacketType::DevTeleport, Self::SIZE);
        put_u32(&mut packet, 8, self.map_epoch);
        put_u32(&mut packet, 12, self.round_id);
        put_u32(&mut packet, 16, self.spawn_generation);
        put_u32(&mut packet, 20, self.target);
        packet
    }

    pub fn decode(packet: &[u8]) -> Option<Self> {
        valid_header(packet, PacketType::DevTeleport, Self::SIZE).then(|| Self {
            map_epoch: u32_at(packet, 8),
            round_id: u32_at(packet, 12),
            spawn_generation: u32_at(packet, 16),
            target: u32_at(packet, 20),
        })
    }
}

#[cfg(test)]
#[path = "../tests/wire.rs"]
mod tests;
