#![deny(missing_docs)]

//! Sliding-window, watermark, and credit accounting for the NSNM v1 networking stack.
//!
//! The types in this crate are transport agnostic. They maintain the per-peer
//! bookkeeping that the runtime/server layers use to enforce deterministic
//! lockstep semantics in the presence of loss, jitter, and reordering.

use std::collections::BTreeMap;

use thiserror::Error;

/// Maximum number of buffered ticks allowed per peer.
pub const MAX_WINDOW_SLOTS: usize = 64;

/// Sliding-window controller for a single peer.
#[derive(Debug)]
pub struct WindowTracker {
    progress_tick: u32,
    window_min: u32,
    window_max: u32,
    ack_high: u32,
    send_high: u32,
    recv_high: u32,
    max_window: u32,
    max_credit: u32,
    credit_in_flight: u32,
    pending: BTreeMap<u32, PendingEntry>,
}

impl WindowTracker {
    /// Constructs a tracker anchored at `progress_tick`.
    pub fn new(progress_tick: u32, max_window: u32, max_credit: u32) -> Self {
        let window_max = progress_tick.saturating_add(max_window);
        let window_min = progress_tick.saturating_sub(max_window / 2);
        Self {
            progress_tick,
            window_min,
            window_max,
            ack_high: progress_tick,
            send_high: progress_tick,
            recv_high: progress_tick,
            max_window,
            max_credit: max_credit.max(1),
            credit_in_flight: 0,
            pending: BTreeMap::new(),
        }
    }

    /// Returns `(min, max)` bounds of the admissible window (inclusive).
    pub fn window(&self) -> (u32, u32) {
        (self.window_min, self.window_max)
    }

    /// Highest tick acknowledged by the peer.
    pub fn ack_high(&self) -> u32 {
        self.ack_high
    }

    /// Highest tick we have already sent.
    pub fn send_high(&self) -> u32 {
        self.send_high
    }

    /// Highest tick accepted from the peer.
    pub fn recv_high(&self) -> u32 {
        self.recv_high
    }

    /// Returns the number of credits currently in flight.
    pub fn credit_in_flight(&self) -> u32 {
        self.credit_in_flight
    }

    /// Attempts to admit an incoming client tick.
    pub fn admit(&mut self, tick: u32) -> Result<Admission, AdmissionError> {
        if tick < self.window_min {
            return Err(AdmissionError::OutOfWindowLow {
                tick,
                window_min: self.window_min,
            });
        }
        if tick > self.window_max {
            return Err(AdmissionError::OutOfWindowHigh {
                tick,
                window_max: self.window_max,
            });
        }
        if tick <= self.recv_high || self.pending.contains_key(&tick) {
            return Err(AdmissionError::Duplicate { tick });
        }
        if tick == self.recv_high + 1 {
            self.recv_high = tick;
            self.promote_pending();
            return Ok(Admission::Accepted { contiguous: true });
        }
        if self.pending.len() >= MAX_WINDOW_SLOTS {
            return Err(AdmissionError::WindowSaturated {
                tick,
                capacity: MAX_WINDOW_SLOTS,
            });
        }
        self.pending.insert(tick, PendingEntry::new());
        let promoted = self.promote_pending();
        if tick <= self.recv_high {
            return Ok(Admission::Accepted {
                contiguous: promoted,
            });
        }
        Ok(Admission::Buffered)
    }

    /// Slides the authority progress tick and window bounds.
    pub fn advance_progress(&mut self, new_progress: u32) {
        if new_progress <= self.progress_tick {
            return;
        }
        self.progress_tick = new_progress;
        self.window_min = self.progress_tick.saturating_sub(self.max_window);
        self.window_max = self.progress_tick.saturating_add(self.max_window);
        // Drop buffered ticks that fell behind the new window minimum.
        let min = self.window_min;
        self.pending.retain(|tick, _| *tick >= min);
        self.promote_pending();
    }

    /// Processes an acknowledgement from the peer up to `ack_tick` (inclusive).
    pub fn acknowledge(&mut self, ack_tick: u32) {
        if ack_tick <= self.ack_high {
            return;
        }
        let delta = ack_tick - self.ack_high;
        self.ack_high = ack_tick;
        self.credit_in_flight = self.credit_in_flight.saturating_sub(delta);
        if self.send_high < ack_tick {
            self.send_high = ack_tick;
        }
    }

    /// Consumes credit to send the next authoritative tick.
    pub fn consume_credit(&mut self, tick: u32) -> Result<(), CreditError> {
        if self.credit_in_flight >= self.max_credit {
            return Err(CreditError::CreditExhausted);
        }
        if tick != self.send_high + 1 {
            return Err(CreditError::OutOfOrderSend {
                tick,
                expected: self.send_high + 1,
            });
        }
        self.send_high = tick;
        self.credit_in_flight += 1;
        Ok(())
    }

    fn promote_pending(&mut self) -> bool {
        let mut promoted = false;
        loop {
            let next_tick = self.recv_high + 1;
            if self.pending.remove(&next_tick).is_some() {
                self.recv_high = next_tick;
                promoted = true;
                continue;
            }
            break;
        }
        promoted
    }
}

