//! Version 9 RunwayMP wire protocol.  This deliberately uses explicit
//! little-endian readers/writers instead of `repr(packed)`: packed Rust fields
//! are too easy to access unsafely and the protocol is small enough to spell
//! out completely.

pub const MAGIC: u32 = 0x504d_5752;
pub const VERSION: u8 = 9;
pub const DEFAULT_RULES: u8 = 0b0000_0011;
pub const CAR_BUMPS_ENABLED: u8 = 0b0000_0100;
pub const VALID_RULES_MASK: u8 = DEFAULT_RULES | CAR_BUMPS_ENABLED;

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
}
impl ClientTransformPacket {
    pub const SIZE: usize = 140;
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
}
impl PlayerPacket {
    pub const SIZE: usize = 144;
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
}
impl SpawnGrantPacket {
    pub const SIZE: usize = 64;
    pub fn decode(d: &[u8]) -> Option<Self> {
        if !valid_header(d, PacketType::SpawnGrant, Self::SIZE) {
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
        })
    }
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

#[cfg(test)]
#[path = "../tests/unit/protocol.rs"]
mod tests;
