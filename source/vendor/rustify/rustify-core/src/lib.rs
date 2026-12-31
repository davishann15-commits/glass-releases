//! Core transport/client layer for the Rust Spotify engine.
//! Phase 0: token loading, spclient REST, pathfinder persisted GraphQL.

pub mod actions;
pub mod auth;
pub mod cache;
pub mod canvas;
pub mod catalog;
pub mod client;
pub mod discord;
pub mod dj;
pub mod downloads;
pub mod error;
pub mod feed;
pub mod local_files;
pub mod login;
pub mod loudness;
pub mod lyrics;
mod lyrics_timing;
pub mod mix;
pub mod moods;
pub mod pathfinder;
pub mod playplay;
pub mod podcast;
pub mod proxy;
pub mod readings;
pub mod spclient;
pub mod time_zone;
pub mod user_data;
mod proto;
pub mod friends;

pub use auth::{AccessToken, AuthSession, Dbrts};
pub use login::{await_device_login, load_stored_session, refresh_stored_session, save_stored_session, start_device_login, StoredSession};
pub use cache::AudioCache;
pub use client::ApiClient;
pub use error::SpotifyError;
pub use loudness::{Loudness, SongLoudness, VolumeLevel};
pub use pathfinder::Pathfinder;
pub use spclient::{AutoplayContext, SpClient};
