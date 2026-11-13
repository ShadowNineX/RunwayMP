//! Game-thread-only access to the pinned UE4SS SDK through opaque weak handles.
use std::{
    ffi::{CString, c_char, c_void},
    marker::PhantomData,
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Object(pub u64);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Null,
    Object(Object),
    Bool(bool),
    I32(i32),
    U32(u32),
    F32(f32),
    String(String),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Rot3([f32; 3]),
    Color4([f32; 4]),
    Margin4([f32; 4]),
    Blob(Vec<u8>),
    Name(String),
    Text(String),
    Property {
        owner: Object,
        path: String,
    },
    IntVec3([i32; 3]),
}

#[derive(Clone, Debug)]
pub struct Arg<'a> {
    pub name: &'a str,
    pub value: Value,
}

/// A game-thread-scoped, initialized reflected UFunction parameter buffer.
/// Drop always destroys Unreal-owned parameter values before releasing it.
#[derive(Debug)]
pub struct CallFrame(u64, PhantomData<Rc<()>>);

impl CallFrame {
    pub fn is_null(&self) -> bool {
        self.0 == 0
    }
    pub fn write(&mut self, path: &str, value: Value) -> bool {
        let Ok(path) = CString::new(path) else {
            return false;
        };
        unsafe { ffi::rm_param_write(self.0, path.as_ptr(), &value.ffi()) }
    }
    pub fn copy_from(
        &mut self,
        destination_path: &str,
        source: &CallFrame,
        source_path: &str,
    ) -> bool {
        let (Ok(destination_path), Ok(source_path)) =
            (CString::new(destination_path), CString::new(source_path))
        else {
            return false;
        };
        unsafe {
            ffi::rm_param_copy(
                self.0,
                destination_path.as_ptr(),
                source.0,
                source_path.as_ptr(),
            )
        }
    }
    pub fn call(&mut self) -> bool {
        unsafe { ffi::rm_call(self.0) }
    }
    pub fn read(&self, path: &str) -> Option<Value> {
        let path = CString::new(path).ok()?;
        result(|out, text, cap| unsafe {
            ffi::rm_param_read(self.0, path.as_ptr(), out, text, cap)
        })
    }
}
impl Drop for CallFrame {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { ffi::rm_frame_release(self.0) };
            self.0 = 0;
        }
    }
}
impl<'a> Arg<'a> {
    pub fn new(name: &'a str, value: Value) -> Self {
        Self { name, value }
    }
    pub fn object(name: &'a str, value: Object) -> Self {
        Self::new(name, Value::Object(value))
    }
    pub fn bool(name: &'a str, value: bool) -> Self {
        Self::new(name, Value::Bool(value))
    }
    pub fn float(name: &'a str, value: f32) -> Self {
        Self::new(name, Value::F32(value))
    }
    pub fn int(name: &'a str, value: i32) -> Self {
        Self::new(name, Value::I32(value))
    }
    pub fn string(name: &'a str, value: impl Into<String>) -> Self {
        Self::new(name, Value::String(value.into()))
    }
    pub fn text(name: &'a str, value: impl Into<String>) -> Self {
        Self::new(name, Value::Text(value.into()))
    }
    pub fn name(name: &'a str, value: impl Into<String>) -> Self {
        Self::new(name, Value::Name(value.into()))
    }
    pub fn vec2(name: &'a str, value: [f32; 2]) -> Self {
        Self::new(name, Value::Vec2(value))
    }
    pub fn vec3(name: &'a str, value: [f32; 3]) -> Self {
        Self::new(name, Value::Vec3(value))
    }
    pub fn rot3(name: &'a str, value: [f32; 3]) -> Self {
        Self::new(name, Value::Rot3(value))
    }
    pub fn color(name: &'a str, value: [f32; 4]) -> Self {
        Self::new(name, Value::Color4(value))
    }
    pub fn margin(name: &'a str, value: [f32; 4]) -> Self {
        Self::new(name, Value::Margin4(value))
    }
    pub fn property(name: &'a str, owner: Object, path: impl Into<String>) -> Self {
        Self::new(
            name,
            Value::Property {
                owner,
                path: path.into(),
            },
        )
    }
}

