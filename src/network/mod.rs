pub mod addr_book;
pub mod clock_check;
pub mod clutch_jobs;
pub mod doorbell;
pub mod fgtw;
pub mod handle_query;
pub mod history_pages;
pub mod http;
pub mod inspect;
pub mod message_package;
pub mod pairing_beacon;
pub mod pairing_nfc;
pub mod peer_release;
/// Photon Transport, the sibling crate `pt` (../pt), under the path it always had here.
pub use ::pt;
/// THE RANK, which went to `pt` with the transport it squeezes.
pub use ::pt::rank;
pub mod pigeon;

pub mod status;
pub mod tcp;
pub mod traverse;
pub mod udp;
pub mod updates;
pub mod wfd;

pub mod time_base;
pub mod true_clock;
pub use clock_check::spawn_clock_check;
pub use clock_check::{ClockCheckResult, ClockJumpDetector, ClockWake};
pub use clutch_jobs::{
    ClutchCeremonyResult, ClutchKemDecapResult, ClutchKemEncapResult, ClutchKeygenResult,
};
pub use handle_query::{HandleQuery, QueryResult};
pub use pt::PTManager;
pub use status::{StatusChecker, StatusUpdate};

/// The time Photon hands Photon Transport: how long this process has been up, on the OS's monotonic clock.
/// The origin is the first call and never moves.
pub fn pt_now() -> pt::Moment {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}
