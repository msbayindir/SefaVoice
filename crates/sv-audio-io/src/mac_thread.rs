//! macOS counterpart of the MMCSS registration (T015 fix round 2, ADR-011 amendment by the
//! integrator): the two pipeline threads (TX/RX) ask the scheduler for audio-thread treatment
//! once, at thread start, before the real-time loop. Never per frame; nothing for the process
//! or the UI thread.
//!
//! Two steps, the second one optional:
//! 1. `pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0)` — the highest QoS class
//!    for ordinary threads (shorter timer coalescing, preferred cores).
//! 2. `thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)` — the Mach real-time band, with
//!    values from [`time_constraint`] for a [`AUDIO_PERIOD`] period, converted to mach
//!    absolute-time units with `mach_timebase_info` (on Apple Silicon one unit is not 1 ns).
//!
//! If step 2 fails, step 1 stays in effect and the caller reports a degraded status
//! ([`Promotion::QosOnly`]); if step 1 fails too, nothing changed and the caller continues at
//! normal priority. The pipeline never fails because of this.
//!
//! **Values** (DOĞRULANMADI — UNVERIFIED): the duty-cycle ratios 0.75 (computation) and 0.85
//! (constraint) of the period are the ones Chromium's `SetCurrentThreadRealtimeAudio`
//! (`base/threading/platform_thread_mac.mm`) historically used with a 2.9 ms quantum. They are
//! quoted from memory: the source could not be read in this session (no network), and newer
//! Chromium versions may derive them from the buffer duration instead. Scaling them to our
//! 10 ms period is our own choice. `preemptible = 1` (Chromium used 0): a time-constraint
//! thread that may be preempted is the safer choice for a game running next to us. To be
//! re-checked against the source and measured with the `park_timeout` probe (`tests` below).
//!
//! The policies belong to the thread and end with it. [`MacThreadGuard`] is `!Send` (same shape
//! as `MmcssGuard`) and reverts nothing on drop: the pipeline thread ends right after it.
//!
//! Only [`time_constraint`], [`code`] and [`overshoot_summary`] are platform-independent (and
//! unit-tested on every OS); the FFI calls exist only on macOS.

use core::marker::PhantomData;
use core::time::Duration;

/// Pipeline period the constraint is computed for (one 10 ms Opus frame).
pub const AUDIO_PERIOD: Duration = Duration::from_millis(10);

/// Computation share of the period, per mille (see the module docs; UNVERIFIED).
pub const COMPUTATION_PERMILLE: u64 = 750;
/// Constraint (deadline) share of the period, per mille (see the module docs; UNVERIFIED).
pub const CONSTRAINT_PERMILLE: u64 = 850;

/// Error code flag: the QoS class could not be set either (low bits: the pthread error).
pub const QOS_FAILED: i32 = 0x1_0000;

/// Thread time-constraint values in mach absolute-time units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeConstraint {
    pub period: u32,
    pub computation: u32,
    pub constraint: u32,
}

/// Converts `period` and the ratios above to mach absolute-time units for a timebase of
/// `numer/denom` nanoseconds per unit. `None` for a zero timebase, a zero period or values
/// that do not fit the kernel's `u32` fields.
pub fn time_constraint(period: Duration, numer: u32, denom: u32) -> Option<TimeConstraint> {
    if numer == 0 || denom == 0 || period.is_zero() {
        return None;
    }
    let ns = u64::try_from(period.as_nanos()).ok()?;
    let to_abs = |ns: u64| -> Option<u32> {
        let abs = u128::from(ns) * u128::from(denom) / u128::from(numer);
        u32::try_from(abs).ok().filter(|v| *v > 0)
    };
    Some(TimeConstraint {
        period: to_abs(ns)?,
        computation: to_abs(ns.checked_mul(COMPUTATION_PERMILLE)? / 1000)?,
        constraint: to_abs(ns.checked_mul(CONSTRAINT_PERMILLE)? / 1000)?,
    })
}

/// What the promotion achieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Promotion {
    /// QoS user-interactive and the time-constraint policy are both in effect.
    TimeConstraint,
    /// Only the QoS class is in effect; the time-constraint call returned `kern_return`
    /// (degraded).
    QosOnly { kern_return: i32 },
}

/// Error code reported for a failed QoS call (`pthread` error number `err`).
pub const fn code(err: i32) -> i32 {
    QOS_FAILED | (err & 0xFFFF)
}