/// Result of attempting to admit a tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// Tick accepted; contiguous indicates whether the contiguous high-water mark advanced.
    Accepted {
        /// Indicates whether the contiguous high-water mark advanced.
        contiguous: bool,
    },
    /// Tick buffered awaiting earlier ticks.
    Buffered,
}

/// Admission errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AdmissionError {
    /// Tick fell below the admissible window.
    #[error("tick {tick} below window minimum {window_min}")]
    OutOfWindowLow {
        /// Tick being admitted.
        tick: u32,
        /// Current inclusive window minimum.
        window_min: u32,
    },
    /// Tick exceeded the admissible window.
    #[error("tick {tick} above window maximum {window_max}")]
    OutOfWindowHigh {
        /// Tick being admitted.
        tick: u32,
        /// Current inclusive window maximum.
        window_max: u32,
    },
    /// Tick already admitted or buffered.
    #[error("duplicate tick {tick}")]
    Duplicate {
        /// Tick already accepted or buffered.
        tick: u32,
    },
    /// Buffered set exceeded capacity.
    #[error("window saturated (tick {tick}, capacity {capacity})")]
    WindowSaturated {
        /// Tick that overflowed the window capacity.
        tick: u32,
        /// Maximum number of buffered ticks permitted.
        capacity: usize,
    },
}

/// Credit consumption errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CreditError {
    /// No credit available.
    #[error("credit exhausted")]
    CreditExhausted,
    /// Tick sent out of order.
    #[error("out-of-order send: tick {tick}, expected {expected}")]
    OutOfOrderSend {
        /// Tick attempted for delivery.
        tick: u32,
        /// Next expected tick according to send watermark.
        expected: u32,
    },
}

#[derive(Debug)]
struct PendingEntry;

impl PendingEntry {
    fn new() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admit_contiguous_ticks() {
        let mut tracker = WindowTracker::new(100, 32, 8);
        assert_eq!(
            tracker.admit(101).unwrap(),
            Admission::Accepted { contiguous: true }
        );
        assert_eq!(
            tracker.admit(102).unwrap(),
            Admission::Accepted { contiguous: true }
        );
        assert_eq!(tracker.recv_high(), 102);
    }

    #[test]
    fn buffers_and_promotes_ticks() {
        let mut tracker = WindowTracker::new(10, 8, 4);
        assert_eq!(
            tracker.admit(11).unwrap(),
            Admission::Accepted { contiguous: true }
        );
        assert_eq!(
            tracker.admit(12).unwrap(),
            Admission::Accepted { contiguous: true }
        );
        assert_eq!(tracker.admit(15).unwrap(), Admission::Buffered);
        assert_eq!(tracker.pending.len(), 1);
        assert_eq!(
            tracker.admit(13).unwrap(),
            Admission::Accepted { contiguous: true }
        );
        assert_eq!(
            tracker.admit(14).unwrap(),
            Admission::Accepted { contiguous: true }
        );
        assert_eq!(tracker.recv_high(), 15);
    }

    #[test]
    fn advance_progress_slides_window() {
        let mut tracker = WindowTracker::new(50, 16, 4);
        tracker.advance_progress(60);
        let (min, max) = tracker.window();
        assert_eq!(min, 44);
        assert_eq!(max, 76);
    }

    #[test]
    fn reject_out_of_window() {
        let mut tracker = WindowTracker::new(200, 32, 4);
        assert!(matches!(
            tracker.admit(150).unwrap_err(),
            AdmissionError::OutOfWindowLow { .. }
        ));
        assert!(matches!(
            tracker.admit(300).unwrap_err(),
            AdmissionError::OutOfWindowHigh { .. }
        ));
    }

    #[test]
    fn duplicate_detection() {
        let mut tracker = WindowTracker::new(0, 16, 4);
        tracker.admit(1).unwrap();
        assert!(matches!(
            tracker.admit(1).unwrap_err(),
            AdmissionError::Duplicate { .. }
        ));
    }

    #[test]
    fn credit_accounting() {
        let mut tracker = WindowTracker::new(0, 16, 2);
        tracker.consume_credit(1).unwrap();
        tracker.consume_credit(2).unwrap();
        assert_eq!(tracker.credit_in_flight(), 2);
        assert_eq!(
            tracker.consume_credit(3).unwrap_err(),
            CreditError::CreditExhausted
        );
        tracker.acknowledge(1);
        tracker.consume_credit(3).unwrap();
        assert_eq!(tracker.credit_in_flight(), 2);
        assert_eq!(tracker.ack_high(), 1);
    }

    #[test]
    fn out_of_order_send() {
        let mut tracker = WindowTracker::new(0, 16, 4);
        tracker.consume_credit(1).unwrap();
        assert_eq!(
            tracker.consume_credit(3).unwrap_err(),
            CreditError::OutOfOrderSend {
                tick: 3,
                expected: 2
            }
        );
    }
}
