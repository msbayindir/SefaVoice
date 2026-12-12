//! Ses thread'i MMCSS kaydı (thread başlatılırken; `!Send` tanıtıcı). Sahibi: T002.
//!
//! ADR-003 Ek A: kayıt ses thread'i **başlatılırken**, RT döngüsünden önce yapılır (callback
//! içinde ilk çağrıda değil); tanıtıcı `!Send` koruyucuda tutulur ve `Drop`'ta **aynı
//! thread'de** `AvRevertMmThreadCharacteristics` ile geri alınır. Koruyucu thread gövdesinin
//! yerel değişkenidir: erken dönüş, hata ve panik (unwind) yollarında da geri alınır.
//! Süreç önceliği değiştirilmez (CLAUDE.md: yalnız ses/pipeline thread'leri MMCSS).
#![cfg(windows)]

use core::marker::PhantomData;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::{PCWSTR, w};

/// MMCSS görevi (`HKLM\...\Multimedia\SystemProfile\Tasks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MmcssTask {
    /// "Pro Audio": düşük gecikmeli ses için en yüksek öncelikli görev (S6 spike'ı ile aynı).
    ProAudio,
    /// "Audio".
    Audio,
}

impl MmcssTask {
    fn name(self) -> PCWSTR {
        match self {
            Self::ProAudio => w!("Pro Audio"),
            Self::Audio => w!("Audio"),
        }
    }
}

/// Çağıran thread'in MMCSS kaydı. `!Send`/`!Sync`: başka thread'e taşınamaz, böylece
/// geri alma kaydı yapan thread'de olur.
#[derive(Debug)]
pub struct MmcssGuard {
    handle: HANDLE,
    task_index: u32,
    _not_send: PhantomData<*const ()>,
}

impl MmcssGuard {
    /// Çağıran thread'i `task` görevine kaydeder. Başarısızlık (ör. MMCSS servisi kapalı)
    /// ham `HRESULT` ile döner; çağıran normal öncelikle sürdürür ve sayaca yazar.
    pub fn register(task: MmcssTask) -> Result<Self, i32> {
        let mut task_index: u32 = 0;
        // SAFETY: `task.name()` statik, NUL sonlu bir UTF-16 dizesidir (`w!`); `task_index`
        // çağrı boyunca geçerli yerel değişkendir. Dönen tanıtıcı yalnız bu thread'de
        // `Drop`'ta bir kez geri alınır.
        match unsafe { AvSetMmThreadCharacteristicsW(task.name(), &mut task_index) } {
            Ok(handle) => Ok(Self {
                handle,
                task_index,
                _not_send: PhantomData,
            }),
            Err(e) => Err(e.code().0),
        }
    }

    /// MMCSS görev indeksi (tanı için).
    pub const fn task_index(&self) -> u32 {
        self.task_index
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        // SAFETY: `handle`, bu thread'de `AvSetMmThreadCharacteristicsW`'den alınmış ve henüz
        // geri alınmamış tanıtıcıdır; `MmcssGuard` `!Send` olduğundan `Drop` aynı thread'de
        // çalışır ve yalnızca bir kez çağrılır.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.handle) };
    }
}
