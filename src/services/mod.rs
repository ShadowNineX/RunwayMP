//! Client services which do not touch Unreal objects.  They are deliberately
//! owned by the Rust core so the UE4SS adapter only has to marshal events.

pub mod catalog;
pub mod content;
pub mod custom_map_client;
pub mod custom_maps;
pub(crate) mod http;
pub mod platform;
pub mod steam;