/// Proof that the calling thread was promoted. `!Send`/`!Sync`, like `MmcssGuard`.
#[derive(Debug)]
pub struct MacThreadGuard {
    promotion: Promotion,
    _not_send: PhantomData<*const ()>,
}

impl MacThreadGuard {
    /// What is in effect for this thread.
    pub const fn promotion(&self) -> Promotion {
        self.promotion
    }

    /// Promotes the calling thread (see the module docs). `Err(code(errno))`: not even the
    /// QoS class could be set; the thread continues at normal priority.
    #[cfg(target_os = "macos")]
    pub fn promote_current(period: Duration) -> Result<Self, i32> {
        let rc = ffi::set_qos_user_interactive();
        if rc != 0 {
            return Err(code(rc));
        }
        let promotion = match ffi::set_time_constraint(period) {
            Ok(()) => Promotion::TimeConstraint,
            Err(kern_return) => Promotion::QosOnly { kern_return },
        };
        Ok(Self {
            promotion,
            _not_send: PhantomData,
        })
    }
}

#[cfg(target_os = "macos")]
mod ffi {
    use core::time::Duration;

    /// `QOS_CLASS_USER_INTERACTIVE` from `<sys/qos.h>` (libc 0.2.191 defines the enum but does
    /// not re-export `pthread_set_qos_class_self_np` at its root on this target).
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

    // SAFETY: the declaration matches `<pthread/qos.h>`:
    // `int pthread_set_qos_class_self_np(qos_class_t __qos_class, int __relative_priority);`
    // where `qos_class_t` is an `unsigned int` enum. The symbol is in libSystem (macOS 10.10+).
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative_priority: libc::c_int)
        -> libc::c_int;
    }

    /// 0 on success, otherwise the pthread error number.
    pub(super) fn set_qos_user_interactive() -> i32 {
        // SAFETY: plain value arguments; the call only changes the calling thread's QoS.
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) }
    }

    /// `thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)` for the calling thread.
    #[allow(deprecated)] // libc marks the mach timebase items deprecated in favour of `mach2`.
    pub(super) fn set_time_constraint(period: Duration) -> Result<(), i32> {
        let mut tb = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `tb` is a valid, writable `mach_timebase_info` for the duration of the call.
        let kr = unsafe { libc::mach_timebase_info(&mut tb) };
        if kr != 0 {
            return Err(kr);
        }
        // KERN_INVALID_ARGUMENT (4): the values do not fit.
        let c = super::time_constraint(period, tb.numer, tb.denom).ok_or(4)?;
        let mut policy = libc::thread_time_constraint_policy {
            period: c.period,
            computation: c.computation,
            constraint: c.constraint,
            preemptible: 1,
        };
        // SAFETY: `pthread_self()` is the calling thread; `pthread_mach_thread_np` returns its
        // Mach port without taking a new reference (nothing to deallocate). `policy` is a valid
        // `thread_time_constraint_policy` that lives across the call, and the count is the
        // libc constant for exactly this structure. The call only changes this thread.
        let kr = unsafe {
            let thread = libc::pthread_mach_thread_np(libc::pthread_self());
            libc::thread_policy_set(
                thread,
                libc::THREAD_TIME_CONSTRAINT_POLICY as libc::thread_policy_flavor_t,
                (&raw mut policy).cast::<libc::integer_t>(),
                libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT,
            )
        };
        if kr == 0 { Ok(()) } else { Err(kr) }
    }
}

/// Overshoot statistics of a wait loop (diagnostics only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overshoot {
    pub min: Duration,
    pub median: Duration,
    pub p99: Duration,
    pub max: Duration,
}

