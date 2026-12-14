//! Davet metni için pano (Windows; T015-B: macOS deneme sürümü). Sahibi: T006.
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
//! görebilir (SECURITY: davet 5 dk geçerli ve tek kullanımlıktır).
//! Oda kapanınca pano **temizlenmez** (ADR-002 / REVIEW S-08: kullanıcının panosuna
//! müdahale reddedildi; bayraklar + kısa ömür + tek kullanım yeterli).
//!
//! Pano sahibi: `OpenClipboard(NULL)` + `EmptyClipboard` panonun sahibini NULL yapar ve
//! belgeye göre ardından `SetClipboardData` başarısız olabilir. Bu yüzden her yazmada
//! yalnız mesaj alan (`HWND_MESSAGE`) geçici bir pencere sahip yapılır.
//!
//! Bellek (T006-D4): panoya yazılan UTF-16 ara tamponu, panoya verilemeyen global blok ve
//! okunan ara kopyalar `write_volatile` + `compiler_fence` ile sıfırlanır ([`WipeOnDrop`];
//! hata ve panik yolunda da).
//!
//! Hata ayrıntısı loglanmaz (davet metni hiçbir yerde loglanmaz).
//!
//! ## macOS (T015-B, ADR-011)
//! Genel pano (`NSPasteboard::generalPasteboard`), `objc2-app-kit` bağlamaları. Sır kopyalanırken
//! metinle birlikte `org.nspasteboard.ConcealedType` türü de yazılır (nspasteboard.org
//! sözleşmesi): buna uyan pano yöneticileri içeriği geçmişe almaz/göstermez — Windows'taki
//! hariç tutma biçimlerinin karşılığı. Uymayan bir program ve iCloud "Evrensel Pano" için bir
//! garanti yoktur (DOĞRULANMADI).
//!
//! Bellek (macOS): Rust tarafında ara tampon yoktur — okunan metin tek ayırmada, tam
//! uzunlukta `String`'e kopyalanır (yeniden ayırma yok). Ancak sıfırlanmayan kopyalar
//! **vardır** ve buradan sıfırlanamaz: panodaki ve `NSString` içindeki metin, ayrıca
//! `UTF8String`'in gerekirse ürettiği UTF-8 kopyası (Foundation belleği; autorelease havuzu
//! boşalınca sıfırlanmadan serbest bırakılır). Kopyalarken `NSString::from_str` da Foundation
//! belleğinde sıfırlanmayan bir kopya yapar.

/// Pano hatası (ayrıntısız; sır içermez).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum ClipboardError {
    /// Pano açılamadı (başka süreç tutuyor ya da etkileşimli oturum yok).
    Open,
    /// Sahip pencere oluşturulamadı.
    Owner,
    /// Biçim kaydı ya da veri yazma/okuma başarısız.
    Data,
    /// Bu platformda desteklenmiyor (Windows ve macOS dışı).
    #[cfg(not(any(windows, target_os = "macos")))]
    Unsupported,
}

