//! Parley's Discord gateway, commands, and recording lifecycle.

mod commands;
mod controller;
mod decisions;
mod gateway;
mod meetings;

pub use controller::{BotConfig, BotController, Credentials};
pub use meetings::LiveMeeting;