/// Min / median / p99 / max of `samples` (sorted in place). `None` when empty.
pub fn overshoot_summary(samples: &mut [Duration]) -> Option<Overshoot> {
    let n = samples.len();
    if n == 0 {
        return None;
    }
    samples.sort_unstable();
    let at = |q_permille: usize| samples[((n - 1) * q_permille) / 1000];
    Some(Overshoot {
        min: samples[0],
        median: at(500),
        p99: at(990),
        max: samples[n - 1],
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn constraint_for_apple_silicon_and_intel_timebases() {
        // Apple Silicon: 125/3 ns per unit (24 MHz) → 10 ms = 240_000 units.
        let c = time_constraint(AUDIO_PERIOD, 125, 3).unwrap();
        assert_eq!(
            c,
            TimeConstraint {
                period: 240_000,
                computation: 180_000,
                constraint: 204_000,
            }
        );
        // Intel: 1/1 → nanoseconds.
        let c = time_constraint(AUDIO_PERIOD, 1, 1).unwrap();
        assert_eq!(
            (c.period, c.computation, c.constraint),
            (10_000_000, 7_500_000, 8_500_000)
        );
        assert!(c.computation <= c.constraint && c.constraint <= c.period);
    }

    #[test]
    fn constraint_rejects_bad_inputs() {
        assert_eq!(time_constraint(AUDIO_PERIOD, 0, 1), None);
        assert_eq!(time_constraint(AUDIO_PERIOD, 1, 0), None);
        assert_eq!(time_constraint(Duration::ZERO, 1, 1), None);
        // Rounds down to zero units (the kernel would reject a zero period).
        assert_eq!(time_constraint(Duration::from_nanos(1), 1000, 1), None);
        // Does not fit the kernel's u32 fields.
        assert_eq!(time_constraint(Duration::from_secs(10), 1, 1), None);
        // The per-mille product would overflow u64 (no panic, no wrap-around): a period that
        // still fits u32 units only because the timebase is huge.
        let huge = Duration::from_secs(60 * 60 * 24 * 365);
        assert_eq!(time_constraint(huge, u32::MAX, 1), None);
        // Only the constraint product overflows (ns * 750 fits u64, ns * 850 does not).
        let edge = Duration::from_secs(23_000_000);
        assert_eq!(time_constraint(edge, u32::MAX, 1), None);
    }

    #[test]
    fn qos_error_code_is_flagged() {
        assert_eq!(code(1), 0x1_0001);
        assert_eq!(code(0), QOS_FAILED);
        assert_ne!(code(4) & QOS_FAILED, 0);
    }

    #[test]
    fn summary_percentiles() {
        assert_eq!(overshoot_summary(&mut []), None);
        let mut v: Vec<Duration> = (0..100u64).rev().map(Duration::from_micros).collect();
        let s = overshoot_summary(&mut v).unwrap();
        assert_eq!(s.min, Duration::from_micros(0));
        assert_eq!(s.median, Duration::from_micros(49));
        assert_eq!(s.p99, Duration::from_micros(98));
        assert_eq!(s.max, Duration::from_micros(99));
    }

    /// Scheduler probe (CI diagnostic, macOS; ignored by default). For a plain thread and for
    /// a thread promoted with [`MacThreadGuard::promote_current`], 300 iterations each of
    /// `park_timeout(10 ms)`, `park_timeout(50 ms)` and `sleep(10 ms)` (the fake device's
    /// pacing call); prints the overshoot min/median/p99/max. Run with
    /// `cargo test -p sv-audio-io --lib mac_thread -- --ignored --nocapture --test-threads=1`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "diagnostic: ~45 s of timed waits; run in CI with --ignored --nocapture"]
    fn scheduler_probe() {
        use std::time::Instant;

        const N: usize = 300;
        fn measure(label: &str, wait: Duration, sleep: bool) {
            let mut over = Vec::with_capacity(N);
            for _ in 0..N {
                let t0 = Instant::now();
                if sleep {
                    std::thread::sleep(wait);
                } else {
                    std::thread::park_timeout(wait);
                }
                over.push(t0.elapsed().saturating_sub(wait));
            }
            let s = overshoot_summary(&mut over).unwrap();
            println!(
                "PROBE {label} wait={wait:?} n={N} overshoot min={:?} median={:?} p99={:?} max={:?}",
                s.min, s.median, s.p99, s.max
            );
        }
        fn run(label: &'static str, promote: bool) {
            std::thread::Builder::new()
                .name(label.to_owned())
                .spawn(move || {
                    // Held for the whole measurement (same as the pipeline threads).
                    let _guard = if promote {
                        match MacThreadGuard::promote_current(AUDIO_PERIOD) {
                            Ok(g) => {
                                println!("PROBE {label} promotion={:?}", g.promotion());
                                Some(g)
                            }
                            Err(e) => {
                                println!("PROBE {label} promotion FAILED code={e:#x}");
                                None
                            }
                        }
                    } else {
                        None
                    };
                    measure(label, Duration::from_millis(10), false);
                    measure(label, Duration::from_millis(50), false);
                    measure(&format!("{label} sleep"), Duration::from_millis(10), true);
                })
                .unwrap()
                .join()
                .unwrap();
        }
        run("plain", false);
        run("promoted", true);
    }
}