/// Sır taşıyan tamponu sıfırlar (T006-D4). Her eleman `write_volatile` ile yazılır ve ardından
/// `compiler_fence` konur: derleyici bu yazmaları, tampon hemen ardından serbest bırakılsa
/// bile "ölü yazma" diye atamaz. (Kendi kriptografimiz değil; yalnız bellek temizliği.)
#[cfg_attr(not(windows), allow(dead_code))]
fn wipe<T: Copy + Default>(buf: &mut [T]) {
    for x in buf.iter_mut() {
        // SAFETY: `x` geçerli, hizalı ve yazılabilir bir `&mut T`'den gelir; `T: Copy` olduğundan
        // eski değerin `Drop`'u yoktur.
        unsafe { core::ptr::write_volatile(x, T::default()) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Düşerken içeriğini [`wipe`] ile sıfırlayan bayt tamponu. Her çıkış yolunu kapsar: erken
/// `?` dönüşü, hata, panik (unwind).
#[cfg_attr(not(windows), allow(dead_code))]
struct WipeOnDrop<B: AsMut<[u8]>>(B);

impl<B: AsMut<[u8]>> Drop for WipeOnDrop<B> {
    fn drop(&mut self) {
        wipe(self.0.as_mut());
    }
}

#[cfg(windows)]
mod imp {
    use super::{ClipboardError, WipeOnDrop, wipe};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
        SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use windows::core::w;

    /// Yalnız mesaj alan geçici pencere (pano sahibi); düşerken yok edilir.
    pub struct Owner(HWND);

    impl Owner {
        pub fn new() -> Result<Self, ClipboardError> {
            // SAFETY: önceden tanımlı "STATIC" sınıfı; ebeveyn HWND_MESSAGE (görünmez, yalnız
            // mesaj); diğer parametreler boş. Başarıda tanıtıcı `Drop`'ta yok edilir.
            let h = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            }
            .map_err(|_| ClipboardError::Owner)?;
            Ok(Self(h))
        }
    }

    impl Drop for Owner {
        fn drop(&mut self) {
            // SAFETY: pencereyi bu thread `Owner::new`'da oluşturdu.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    /// Açık pano oturumu; düşerken kapatılır.
    pub struct Open;

    impl Open {
        pub fn new(owner: Option<&Owner>) -> Result<Self, ClipboardError> {
            // Başka bir süreç panoyu kısa süre tutuyor olabilir: birkaç deneme.
            for _ in 0..5 {
                // SAFETY: sahip pencere ya geçerli (`Owner` yaşıyor) ya da yok; başarıda
                // `CloseClipboard` `Drop`'ta çağrılır.
                if unsafe { OpenClipboard(owner.map(|o| o.0)) }.is_ok() {
                    return Ok(Self);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(ClipboardError::Open)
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
            .map_err(|_| ClipboardError::Data)?;
        // SAFETY: `h` az önce ayrıldı; kilit başarısızsa null döner.
        let p = unsafe { GlobalLock(h) }.cast::<u8>();
        if p.is_null() {
            // SAFETY: `h` bizim; panoya verilmedi.
            let _ = unsafe { GlobalFree(Some(h)) };
            return Err(ClipboardError::Data);
        }
        // SAFETY: `p` en az `bytes.len()` baytlık kilitli bloğu gösterir; bölgeler çakışmaz.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
        // SAFETY: yukarıda kilitlendi. Kilit sayacı 0'a inince "hata" dönebilir; yok sayılır.
        let _ = unsafe { GlobalUnlock(h) };
        Ok(h)
    }

    /// Panoya verilemeyen global bloğu önce sıfırlar, sonra serbest bırakır (hata yolu:
    /// sır kopyası serbest bellekte kalmasın).
    fn wipe_and_free(h: HGLOBAL, len: usize) {
        // SAFETY: `h` bizim ve panoya verilmedi; kilit başarısızsa null döner.
        let p = unsafe { GlobalLock(h) }.cast::<u8>();
        if !p.is_null() {
            // SAFETY: `p`, `global_copy`'nin ayırdığı en az `len` baytlık kilitli bloğu gösterir;
            // başka referans yok.
            wipe(unsafe { core::slice::from_raw_parts_mut(p, len) });
            // SAFETY: yukarıda kilitlendi.
            let _ = unsafe { GlobalUnlock(h) };
        }
        // SAFETY: sistem sahiplenmedi; bizde kaldı.
        let _ = unsafe { GlobalFree(Some(h)) };
    }

    fn set(format: u32, bytes: &[u8]) -> Result<(), ClipboardError> {
        let h = global_copy(bytes)?;
        // SAFETY: pano açık ve boşaltıldı; başarıda belleğin sahibi sistemdir.
        match unsafe { SetClipboardData(format, Some(HANDLE(h.0))) } {
            Ok(_) => Ok(()),
            Err(_) => {
                wipe_and_free(h, bytes.len());
                Err(ClipboardError::Data)
            }
        }
    }

    /// Üç hariç tutma biçiminin kayıtlı kimlikleri.
    pub fn formats() -> Result<[u32; 3], ClipboardError> {
        // SAFETY: sabit, NUL sonlu geniş dizgeler.
        let f = unsafe {
            [
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
            ]
        };
        if f.contains(&0) {
            return Err(ClipboardError::Data);
        }
        Ok(f)
    }

    pub fn copy_secret(text: &str) -> Result<(), ClipboardError> {
        let [exclude, history, cloud] = formats()?;
        // UTF-16LE + NUL, tek ayırmada (DÜŞÜK-G): kapasite önceden hesaplanır, yeniden ayırma
        // olmaz; böylece sıfırlanmamış ara kopya kalmaz. Ara `Vec<u16>` de yok.
        // T006-D4: tampon `WipeOnDrop` içinde — `Owner::new()?` dahil her çıkış yolunda
        // (hata, panik) `write_volatile` + `compiler_fence` ile sıfırlanır.
        let units = text.encode_utf16().count().saturating_add(1);
        let mut bytes = WipeOnDrop(Vec::<u8>::with_capacity(units.saturating_mul(2)));
        let start = bytes.0.as_ptr();
        for u in text.encode_utf16().chain(core::iter::once(0)) {
            bytes.0.extend_from_slice(&u.to_le_bytes());
        }
        debug_assert_eq!(start, bytes.0.as_ptr(), "tampon yeniden ayrıldı");
        let owner = Owner::new()?;
        let r = (|| {
            let _open = Open::new(Some(&owner))?;
            // SAFETY: pano bu thread'de, `owner` sahipliğinde açık.
            unsafe { EmptyClipboard() }.map_err(|_| ClipboardError::Data)?;
            // Önce hariç tutma biçimleri: pano kapanınca hepsi birlikte yayımlanır.
            set(exclude, &[0u8])?;
            set(history, &0u32.to_le_bytes())?;
            set(cloud, &0u32.to_le_bytes())?;
            set(CF_UNICODETEXT.0.into(), &bytes.0)
        })();
        drop(bytes);
        // Pano kapandıktan sonra sahip pencere yok edilir; gecikmeli işleme (delayed
        // rendering) kullanılmadığından veri panoda kalır.
        drop(owner);
        r
    }

    /// Açık panodan bir biçimin ham baytları (≤ `max`).
    pub fn read_raw(format: u32, max: usize) -> Result<Vec<u8>, ClipboardError> {
        // SAFETY: çağıran panoyu açtı; tanıtıcının sahibi sistemdir, yalnız okunur.
        let h = unsafe { GetClipboardData(format) }.map_err(|_| ClipboardError::Data)?;
        let hg = HGLOBAL(h.0);
        // SAFETY: geçerli global tanıtıcı.
        let size = unsafe { GlobalSize(hg) };
        if size == 0 || size > max {
            return Err(ClipboardError::Data);
        }
        // SAFETY: geçerli global tanıtıcı; kilit başarısızsa null.
        let p = unsafe { GlobalLock(hg) }.cast::<u8>();
        if p.is_null() {
            return Err(ClipboardError::Data);
        }
        // SAFETY: `p`, `size` baytlık kilitli bloğu gösterir.
        let out = unsafe { core::slice::from_raw_parts(p, size) }.to_vec();
        // SAFETY: yukarıda kilitlendi.
        let _ = unsafe { GlobalUnlock(hg) };
        Ok(out)
    }

    pub fn paste_text() -> Result<String, ClipboardError> {
        let _open = Open::new(None)?;
        // Davet metni ≤ 512 karakter; çok büyük pano içeriği okunmaz.
        // Panodaki metin davet/yanıt kodu olabilir: ara kopyalar dönüşte sıfırlanır (T006-D4).
        let raw = WipeOnDrop(read_raw(CF_UNICODETEXT.0.into(), 8 * 1024)?);
        let mut units: Vec<u16> = raw
            .0
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let end = units.iter().position(|c| *c == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(units.get(..end).unwrap_or(&[]));
        wipe(&mut units);
        Ok(text)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    //! macOS: genel pano (NSPasteboard). `unsafe` yalnız AppKit'in sabit tür adını okumakta.
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::{NSString, NSUTF8StringEncoding};

    use super::{ClipboardError, PasteLen, paste_len};

    /// nspasteboard.org: "bu içerik gizli (parola vb.); pano yöneticileri kaydetmesin".
    pub const CONCEALED_TYPE: &str = "org.nspasteboard.ConcealedType";

    /// Okunan en uzun metin (UTF-16 birimi): Windows yolunun 8 KiB UTF-16 sınırıyla aynı.
    pub const MAX_PASTE_UTF16: usize = 4 * 1024;

    pub fn string_type() -> &'static NSString {
        // SAFETY: `NSPasteboardTypeString`, AppKit'in dışa aktardığı, süreç ömrü boyunca yaşayan
        // değişmez bir `NSString` sabitidir (extern static); yalnız okunur, değiştirilmez.
        unsafe { NSPasteboardTypeString }
    }

    pub fn copy_secret(text: &str) -> Result<(), ClipboardError> {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            let concealed = NSString::from_str(CONCEALED_TYPE);
            let value = NSString::from_str(text);
            // Panonun sahipliğini alır ve eski içeriği siler (yeni `changeCount`).
            pb.clearContents();
            // Önce işaret: bir pano yöneticisi içeriği okuduğunda işaret zaten oradadır.
            if !pb.setString_forType(&NSString::from_str(""), &concealed) {
                return Err(ClipboardError::Data);
            }
            if !pb.setString_forType(&value, string_type()) {
                return Err(ClipboardError::Data);
            }
            Ok(())
        })
    }

    pub fn paste_text() -> Result<String, ClipboardError> {
        autoreleasepool(|pool| {
            let pb = NSPasteboard::generalPasteboard();
            let ns = pb
                .stringForType(string_type())
                .ok_or(ClipboardError::Data)?;
            // UTF-8'e çevrilemeyen metinde `lengthOfBytesUsingEncoding` 0 döner (ve
            // `UTF8String` NULL olabilir): `to_str` çağrılmadan önce ayrılır.
            match paste_len(
                ns.length(),
                ns.lengthOfBytesUsingEncoding(NSUTF8StringEncoding),
                MAX_PASTE_UTF16,
            )? {
                PasteLen::Empty => Ok(String::new()),
                PasteLen::Utf8(_) => {
                    // SAFETY: `ns` bir `NSString` örneğidir (`stringForType`'ın dönüşü),
                    // değişmez ve eşzamanlı değiştirilmez; dönen `&str` yalnız bu havuz
                    // kapanışı içinde kullanılır (hemen kopyalanır). UTF-8 uzunluğu 0'dan
                    // büyük olduğundan çevrilebilir: `UTF8String` NULL değildir.
                    let s = unsafe { ns.to_str(pool) };
                    // Tek ayırma, tam uzunluk: yeniden ayırma yok.
                    Ok(String::from(s))
                }
            }
        })
    }
}

/// Pano metninin okunabilirliği (macOS `paste_text`; saf, test edilebilir).
#[cfg(any(test, target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasteLen {
    /// Boş metin (ayırma yok).
    Empty,
    /// Bu kadar UTF-8 baytı kopyalanacak.
    Utf8(usize),
}

/// `utf16_len` (`NSString::length`) ve `utf8_len` (`lengthOfBytesUsingEncoding(UTF8)`;
/// çevrilemeyen metinde 0) → okunacak mı. Sınırı aşan ya da UTF-8'e çevrilemeyen metin
/// `Data` hatasıdır.
#[cfg(any(test, target_os = "macos"))]
const fn paste_len(
    utf16_len: usize,
    utf8_len: usize,
    max_utf16: usize,
) -> Result<PasteLen, ClipboardError> {
    if utf16_len > max_utf16 {
        Err(ClipboardError::Data)
    } else if utf16_len == 0 {
        Ok(PasteLen::Empty)
    } else if utf8_len == 0 {
        Err(ClipboardError::Data)
    } else {
        Ok(PasteLen::Utf8(utf8_len))
    }
}

#[cfg(test)]
mod paste_len_tests {
    use super::{ClipboardError, PasteLen, paste_len};

    #[test]
    fn empty_unconvertible_and_oversized() {
        assert_eq!(paste_len(0, 0, 10), Ok(PasteLen::Empty));
        assert_eq!(
            paste_len(3, 0, 10),
            Err(ClipboardError::Data),
            "not convertible"
        );
        assert_eq!(paste_len(3, 5, 10), Ok(PasteLen::Utf8(5)));
        assert_eq!(
            paste_len(10, 30, 10),
            Ok(PasteLen::Utf8(30)),
            "at the limit"
        );
        assert_eq!(
            paste_len(11, 11, 10),
            Err(ClipboardError::Data),
            "over the limit"
        );
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    //! Windows ve macOS dışı (yalnız geliştirme derlemesi): pano desteklenmez.
    use super::ClipboardError;

    pub fn copy_secret(_text: &str) -> Result<(), ClipboardError> {
        Err(ClipboardError::Unsupported)
    }

    pub fn paste_text() -> Result<String, ClipboardError> {
        Err(ClipboardError::Unsupported)
    }
}

/// Pano işlemleri.
pub struct Clipboard;

impl Clipboard {
    /// Sır metnini hariç tutma bayraklarıyla panoya yazar.
    pub fn copy_secret(text: &str) -> Result<(), ClipboardError> {
        imp::copy_secret(text)
    }

    /// Panodaki metni okur (≤ 8 KiB).
    pub fn paste_text() -> Result<String, ClipboardError> {
        imp::paste_text()
    }
}

/// ORTA-5: gerçek pano. Pano açılamıyorsa (ör. CI servis oturumu) `--nocapture` çıktısına
/// açık bir `ATLANDI:` satırı basar ve geçer; diğer her hata testi düşürür. Test panoyu
/// eski hâline getirmez.
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    #[test]
    fn copy_secret_sets_exclusion_formats_and_text() {
        let text = "SV1-TEST-PANO-ORNEK";
        match Clipboard::copy_secret(text) {
            Ok(()) => {}
            Err(ClipboardError::Open) => {
                println!(
                    "ATLANDI: pano açılamadı (etkileşimli oturum yok ya da başka süreç tutuyor)"
                );
                return;
            }
            Err(e) => panic!("copy_secret başarısız: {e:?}"),
        }
        let [exclude, history, cloud] = imp::formats().unwrap();
        let open = match imp::Open::new(None) {
            Ok(o) => o,
            Err(_) => {
                println!("ATLANDI: geri okuma için pano açılamadı");
                return;
            }
        };
        for (name, f) in [
            ("ExcludeClipboardContentFromMonitorProcessing", exclude),
            ("CanIncludeInClipboardHistory", history),
            ("CanUploadToCloudClipboard", cloud),
        ] {
            // SAFETY: salt-okur sorgu.
            let present = unsafe { IsClipboardFormatAvailable(f) }.is_ok();
            assert!(present, "{name} biçimi panoda yok");
        }
        for f in [history, cloud] {
            let raw = imp::read_raw(f, 64).unwrap();
            assert!(raw.len() >= 4);
            assert_eq!(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]), 0);
        }
        let raw = imp::read_raw(CF_UNICODETEXT.0.into(), 8 * 1024).unwrap();
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|u| *u != 0)
            .collect();
        drop(open);
        assert_eq!(String::from_utf16_lossy(&units), text);
        assert_eq!(Clipboard::paste_text().unwrap(), text);
        println!("pano testi: üç hariç tutma biçimi + DWORD 0 + metin doğrulandı");
    }
}

/// T015-B: gerçek genel pano (macOS). Pano yazılamıyorsa (ör. CI'da pencere sunucusu yok)
/// `--nocapture` çıktısına açık bir `ATLANDI:` satırı basar ve geçer; diğer her hata testi
/// düşürür. Test panoyu eski hâline getirmez.
#[cfg(all(test, target_os = "macos"))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod mac_tests {
    use super::*;
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    #[test]
    fn copy_secret_marks_concealed_and_round_trips() {
        let text = "SV1-TEST-PANO-ORNEK-ğüşİ";
        match Clipboard::copy_secret(text) {
            Ok(()) => {}
            Err(e) => {
                println!("ATLANDI: pano yazılamadı ({e:?}; pencere sunucusu yok olabilir)");
                return;
            }
        }
        let pb = NSPasteboard::generalPasteboard();
        let concealed = NSString::from_str(imp::CONCEALED_TYPE);
        assert!(
            pb.stringForType(&concealed).is_some(),
            "org.nspasteboard.ConcealedType panoda yok"
        );
        let back = pb.stringForType(imp::string_type()).unwrap();
        assert_eq!(back.to_string(), text);
        assert_eq!(Clipboard::paste_text().unwrap(), text);
        // Sınırı aşan metin okunmaz.
        let long = "x".repeat(imp::MAX_PASTE_UTF16 + 1);
        Clipboard::copy_secret(&long).unwrap();
        assert_eq!(Clipboard::paste_text(), Err(ClipboardError::Data));
        // Boş metin: hata ya da panik yok, boş dize.
        Clipboard::copy_secret("").unwrap();
        assert_eq!(Clipboard::paste_text().unwrap(), "");
        println!("pano testi: ConcealedType işareti + metin + uzunluk sınırı doğrulandı");
    }
}

/// T006-D4: sıfırlama yardımcıları (platformdan bağımsız mantık; modül yalnız Windows'ta ve
/// macOS'ta derlendiğinden bu testler orada koşar).
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod wipe_tests {
    use super::{WipeOnDrop, wipe};

    #[test]
    fn wipe_zeroes_u8_and_u16() {
        let mut a = [0xA5u8; 37];
        wipe(&mut a);
        assert!(a.iter().all(|b| *b == 0));
        let mut u = [0xBEEFu16; 9];
        wipe(&mut u);
        assert!(u.iter().all(|x| *x == 0));
        let mut empty: [u8; 0] = [];
        wipe(&mut empty);
    }

    fn early_error(buf: &mut [u8], fail: bool) -> Result<(), ()> {
        let g = WipeOnDrop(buf);
        assert_eq!(g.0[0], 0x5A);
        if fail {
            return Err(());
        }
        Ok(())
    }

    /// Hata yolunda (erken dönüş) ve normal yolda tampon sıfırlanır.
    #[test]
    fn guard_wipes_on_error_and_success_paths() {
        let mut buf = [0x5Au8; 64];
        assert!(early_error(&mut buf, true).is_err());
        assert!(buf.iter().all(|b| *b == 0), "hata yolunda sıfırlanmadı");
        let mut buf = [0x5Au8; 64];
        assert!(early_error(&mut buf, false).is_ok());
        assert!(buf.iter().all(|b| *b == 0), "normal yolda sıfırlanmadı");
    }

    /// Panik (unwind) yolunda da sıfırlanır.
    #[test]
    fn guard_wipes_on_panic_path() {
        let mut buf = [0x77u8; 16];
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = WipeOnDrop(&mut buf[..]);
            panic!("test");
        }));
        assert!(r.is_err());
        assert!(buf.iter().all(|b| *b == 0));
    }
}
