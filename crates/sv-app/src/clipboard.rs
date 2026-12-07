//! Davet metni için pano (Windows). Sahibi: T006.
//!
//! Davet metni sır taşır (ARCHITECTURE §4): panoya konurken Windows'un pano geçmişine,
//! bulut panosuna ve pano izleme uygulamalarına gitmemesi istenir. Microsoft'un belgelediği
//! biçimler ("Clipboard formats", Win32):
//! - `ExcludeClipboardContentFromMonitorProcessing`: herhangi bir veri → izleyiciler
//!   (pano geçmişi dahil) içeriği işlemez;
//! - `CanIncludeInClipboardHistory`: `DWORD 0` → pano geçmişine alınmaz;
//! - `CanUploadToCloudClipboard`: `DWORD 0` → cihazlar arası buluta yüklenmez.
//!
//! Bu bayraklar uyan programlar içindir; panoyu doğrudan okuyan bir program metni yine
//! görebilir (SECURITY: davet 5 dk geçerli ve tek kullanımlıktır). Oda kapanınca pano hâlâ
//! bizim yazdığımız içerikteyse ([`Clipboard::clear_if_unchanged`]) temizlenir.
//!
//! Hata ayrıntısı loglanmaz (davet metni hiçbir yerde loglanmaz).

/// Pano hatası (ayrıntısız).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardError;

/// Panoya yazdığımız içeriğin pano sıra numarası (değişmediyse temizlenebilir).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written(u32);

#[cfg(windows)]
mod imp {
    use super::{ClipboardError, Written};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    use windows::core::w;

    /// Açık pano oturumu; düşerken kapatılır.
    struct Open;

    impl Open {
        fn new() -> Result<Self, ClipboardError> {
            // Başka bir süreç panoyu kısa süre tutuyor olabilir: birkaç deneme.
            for _ in 0..5 {
                // SAFETY: sahip pencere yok (`None`); başarıda `CloseClipboard` `Drop`'ta çağrılır.
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Ok(Self);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(ClipboardError)
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: bu thread panoyu `Open::new`'da açtı.
            let _ = unsafe { CloseClipboard() };
        }
    }

    /// Baytları taşınabilir global belleğe kopyalar; sahipliği `SetClipboardData` alır.
    fn global_copy(bytes: &[u8]) -> Result<HGLOBAL, ClipboardError> {
        // SAFETY: boyut sıfır değil (en az 1); dönen tanıtıcı geçerli ya da hata.
        let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }
            .map_err(|_| ClipboardError)?;
        // SAFETY: `h` az önce ayrıldı; kilit başarısızsa null döner.
        let p = unsafe { GlobalLock(h) }.cast::<u8>();
        if p.is_null() {
            // SAFETY: `h` bizim; panoya verilmedi.
            let _ = unsafe { GlobalFree(Some(h)) };
            return Err(ClipboardError);
        }
        // SAFETY: `p` en az `bytes.len()` baytlık kilitli bloğu gösterir; bölgeler çakışmaz.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
        // SAFETY: yukarıda kilitlendi. Kilit sayacı 0'a inince "hata" dönebilir; yok sayılır.
        let _ = unsafe { GlobalUnlock(h) };
        Ok(h)
    }

    fn set(format: u32, bytes: &[u8]) -> Result<(), ClipboardError> {
        let h = global_copy(bytes)?;
        // SAFETY: pano açık ve boşaltıldı; başarıda belleğin sahibi sistemdir.
        match unsafe { SetClipboardData(format, Some(HANDLE(h.0))) } {
            Ok(_) => Ok(()),
            Err(_) => {
                // SAFETY: sistem sahiplenmedi; bizde kaldı.
                let _ = unsafe { GlobalFree(Some(h)) };
                Err(ClipboardError)
            }
        }
    }

