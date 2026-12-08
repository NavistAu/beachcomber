//! The randomness behind `_.rand()` and `choice`: std only, not cryptographic.

use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};

/// One draw from the process source: a fresh `RandomState` (keyed from the OS)
/// hashing a counter. Under `test-hooks`, `COMB_RAND_SEED` swaps in a seeded
/// SplitMix64 shared by the whole process.
pub(super) fn next_u64() -> u64 {
    #[cfg(feature = "test-hooks")]
    if let Some(state) = seeded() {
        return splitmix(&mut state.lock().unwrap());
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    RandomState::new().hash_one(COUNTER.fetch_add(1, Ordering::Relaxed))
}

#[cfg(feature = "test-hooks")]
fn seeded() -> Option<&'static std::sync::Mutex<u64>> {
    static SEED: std::sync::OnceLock<Option<std::sync::Mutex<u64>>> = std::sync::OnceLock::new();
    SEED.get_or_init(|| {
        let seed = std::env::var("COMB_RAND_SEED").ok()?.parse::<u64>().ok()?;
        Some(std::sync::Mutex::new(seed))
    })
    .as_ref()
}

#[cfg(feature = "test-hooks")]
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// An int in `[lo, hi]` (`lo <= hi`), unbiased: Lemire's multiply-shift
/// rejection over `u64` draws.
pub(super) fn int_in(lo: i64, hi: i64, draw: &mut dyn FnMut() -> u64) -> i64 {
    let span = (hi as i128 - lo as i128 + 1) as u128;
    let r = if span == 1 << 64 {
        draw()
    } else {
        let mut m = draw() as u128 * span;
        if (m as u64 as u128) < span {
            let t = ((span as u64).wrapping_neg()) % span as u64;
            while (m as u64) < t {
                m = draw() as u128 * span;
            }
        }
        (m >> 64) as u64
    };
    (lo as i128 + r as i128) as i64
}

/// The top 53 bits of a draw over `2^53`: a float in `[0, 1)`.
pub(super) fn unit(x: u64) -> f64 {
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// A float in `[lo, hi)` (`lo < hi`) from `u` in `[0, 1)`; never `hi`.
pub(super) fn float_in(lo: f64, hi: f64, u: f64) -> f64 {
    let d = hi - lo;
    let v = if d.is_finite() {
        lo + u * d
    } else {
        lo * (1.0 - u) + hi * u
    };
    if v >= hi { lo } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(
        draws: &[u64],
    ) -> (
        impl FnMut() -> u64 + '_,
        std::rc::Rc<std::cell::Cell<usize>>,
    ) {
        let n = std::rc::Rc::new(std::cell::Cell::new(0));
        let n2 = n.clone();
        (
            move || {
                let i = n2.get();
                n2.set(i + 1);
                draws[i]
            },
            n,
        )
    }

    #[test]
    fn int_in_maps_the_largest_draw_to_hi() {
        let (mut d, _) = feed(&[u64::MAX]);
        assert_eq!(int_in(1, 6, &mut d), 6);
    }

    #[test]
    fn int_in_redraws_the_biased_tail() {
        let (mut d, used) = feed(&[0, u64::MAX]);
        assert_eq!(int_in(1, 6, &mut d), 6);
        assert_eq!(used.get(), 2);
    }

    #[test]
    fn int_in_spans_all_of_i64() {
        assert_eq!(int_in(i64::MIN, i64::MAX, &mut || 0), i64::MIN);
        assert_eq!(int_in(i64::MIN, i64::MAX, &mut || u64::MAX), i64::MAX);
        assert_eq!(int_in(4, 4, &mut || 12345), 4);
    }

    #[test]
    fn floats_stay_below_hi() {
        assert!(unit(u64::MAX) < 1.0);
        assert!(float_in(0.0, 1.0, unit(u64::MAX)) < 1.0);
        assert_eq!(float_in(1.0, 1.000_000_000_000_000_2, unit(u64::MAX)), 1.0);
        for u in [0.0, 0.5, unit(u64::MAX)] {
            let v = float_in(-1e308, 1e308, u);
            assert!(v.is_finite() && (-1e308..1e308).contains(&v), "{u}: {v}");
        }
    }

    #[cfg(feature = "test-hooks")]
    #[test]
    fn seed_replaces_the_source() {
        temp_env::with_var("COMB_RAND_SEED", Some("0"), || {
            assert_eq!(next_u64(), 0xE220_A839_7B1D_CDAF);
            assert_eq!(next_u64(), 0x6E78_9E6A_A1B9_65F4);
        });
    }
}
