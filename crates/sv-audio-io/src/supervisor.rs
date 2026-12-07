//! Olay döngüsü denetçisi: bekleme sonucu, zaman aşımı, cihaz yoklaması ve art arda hata
//! sınırı. Platformdan bağımsızdır; WASAPI arka ucu ve sahte arka uç aynı kuralları kullanır.
//! Sahibi: T002.
//!
//! Kurallar (T002-O1):
//! - Olay geldi → `Process` (RT gövdesi çalışır); art arda zaman aşımı sayacı sıfırlanır.
//! - Zaman aşımı → sayaç + hafif bir cihaz yoklaması (WASAPI yakalama: `GetNextPacketSize`,
//!   render: `GetCurrentPadding`).
//!   Yoklama hatası normal hata yolundan geçer (`DEVICE_INVALIDATED` → [`AudioError::DeviceLost`]).
//!   Art arda `max_consecutive_timeouts` zaman aşımında akış [`AudioError::DeviceLost`] ile
//!   biter: motor olay üretmiyorsa akış yeniden açılmalıdır (T011).
//! - Bekleme başarısız (`WAIT_FAILED`) → akış hemen biter; beklemeden dönen bir döngü
//!   (CPU yakan meşgul döngü) oluşmaz.
//! - RT gövdesi hatası → art arda `max_consecutive_errors` hatada ya da cihaz kaybında biter.
//!
//! Tüm yöntemler allocation/kilit içermez (yalnız sayaç ve atomik metrik).

use sv_core::error::AudioError;

use crate::hresult::audio_error_from_hresult;
use crate::stats::StreamMetrics;

/// `HRESULT_FROM_WIN32(WAIT_TIMEOUT)`: art arda zaman aşımı sınırı aşıldığında
/// `device_errors` içine son kod olarak yazılır (tanı için).
#[allow(clippy::cast_possible_wrap)]
pub const HR_WAIT_TIMEOUT: i32 = 0x8007_0102_u32 as i32;

/// Olay döngüsü sınırları.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopPolicy {
    /// Olay bekleme zaman aşımı (ms): durdurma gecikmesinin ve takılma sayacının birimi.
    pub event_timeout_ms: u32,
    /// Art arda bu kadar RT gövdesi/yoklama hatasında akış biter.
    pub max_consecutive_errors: u32,
    /// Art arda bu kadar olay zaman aşımında akış [`AudioError::DeviceLost`] ile biter.
    pub max_consecutive_timeouts: u32,
}

impl Default for LoopPolicy {
    /// 100 ms × 20 = olay gelmezse en geç ~2 s'de akış biter.
    fn default() -> Self {
        Self {
            event_timeout_ms: 100,
            max_consecutive_errors: 20,
            max_consecutive_timeouts: 20,
        }
    }
}

/// Bir olay beklemesinin sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    /// Olay geldi.
    Signaled,
    /// Zaman aşımı doldu, olay yok.
    TimedOut,
    /// Bekleme başarısız (`WAIT_FAILED`); `HRESULT`.
    Failed(i32),
}

/// Denetçinin kararı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// RT gövdesini çalıştır.
    Process,
    /// Gövdeyi atla, yeniden bekle.
    Continue,
    /// Akışı bu hatayla bitir.
    End(AudioError),
}

/// Olay döngüsü durumu (thread'e özel).
#[derive(Debug, Clone)]
pub struct LoopSupervisor {
    policy: LoopPolicy,
    errors: u32,
    timeouts: u32,
}

impl LoopSupervisor {
    /// Yeni denetçi. Sıfır sınırlar 1 kabul edilir.
    #[must_use]
    pub fn new(policy: LoopPolicy) -> Self {
        Self {
            policy: LoopPolicy {
                event_timeout_ms: policy.event_timeout_ms.max(1),
                max_consecutive_errors: policy.max_consecutive_errors.max(1),
                max_consecutive_timeouts: policy.max_consecutive_timeouts.max(1),
            },
            errors: 0,
            timeouts: 0,
        }
    }

    /// Etkin sınırlar.
    #[must_use]
    pub fn policy(&self) -> LoopPolicy {
        self.policy
    }

