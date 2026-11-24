mod dispatch;
mod manager;
mod seat;

pub use seat::{SeatId, SeatInfo};

pub(crate) use seat::Seat;
pub(crate) use manager::SeatManager;