impl Value {
    pub fn object(&self) -> Option<Object> {
        if let Self::Object(v) = self {
            Some(*v)
        } else {
            None
        }
    }
    pub fn boolean(&self) -> Option<bool> {
        if let Self::Bool(v) = self {
            Some(*v)
        } else {
            None
        }
    }
    pub fn float(&self) -> Option<f32> {
        match self {
            Self::F32(v) => Some(*v),
            Self::I32(v) => Some(*v as f32),
            Self::U32(v) => Some(*v as f32),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i32> {
        match self {
            Self::I32(v) => Some(*v),
            Self::U32(v) => i32::try_from(*v).ok(),
            _ => None,
        }
    }
    pub fn string(&self) -> Option<&str> {
        match self {
            Self::String(v) | Self::Text(v) | Self::Name(v) => Some(v),
            _ => None,
        }
    }
    pub fn vec3(&self) -> Option<[f32; 3]> {
        match self {
            Self::Vec3(v) | Self::Rot3(v) => Some(*v),
            _ => None,
        }
    }
    pub fn int_vec3(&self) -> Option<[i32; 3]> {
        if let Self::IntVec3(v) = self {
            Some(*v)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct RmValue {
    kind: u32,
    reserved: u32,
    object: u64,
    number: f64,
    data: *const c_void,
    len: usize,
}
#[repr(C)]
struct RmArg {
    name: *const c_char,
    value: RmValue,
}
#[repr(C)]
struct RmOutput {
    name: *const c_char,
    value: *mut RmValue,
    text: *mut c_char,
    cap: usize,
}

impl Value {
    fn ffi(&self) -> RmValue {
        let mut out = RmValue {
            kind: 0,
            reserved: 0,
            object: 0,
            number: 0.,
            data: std::ptr::null(),
            len: 0,
        };
        match self {
            Self::Null => {}
            Self::Object(v) => {
                out.kind = 1;
                out.object = v.0;
            }
            Self::Bool(v) => {
                out.kind = 2;
                out.number = f64::from(*v);
            }
            Self::I32(v) => {
                out.kind = 3;
                out.number = f64::from(*v);
            }
            Self::U32(v) => {
                out.kind = 4;
                out.number = f64::from(*v);
            }
            Self::F32(v) => {
                out.kind = 5;
                out.number = f64::from(*v);
            }
            Self::String(v) | Self::Name(v) | Self::Text(v) => {
                out.kind = match self {
                    Self::Name(_) => 13,
                    Self::Text(_) => 14,
                    _ => 6,
                };
                out.data = v.as_ptr().cast();
                out.len = v.len();
            }
            Self::Vec2(v) => {
                out.kind = 7;
                out.data = v.as_ptr().cast();
                out.len = 8;
            }
            Self::Vec3(v) | Self::Rot3(v) => {
                out.kind = if matches!(self, Self::Rot3(_)) { 9 } else { 8 };
                out.data = v.as_ptr().cast();
                out.len = 12;
            }
            Self::Color4(v) | Self::Margin4(v) => {
                out.kind = if matches!(self, Self::Margin4(_)) {
                    11
                } else {
                    10
                };
                out.data = v.as_ptr().cast();
                out.len = 16;
            }
            Self::Blob(v) => {
                out.kind = 12;
                out.data = v.as_ptr().cast();
                out.len = v.len();
            }
            Self::Property { owner, path } => {
                out.kind = 15;
                out.object = owner.0;
                out.data = path.as_ptr().cast();
                out.len = path.len();
            }
            Self::IntVec3(v) => {
                out.kind = 16;
                out.data = v.as_ptr().cast();
                out.len = 12;
            }
        }
        out
    }
}

fn result(operation: impl FnOnce(&mut RmValue, *mut c_char, usize) -> bool) -> Option<Value> {
    let mut bytes = [0u8; 4096];
    let mut text = [0u8; 8192];
    let mut out = RmValue {
        kind: 0,
        reserved: 0,
        object: 0,
        number: 0.,
        data: bytes.as_mut_ptr().cast(),
        len: bytes.len(),
    };
    if !operation(&mut out, text.as_mut_ptr().cast(), text.len()) {
        return None;
    }
    decode_result(&out, &bytes, &text)
}

fn decode_result(out: &RmValue, bytes: &[u8], text: &[u8]) -> Option<Value> {
    let floats = |n: usize| -> Option<Vec<f32>> {
        if out.len < n * 4 || n * 4 > bytes.len() {
            return None;
        }
        Some(
            bytes[..n * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_ne_bytes(*b))
                .collect(),
        )
    };
    Some(match out.kind {
        0 => Value::Null,
        1 => Value::Object(Object(out.object)),
        2 => Value::Bool(out.number != 0.),
        3 => Value::I32(out.number as i32),
        4 => Value::U32(out.number as u32),
        5 => Value::F32(out.number as f32),
        6 | 13 | 14 => {
            let end = text.iter().position(|b| *b == 0)?;
            let s = String::from_utf8(text[..end].to_vec()).ok()?;
            match out.kind {
                13 => Value::Name(s),
                14 => Value::Text(s),
                _ => Value::String(s),
            }
        }
        7 => Value::Vec2(floats(2)?.try_into().ok()?),
        8 => Value::Vec3(floats(3)?.try_into().ok()?),
        9 => Value::Rot3(floats(3)?.try_into().ok()?),
        10 => Value::Color4(floats(4)?.try_into().ok()?),
        11 => Value::Margin4(floats(4)?.try_into().ok()?),
        12 => Value::Blob(bytes.get(..out.len)?.to_vec()),
        16 => {
            if out.len != 12 {
                return None;
            }
            Value::IntVec3(std::array::from_fn(|i| {
                i32::from_ne_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
            }))
        }
        _ => return None,
    })
}

impl Object {
    pub fn valid(self) -> bool {
        self.0 != 0 && unsafe { ffi::rm_valid(self.0) }
    }
    pub fn is_null(self) -> bool {
        self.0 == 0
    }
    pub fn get(self, path: &str) -> Option<Value> {
        let path = CString::new(path).ok()?;
        result(|out, text, cap| unsafe { ffi::rm_read(self.0, path.as_ptr(), out, text, cap) })
    }
    pub fn get_object(self, path: &str) -> Object {
        self.get(path).and_then(|v| v.object()).unwrap_or_default()
    }
    pub fn get_bool(self, path: &str) -> Option<bool> {
        self.get(path)?.boolean()
    }
    pub fn get_float(self, path: &str) -> Option<f32> {
        self.get(path)?.float()
    }
    pub fn get_int(self, path: &str) -> Option<i32> {
        self.get(path)?.int()
    }
    pub fn get_string(self, path: &str) -> Option<String> {
        self.get(path)?.string().map(str::to_owned)
    }
    pub fn get_vec3(self, path: &str) -> Option<[f32; 3]> {
        self.get(path)?.vec3()
    }
    pub fn set(self, path: &str, value: Value) -> bool {
        let Ok(path) = CString::new(path) else {
            return false;
        };
        unsafe { ffi::rm_write(self.0, path.as_ptr(), &value.ffi()) }
    }
    pub fn call(self, function: &str, args: &[Arg<'_>], return_path: &str) -> Option<Value> {
        let function = CString::new(function).ok()?;
        let return_path = CString::new(return_path).ok()?;
        let names: Vec<_> = args
            .iter()
            .map(|a| CString::new(a.name))
            .collect::<Result<_, _>>()
            .ok()?;
        let params: Vec<_> = args
            .iter()
            .zip(&names)
            .map(|(a, n)| RmArg {
                name: n.as_ptr(),
                value: a.value.ffi(),
            })
            .collect();
        result(|out, text, cap| unsafe {
            ffi::rm_invoke(
                self.0,
                function.as_ptr(),
                params.as_ptr(),
                params.len(),
                return_path.as_ptr(),
                out,
                text,
                cap,
            )
        })
    }
    pub fn invoke(self, function: &str, args: &[Arg<'_>]) -> bool {
        self.call(function, args, "").is_some()
    }
    /// Reads several outputs from one reflected invocation, before Unreal destroys
    /// the parameter storage. Useful for outputs that must share a single sample.
    pub fn call_multi(
        self,
        function: &str,
        args: &[Arg<'_>],
        paths: &[&str],
    ) -> Option<Vec<Value>> {
        if paths.is_empty() || paths.len() > 8 {
            return None;
        }
        let function = CString::new(function).ok()?;
        let names: Vec<_> = args
            .iter()
            .map(|a| CString::new(a.name))
            .collect::<Result<_, _>>()
            .ok()?;
        let params: Vec<_> = args
            .iter()
            .zip(&names)
            .map(|(a, n)| RmArg {
                name: n.as_ptr(),
                value: a.value.ffi(),
            })
            .collect();
        let paths: Vec<_> = paths
            .iter()
            .map(|p| CString::new(*p))
            .collect::<Result<_, _>>()
            .ok()?;
        let mut bytes = vec![[0u8; 4096]; paths.len()];
        let mut texts = vec![[0u8; 8192]; paths.len()];
        let mut values: Vec<_> = bytes
            .iter_mut()
            .map(|b| RmValue {
                kind: 0,
                reserved: 0,
                object: 0,
                number: 0.,
                data: b.as_mut_ptr().cast(),
                len: b.len(),
            })
            .collect();
        let mut outputs: Vec<_> = paths
            .iter()
            .zip(values.iter_mut())
            .zip(texts.iter_mut())
            .map(|((p, v), t)| RmOutput {
                name: p.as_ptr(),
                value: v,
                text: t.as_mut_ptr().cast(),
                cap: t.len(),
            })
            .collect();
        if !unsafe {
            ffi::rm_invoke_multi(
                self.0,
                function.as_ptr(),
                params.as_ptr(),
                params.len(),
                outputs.as_mut_ptr(),
                outputs.len(),
            )
        } {
            return None;
        }
        values
            .iter()
            .zip(&bytes)
            .zip(&texts)
            .map(|((v, b), t)| decode_result(v, b, t))
            .collect()
    }
    pub fn invoke_single(self, function: &str, value: Value) -> bool {
        self.invoke(function, &[Arg::new("", value)])
    }
    pub fn name(self) -> String {
        self.object_name(false)
    }
    pub fn full_name(self) -> String {
        self.object_name(true)
    }
    fn object_name(self, full: bool) -> String {
        let mut text = [0u8; 8192];
        if !unsafe { ffi::rm_name(self.0, full, text.as_mut_ptr().cast(), text.len()) } {
            return String::new();
        }
        let end = text.iter().position(|b| *b == 0).unwrap_or(0);
        String::from_utf8_lossy(&text[..end]).into_owned()
    }
    pub fn world(self) -> Object {
        Object(unsafe { ffi::rm_world(self.0) })
    }
    pub fn release(self) {
        unsafe { ffi::rm_release(self.0) }
    }
    pub fn class(self) -> Object {
        Object(unsafe { ffi::rm_class(self.0) })
    }
    pub fn class_name(self) -> String {
        self.class().name()
    }
    pub fn array_len(self, path: &str) -> usize {
        CString::new(path)
            .ok()
            .map(|s| unsafe { ffi::rm_array_len(self.0, s.as_ptr()) })
            .unwrap_or(0)
    }
    pub fn array_object(self, path: &str, index: usize) -> Object {
        CString::new(path)
            .ok()
            .map(|s| Object(unsafe { ffi::rm_array_object(self.0, s.as_ptr(), index) }))
            .unwrap_or_default()
    }
    pub fn array_f32_read(self, path: &str) -> Option<Vec<f32>> {
        let path = CString::new(path).ok()?;
        let mut values = [0.0f32; 32];
        let mut len = values.len();
        if !unsafe { ffi::rm_array_f32_read(self.0, path.as_ptr(), values.as_mut_ptr(), &mut len) }
        {
            return None;
        }
        Some(values[..len].to_vec())
    }
    pub fn array_f32_read_bounded(self, path: &str, capacity: usize) -> Option<Vec<f32>> {
        if capacity > 512 {
            return None;
        }
        let path = CString::new(path).ok()?;
        let mut values = vec![0.0; capacity];
        let mut len = capacity;
        if !unsafe { ffi::rm_array_f32_read(self.0, path.as_ptr(), values.as_mut_ptr(), &mut len) }
        {
            return None;
        }
        values.truncate(len);
        Some(values)
    }
    pub fn array_f32_write(self, path: &str, values: &[f32]) -> bool {
        if values.len() > 512 {
            return false;
        }
        let Ok(path) = CString::new(path) else {
            return false;
        };
        unsafe { ffi::rm_array_f32_write(self.0, path.as_ptr(), values.as_ptr(), values.len()) }
    }
    pub fn prepare(self, function: &str) -> Option<CallFrame> {
        let function = CString::new(function).ok()?;
        let frame = unsafe { ffi::rm_prepare(self.0, function.as_ptr()) };
        (frame != 0).then_some(CallFrame(frame, PhantomData))
    }
    pub fn export_text(self, path: &str) -> Option<String> {
        let path = CString::new(path).ok()?;
        let mut text = [0u8; 8192];
        if !unsafe {
            ffi::rm_export_text(self.0, path.as_ptr(), text.as_mut_ptr().cast(), text.len())
        } {
            return None;
        }
        let end = text.iter().position(|b| *b == 0)?;
        String::from_utf8(text[..end].to_vec()).ok()
    }
}
pub fn find_first(name: &str) -> Object {
    CString::new(name)
        .ok()
        .map(|s| Object(unsafe { ffi::rm_find_first(s.as_ptr()) }))
        .unwrap_or_default()
}
pub fn find(name: &str) -> Object {
    CString::new(name)
        .ok()
        .map(|s| Object(unsafe { ffi::rm_find(s.as_ptr()) }))
        .unwrap_or_default()
}
pub fn load_asset(path: &str) -> Object {
    CString::new(path)
        .ok()
        .map(|s| Object(unsafe { ffi::rm_load_asset(s.as_ptr()) }))
        .unwrap_or_default()
}
pub fn new_object(class: Object, outer: Object) -> Object {
    Object(unsafe { ffi::rm_new_object(class.0, outer.0) })
}
pub fn spawn(class: Object, world: Object, pos: [f32; 3], rot: [f32; 3]) -> Object {
    Object(unsafe { ffi::rm_spawn(class.0, world.0, pos.as_ptr(), rot.as_ptr()) })
}
pub fn log(message: &str) {
    if let Ok(s) = CString::new(message) {
        unsafe { ffi::rm_log(s.as_ptr()) }
    }
}
pub fn hook(class: &str, function: &str, wake_after: bool) -> bool {
    let (Ok(class), Ok(function)) = (CString::new(class), CString::new(function)) else {
        return false;
    };
    unsafe { ffi::rm_hook(class.as_ptr(), function.as_ptr(), wake_after) }
}
pub fn guard_script(class: &str, function: &str) -> bool {
    let (Ok(class), Ok(function)) = (CString::new(class), CString::new(function)) else {
        return false;
    };
    unsafe { ffi::rm_guard_script(class.as_ptr(), function.as_ptr()) }
}
pub fn unhook_all() {
    unsafe { ffi::rm_unhook_all() }
}

// A native callback can re-enter while a reflected call is in progress. Game
// policy publishes these flags before such calls; the loader reads them without
// taking a second mutable borrow of the Rust client.
static EVENT_POLICY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn set_event_policy(flags: u32) {
    EVENT_POLICY.store(flags, std::sync::atomic::Ordering::Release);
}
pub(crate) fn event_policy() -> u32 {
    EVENT_POLICY.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(feature = "ue4ss")]
mod ffi {
    use super::*;
    unsafe extern "C" {
        pub fn rm_find_first(name: *const c_char) -> u64;
        pub fn rm_find(name: *const c_char) -> u64;
        pub fn rm_load_asset(path: *const c_char) -> u64;
        pub fn rm_valid(handle: u64) -> bool;
        pub fn rm_release(handle: u64);
        pub fn rm_read(
            handle: u64,
            path: *const c_char,
            out: *mut RmValue,
            text: *mut c_char,
            cap: usize,
        ) -> bool;
        pub fn rm_write(handle: u64, path: *const c_char, value: *const RmValue) -> bool;
        pub fn rm_invoke(
            handle: u64,
            function: *const c_char,
            args: *const RmArg,
            count: usize,
            result: *const c_char,
            out: *mut RmValue,
            text: *mut c_char,
            cap: usize,
        ) -> bool;
        pub fn rm_invoke_multi(
            handle: u64,
            function: *const c_char,
            args: *const RmArg,
            count: usize,
            outputs: *mut RmOutput,
            output_count: usize,
        ) -> bool;
        pub fn rm_prepare(handle: u64, function: *const c_char) -> u64;
        pub fn rm_param_write(frame: u64, path: *const c_char, value: *const RmValue) -> bool;
        pub fn rm_param_copy(
            destination: u64,
            destination_path: *const c_char,
            source: u64,
            source_path: *const c_char,
        ) -> bool;
        pub fn rm_call(frame: u64) -> bool;
        pub fn rm_param_read(
            frame: u64,
            path: *const c_char,
            out: *mut RmValue,
            text: *mut c_char,
            cap: usize,
        ) -> bool;
        pub fn rm_frame_release(frame: u64);
        pub fn rm_new_object(class: u64, outer: u64) -> u64;
        pub fn rm_spawn(class: u64, world: u64, pos: *const f32, rot: *const f32) -> u64;
        pub fn rm_name(handle: u64, full: bool, text: *mut c_char, cap: usize) -> bool;
        pub fn rm_world(context: u64) -> u64;
        pub fn rm_log(message: *const c_char);
        pub fn rm_class(handle: u64) -> u64;
        pub fn rm_array_len(handle: u64, path: *const c_char) -> usize;
        pub fn rm_array_object(handle: u64, path: *const c_char, index: usize) -> u64;
        pub fn rm_array_f32_read(
            handle: u64,
            path: *const c_char,
            values: *mut f32,
            len: *mut usize,
        ) -> bool;
        pub fn rm_array_f32_write(
            handle: u64,
            path: *const c_char,
            values: *const f32,
            len: usize,
        ) -> bool;
        pub fn rm_export_text(
            handle: u64,
            path: *const c_char,
            text: *mut c_char,
            cap: usize,
        ) -> bool;
        pub fn rm_hook(class: *const c_char, function: *const c_char, wake_after: bool) -> bool;
        pub fn rm_guard_script(class: *const c_char, function: *const c_char) -> bool;
        pub fn rm_unhook_all();
    }
}

#[cfg(not(feature = "ue4ss"))]
#[allow(clippy::missing_safety_doc, clippy::too_many_arguments)]
mod ffi {
    use super::*;
    pub unsafe fn rm_find_first(_: *const c_char) -> u64 {
        0
    }
    pub unsafe fn rm_find(_: *const c_char) -> u64 {
        0
    }
    pub unsafe fn rm_load_asset(_: *const c_char) -> u64 {
        0
    }
    pub unsafe fn rm_valid(_: u64) -> bool {
        false
    }
    pub unsafe fn rm_release(_: u64) {}
    pub unsafe fn rm_read(
        _: u64,
        _: *const c_char,
        _: *mut RmValue,
        _: *mut c_char,
        _: usize,
    ) -> bool {
        false
    }
    pub unsafe fn rm_write(_: u64, _: *const c_char, _: *const RmValue) -> bool {
        false
    }
    pub unsafe fn rm_invoke(
        _: u64,
        _: *const c_char,
        _: *const RmArg,
        _: usize,
        _: *const c_char,
        _: *mut RmValue,
        _: *mut c_char,
        _: usize,
    ) -> bool {
        false
    }
    pub unsafe fn rm_invoke_multi(
        _: u64,
        _: *const c_char,
        _: *const RmArg,
        _: usize,
        _: *mut RmOutput,
        _: usize,
    ) -> bool {
        false
    }
    pub unsafe fn rm_prepare(_: u64, _: *const c_char) -> u64 {
        0
    }
    pub unsafe fn rm_param_write(_: u64, _: *const c_char, _: *const RmValue) -> bool {
        false
    }
    pub unsafe fn rm_param_copy(_: u64, _: *const c_char, _: u64, _: *const c_char) -> bool {
        false
    }
    pub unsafe fn rm_call(_: u64) -> bool {
        false
    }
    pub unsafe fn rm_param_read(
        _: u64,
        _: *const c_char,
        _: *mut RmValue,
        _: *mut c_char,
        _: usize,
    ) -> bool {
        false
    }
    pub unsafe fn rm_frame_release(_: u64) {}
    pub unsafe fn rm_new_object(_: u64, _: u64) -> u64 {
        0
    }
    pub unsafe fn rm_spawn(_: u64, _: u64, _: *const f32, _: *const f32) -> u64 {
        0
    }
    pub unsafe fn rm_name(_: u64, _: bool, _: *mut c_char, _: usize) -> bool {
        false
    }
    pub unsafe fn rm_world(_: u64) -> u64 {
        0
    }
    pub unsafe fn rm_log(_: *const c_char) {}
    pub unsafe fn rm_class(_: u64) -> u64 {
        0
    }
    pub unsafe fn rm_array_len(_: u64, _: *const c_char) -> usize {
        0
    }
    pub unsafe fn rm_array_object(_: u64, _: *const c_char, _: usize) -> u64 {
        0
    }
    pub unsafe fn rm_array_f32_read(_: u64, _: *const c_char, _: *mut f32, _: *mut usize) -> bool {
        false
    }
    pub unsafe fn rm_array_f32_write(_: u64, _: *const c_char, _: *const f32, _: usize) -> bool {
        false
    }
    pub unsafe fn rm_export_text(_: u64, _: *const c_char, _: *mut c_char, _: usize) -> bool {
        false
    }
    pub unsafe fn rm_hook(_: *const c_char, _: *const c_char, _: bool) -> bool {
        false
    }
    pub unsafe fn rm_guard_script(_: *const c_char, _: *const c_char) -> bool {
        false
    }
    pub unsafe fn rm_unhook_all() {}
}
