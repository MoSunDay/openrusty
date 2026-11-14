//! Accept-loop admission control shared by all three accept paths
//! (`h2c`, `tls::accept`, `transparent`): backoff after fatal accept
//! errors and the global accepted-connection ceiling.

use crate::shutdown::InFlight;
use std::io::{Error, ErrorKind};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// EMFILE/ENFILE carry no stable `ErrorKind` (they decode to
/// `Uncategorized` on unix); these are the Linux/BSD errno values.
const EMFILE: i32 = 24;
const ENFILE: i32 = 23;

/// Backoff after an accept error, if the error warrants one.
///
/// fd/memory exhaustion would otherwise hot-spin the loop (every retry
/// fails immediately while nothing makes progress), and ECONNABORTED can
/// burst the same way. Everything else is transient: the caller keeps
/// its debug-only logging.
pub(crate) fn accept_backoff(e: &Error) -> Option<Duration> {
    match e.kind() {
        ErrorKind::OutOfMemory => Some(Duration::from_secs(1)),
        ErrorKind::ConnectionAborted => Some(Duration::from_millis(50)),
        _ => match e.raw_os_error() {
            Some(EMFILE) | Some(ENFILE) => Some(Duration::from_secs(1)),
            _ => None,
        },
    }
}

/// True when the process-wide accepted-connection count has reached the
/// configured ceiling: the accept loop must close the fresh socket
/// without counting it. `max == 0` means unlimited.
pub(crate) fn over_cap(max: usize, in_flight: &InFlight) -> bool {
    max != 0 && in_flight.load(Ordering::Relaxed) >= max
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shutdown;

    #[test]
    fn fd_or_memory_exhaustion_backs_off_for_a_second() {
        for errno in [EMFILE, ENFILE] {
            let e = Error::from_raw_os_error(errno);
            assert_eq!(accept_backoff(&e), Some(Duration::from_secs(1)));
        }
        assert_eq!(
            accept_backoff(&Error::from(ErrorKind::OutOfMemory)),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn aborted_connection_backs_off_briefly() {
        let e = Error::from_raw_os_error(103);
        assert_eq!(accept_backoff(&e), Some(Duration::from_millis(50)));
        assert_eq!(
            accept_backoff(&Error::from(ErrorKind::ConnectionAborted)),
            Some(Duration::from_millis(50))
        );
    }

    #[test]
    fn transient_errors_get_no_backoff() {
        for e in [
            Error::from(ErrorKind::WouldBlock),
            Error::from(ErrorKind::Interrupted),
            Error::other("boom"),
        ] {
            assert_eq!(accept_backoff(&e), None);
        }
    }

    #[test]
    fn cap_boundary_is_inclusive_and_zero_is_unlimited() {
        let sig = shutdown::new_signal();
        assert!(!over_cap(0, &sig.in_flight), "0 means unlimited");
        sig.in_flight.store(3, Ordering::Relaxed);
        assert!(!over_cap(4, &sig.in_flight), "below the cap");
        assert!(over_cap(3, &sig.in_flight), "at the cap");
        assert!(over_cap(2, &sig.in_flight), "over the cap");
        assert!(!over_cap(0, &sig.in_flight), "0 stays unlimited when busy");
    }
}
