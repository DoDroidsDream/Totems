//! Totems without a window: the index, search, decoding, the playback engine
//! and playlists. No UI code and no UI dependency, so it also builds for a
//! phone. The desktop app is the `totems` package at the repository root.

pub mod artwork;
pub mod decode;
pub mod dsp;
pub mod export;
pub mod index;
pub mod indexer;
pub mod player;
pub mod playlist;
pub mod query;
pub mod region;
pub mod selection;
pub mod spectrum;
pub mod sync;
pub mod tap;
pub mod workers;