    /// Bekleme sonrası karar. `probe` yalnız zaman aşımında çağrılır (hafif cihaz yoklaması).
    pub fn after_wait(
        &mut self,
        outcome: WaitOutcome,
        metrics: &StreamMetrics,
        probe: impl FnOnce() -> Result<(), i32>,
    ) -> Step {
        match outcome {
            WaitOutcome::Signaled => {
                self.timeouts = 0;
                Step::Process
            }
            WaitOutcome::TimedOut => {
                metrics.add_event_timeout();
                self.timeouts = self.timeouts.saturating_add(1);
                if let Err(hr) = probe()
                    && let Some(e) = self.after_cycle(Err(hr), metrics)
                {
                    return Step::End(e);
                }
                if self.timeouts >= self.policy.max_consecutive_timeouts {
                    metrics.add_device_error(HR_WAIT_TIMEOUT);
                    return Step::End(AudioError::DeviceLost);
                }
                Step::Continue
            }
            WaitOutcome::Failed(hr) => {
                metrics.add_device_error(hr);
                Step::End(match audio_error_from_hresult(hr) {
                    AudioError::DeviceLost => AudioError::DeviceLost,
                    _ => AudioError::Backend(hr),
                })
            }
        }
    }

    /// RT gövdesi (ya da yoklama) sonucu; `Some` → akış biter.
    pub fn after_cycle(
        &mut self,
        r: Result<(), i32>,
        metrics: &StreamMetrics,
    ) -> Option<AudioError> {
        match r {
            Ok(()) => {
                self.errors = 0;
                None
            }
            Err(hr) => {
                metrics.add_device_error(hr);
                self.errors = self.errors.saturating_add(1);
                let err = audio_error_from_hresult(hr);
                if err == AudioError::DeviceLost
                    || self.errors >= self.policy.max_consecutive_errors
                {
                    Some(err)
                } else {
                    None
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::hresult::codes;

    fn sup(errors: u32, timeouts: u32) -> LoopSupervisor {
        LoopSupervisor::new(LoopPolicy {
            event_timeout_ms: 10,
            max_consecutive_errors: errors,
            max_consecutive_timeouts: timeouts,
        })
    }

    #[test]
    fn timeouts_are_bounded_and_reset_by_events() {
        let m = StreamMetrics::new(10_000);
        let mut s = sup(5, 3);
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Ok(())),
            Step::Continue
        );
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Ok(())),
            Step::Continue
        );
        // Olay gelince sayaç sıfırlanır.
        assert_eq!(
            s.after_wait(WaitOutcome::Signaled, &m, || panic!("yoklanmamalı")),
            Step::Process
        );
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Ok(())),
            Step::Continue
        );
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Ok(())),
            Step::Continue
        );
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Ok(())),
            Step::End(AudioError::DeviceLost)
        );
        assert_eq!(m.event_timeouts(), 5);
        assert_eq!(m.device_errors(), (1, HR_WAIT_TIMEOUT));
    }

    #[test]
    fn probe_detects_device_loss_on_first_timeout() {
        let m = StreamMetrics::new(10_000);
        let mut s = sup(5, 100);
        let step = s.after_wait(WaitOutcome::TimedOut, &m, || {
            Err(codes::AUDCLNT_E_DEVICE_INVALIDATED)
        });
        assert_eq!(step, Step::End(AudioError::DeviceLost));
        assert_eq!(m.device_errors(), (1, codes::AUDCLNT_E_DEVICE_INVALIDATED));
    }

    #[test]
    fn probe_transient_errors_count_towards_error_limit() {
        let m = StreamMetrics::new(10_000);
        let mut s = sup(2, 100);
        let hr = codes::E_INVALIDARG;
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Err(hr)),
            Step::Continue
        );
        assert_eq!(
            s.after_wait(WaitOutcome::TimedOut, &m, || Err(hr)),
            Step::End(audio_error_from_hresult(hr))
        );
    }

    #[test]
    fn wait_failure_ends_immediately() {
        let m = StreamMetrics::new(10_000);
        let mut s = sup(100, 100);
        let hr = codes::E_INVALIDARG;
        assert_eq!(
            s.after_wait(WaitOutcome::Failed(hr), &m, || Ok(())),
            Step::End(AudioError::Backend(hr))
        );
        assert_eq!(m.event_timeouts(), 0);
    }

    #[test]
    fn cycle_errors_reset_on_success_and_device_loss_is_immediate() {
        let m = StreamMetrics::new(10_000);
        let mut s = sup(3, 3);
        let hr = codes::E_INVALIDARG;
        assert_eq!(s.after_cycle(Err(hr), &m), None);
        assert_eq!(s.after_cycle(Err(hr), &m), None);
        assert_eq!(s.after_cycle(Ok(()), &m), None);
        assert_eq!(s.after_cycle(Err(hr), &m), None);
        assert_eq!(
            s.after_cycle(Err(codes::AUDCLNT_E_DEVICE_INVALIDATED), &m),
            Some(AudioError::DeviceLost)
        );
        assert_eq!(m.device_errors().0, 4);
    }

    #[test]
    fn zero_limits_are_clamped() {
        let s = sup(0, 0);
        assert_eq!(s.policy().max_consecutive_errors, 1);
        assert_eq!(s.policy().max_consecutive_timeouts, 1);
    }
}