    pub fn copy_secret(text: &str) -> Result<Written, ClipboardError> {
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        utf16.push(0);
        let bytes: Vec<u8> = utf16.iter().flat_map(|u| u.to_le_bytes()).collect();
        // Kopyaları sıfırla (sır).
        utf16.iter_mut().for_each(|u| *u = 0);
        let _open = Open::new()?;
        // SAFETY: pano bu thread'de açık.
        unsafe { EmptyClipboard() }.map_err(|_| ClipboardError)?;
        // SAFETY: sabit, NUL sonlu geniş dizgeler.
        let (exclude, history, cloud) = unsafe {
            (
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
            )
        };
        if exclude == 0 || history == 0 || cloud == 0 {
            return Err(ClipboardError);
        }
        // Önce hariç tutma biçimleri: metin hiçbir an bayraksız durmaz (pano açıkken
        // başka süreç okuyamaz; kapanış hepsini birlikte yayımlar).
        set(exclude, &[0u8])?;
        set(history, &0u32.to_le_bytes())?;
        set(cloud, &0u32.to_le_bytes())?;
        let r = set(CF_UNICODETEXT.0.into(), &bytes);
        let mut bytes = bytes;
        bytes.iter_mut().for_each(|b| *b = 0);
        r?;
        drop(_open);
        // SAFETY: argümansız salt-okur çağrı.
        Ok(Written(unsafe { GetClipboardSequenceNumber() }))
    }

    pub fn paste_text() -> Result<String, ClipboardError> {
        let _open = Open::new()?;
        // SAFETY: pano açık; tanıtıcının sahibi sistemdir, yalnız okunur.
        let h = unsafe { GetClipboardData(CF_UNICODETEXT.0.into()) }.map_err(|_| ClipboardError)?;
        let hg = HGLOBAL(h.0);
        // SAFETY: geçerli global tanıtıcı.
        let size = unsafe { GlobalSize(hg) };
        // Davet metni ≤ 512 karakter; çok büyük pano içeriği okunmaz.
        if size == 0 || size > 8 * 1024 {
            return Err(ClipboardError);
        }
        // SAFETY: geçerli global tanıtıcı; kilit başarısızsa null.
        let p = unsafe { GlobalLock(hg) }.cast::<u16>();
        if p.is_null() {
            return Err(ClipboardError);
        }
        let n = size / 2;
        // SAFETY: `p`, `size` baytlık kilitli bloğu gösterir (hizalı: GlobalAlloc ≥ 8 B).
        let slice = unsafe { core::slice::from_raw_parts(p, n) };
        let end = slice.iter().position(|c| *c == 0).unwrap_or(n);
        let text = String::from_utf16_lossy(slice.get(..end).unwrap_or(&[]));
        // SAFETY: yukarıda kilitlendi.
        let _ = unsafe { GlobalUnlock(hg) };
        Ok(text)
    }

    pub fn clear_if_unchanged(w: Written) {
        // SAFETY: argümansız salt-okur çağrı.
        if unsafe { GetClipboardSequenceNumber() } != w.0 {
            return;
        }
        if let Ok(_open) = Open::new() {
            // SAFETY: pano bu thread'de açık.
            let _ = unsafe { EmptyClipboard() };
        }
    }
}

#[cfg(not(windows))]
mod imp {
    //! Windows dışı (yalnız geliştirme derlemesi): pano desteklenmez.
    use super::{ClipboardError, Written};

    pub fn copy_secret(_text: &str) -> Result<Written, ClipboardError> {
        Err(ClipboardError)
    }

    pub fn paste_text() -> Result<String, ClipboardError> {
        Err(ClipboardError)
    }

    pub fn clear_if_unchanged(_w: Written) {}
}

/// Pano işlemleri.
pub struct Clipboard;

impl Clipboard {
    /// Sır metnini hariç tutma bayraklarıyla panoya yazar.
    pub fn copy_secret(text: &str) -> Result<Written, ClipboardError> {
        imp::copy_secret(text)
    }

    /// Panodaki metni okur (≤ 8 KiB).
    pub fn paste_text() -> Result<String, ClipboardError> {
        imp::paste_text()
    }

    /// Pano hâlâ bizim yazdığımız içerikteyse boşaltır.
    pub fn clear_if_unchanged(w: Written) {
        imp::clear_if_unchanged(w);
    }
}
