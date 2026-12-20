//! Motor sözleşmeleri: oturum durumları, `EngineEvent`, `SessionCommand`
//! (ARCHITECTURE §1 "Motor denetleyicisi", §5, §8).
//!
//! `sv-engine/controller.rs` (T005) bu tipleri yönlendirir. T011 yalnızca olay **yayar**;
//! işleyici `session.rs`'tedir (T006 iskelet, T010 tam). Böylece T009/T011, T010'un
//! dosyalarına dokunmaz.

use crate::audio::Direction;
use crate::pipeline::{NsMode, PipelineThread};
use crate::redact::{SasWords, SecretString};

/// Etkin bağlantının modu (UI raporu; T010). Gerçek bağlantı verisinden (uzak adresin
/// sınıfı, bağlantının nasıl kurulduğu) türetilir; adres içermez. `Delinmiş` ile `Doğrudan
/// IPv4` ayrımı sezgiseldir: iki taraf aynı anda ararken kurulan genel IPv4 bağlantısı
/// "delinmiş" sayılır (DOĞRULANMADI: gerçek NAT'larla iki-PC ölçümü T010 elle testi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ConnectionMode {
    /// Bağlantı yok ya da belirlenemedi.
    #[default]
    Unknown,
    /// Yerel ağ (özel/bağlantı-yerel/geri döngü adres).
    Lan,
    /// Genel IPv4 adresine doğrudan (port yönlendirme, açık NAT).
    DirectV4,
    /// Genel IPv6.
    Ipv6,
    /// NAT delinerek (eşzamanlı arama) kurulan genel IPv4.
    Punched,
    /// Overlay/paylaşılan adres alanı (100.64.0.0/10: Tailscale vb.).
    Overlay,
}

/// Oturum durumu (ARCHITECTURE §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SessionState {
    /// `Boşta`.
    #[default]
    Idle,
    /// `Dinliyor`: oda açık, davet etkin.
    Listening,
    /// `Bağlanıyor`: davet yapıştırıldı ya da eşleşmiş kişi aranıyor.
    Connecting,
    /// `Doğrulanıyor`: QUIC kuruldu, Auth/sabitleme denetimi sürüyor.
    Authenticating,
    /// `BağlıGeçici`: Auth tamam (ilk kez ya da yeniden eşleşme); kalıcı sabitleme ve
    /// otomatik yeniden bağlanma yok; SAS onayı bekleniyor. Pipeline çalışır ve gelen ses
    /// çalınır, ama **mikrofon kapalıdır** (T022): kullanıcı pencere içindeki "basılı tut,
    /// konuş" düğmesini tutmadıkça ([`SessionCommand::SetProvisionalTalk`]) hiçbir mikrofon
    /// örneği gönderilmez. Kapı motor tarafındadır; her girişte kapalı başlar.
    ConnectedProvisional,
    /// `Bağlı`: sabitlenmiş eşle görüşme.
    Connected,
    /// `YenidenBağlanıyor`: yol öldü / uyku / ağ değişti; eşzamanlı arama penceresi.
    Reconnecting,
    /// `YeniDavetGerekli`: yeniden bağlanma penceresi doldu.
    NewInviteRequired,
    /// `Çalıyor` (T016-B): sabitlenmiş eşle kimliği doğrulanmış bağlantı var, ama iki taraf
    /// da aramayı kabul etmedi (`CallAccepted`); **ses akmaz**, mikrofon açılmaz.
    /// `incoming = true`: aranan taraf (kullanıcının "Kabul et"/"Reddet" kararı bekleniyor);
    /// `false`: arayan taraf ("Çalıyor…", karşının kabulü bekleniyor).
    Ringing {
        /// Gelen arama (aranan taraf) mı.
        incoming: bool,
    },
}

impl SessionState {
    /// Durum makinesinin izin verdiği geçiş mi.
    ///
    /// ARCHITECTURE §5 diyagramındaki kenarlar **artı** her durumdan `Idle`'a geçiş
    /// (kullanıcı iptali, kapatma, hata). Diyagramda gösterilmeyen iptal kenarları T001'de
    /// eklendi (bkz. rapor "Sapmalar"). Aynı duruma geçiş geçersizdir.
    pub const fn can_transition_to(self, next: Self) -> bool {
        use SessionState as S;
        match (self, next) {
            (S::Idle, S::Idle) => false,
            (_, S::Idle) => true,
            (S::Idle, S::Listening | S::Connecting)
            | (S::Listening | S::Connecting, S::Authenticating)
            | (S::Authenticating, S::ConnectedProvisional | S::Connected)
            | (S::ConnectedProvisional, S::Connected)
            | (S::Connected, S::Reconnecting)
            | (S::Reconnecting, S::Connected | S::NewInviteRequired) => true,
            // T016-B: gelen arama hazır beklemede (`Idle`), açık odada ya da yeni davet
            // gerekli ekranında çalar; arayan taraf bağlantı kurulunca karşının kabulünü bekler.
            (S::Idle | S::Listening | S::NewInviteRequired, S::Ringing { incoming: true })
            | (S::Authenticating, S::Ringing { .. })
            | (S::Ringing { .. }, S::Connected) => true,
            // T016-C (T016B-D3b): açık odada çalan gelen arama reddedilir/cevapsız kalırsa oda
            // ve davet korunur, `Dinliyor`a dönülür.
            (S::Ringing { incoming: true }, S::Listening) => true,
            _ => false,
        }
    }

    /// Ses akabilir mi (`BağlıGeçici` ya da `Bağlı`). Diğer durumlarda gelen datagramlar
    /// atılır (ARCHITECTURE §3).
    pub const fn audio_allowed(self) -> bool {
        matches!(self, Self::ConnectedProvisional | Self::Connected)
    }
}

/// Ses cihazının ağdan bağımsız alt durumu (ARCHITECTURE §5, §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AudioDeviceState {
    /// Akış çalışıyor.
    #[default]
    Ok,
    /// `CihazYok`: cihaz kayboldu; varsayılana düşülecek.
    Missing,
    /// Akış yeniden açılıyor.
    Reopening,
}

/// Ses cihazı değişikliği türü (T011 cihaz bildirimleri).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceChange {
    /// Cihaz eklendi.
    Added,
    /// Cihaz çıkarıldı.
    Removed,
    /// Windows varsayılan cihazı değişti.
    DefaultChanged,
    /// Cihazın karışım biçimi değişti (ör. Bluetooth HFP).
    FormatChanged,
}

/// Kullanıcıya gösterilecek bildirim kodu (metin UI'da yerelleştirilir; içerik taşımaz).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserNotice {
    /// "Davet zaten kullanılmış" (davet hırsızlığının bant dışı işareti).
    InviteAlreadyUsed,
    /// "Davet süresi dolmuş".
    InviteExpired,
    /// "Davet iptal edilmiş".
    InviteRevoked,
    /// "Anahtar uyuşmuyor".
    KeyMismatch,
    /// "Güvenlik duvarı engelliyor olabilir".
    FirewallMayBlock,
    /// "Karşı tarafın sürümü uyumsuz".
    VersionMismatch,
    /// "Karşı taraf meşgul".
    PeerBusy,
    /// "Bluetooth mikrofon ses kalitesini düşürebilir" (HFP).
    BluetoothQuality,
    /// "Gürültü bastırma hafif kipe düştü" (deadline koruması).
    NsFellBack,
}

/// Motor olayı. Kaynakları: platform thread'i (T011), pipeline (T005/T008), ağ (T004),
/// motorun kendisi (UI'ya). Hiçbir varyant sır, anahtar, IP ya da cihaz adı taşımaz;
/// kullanıcıya gösterilen SAS kelimeleri ([`EngineEvent::SasReady`]) redakte eden
/// [`SasWords`] tipindedir ve `Debug`'da görünmez.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EngineEvent {
    /// Platform: ağ arayüzü/adres değişti (aday listesi yenilenir, karşıya bildirilir).
    NetworkChanged,
    /// Platform: sistem askıya alınıyor.
    Suspending,
    /// Platform: uykudan dönüldü (oturum `Reconnecting`; ses akışları yeniden açılır).
    ResumedFromSleep,
    /// Platform: ses cihazı değişikliği.
    AudioDevice {
        /// Yön.
        direction: Direction,
        /// Değişiklik.
        change: DeviceChange,
    },
    /// Platform: Bluetooth uç noktası algılandı (HFP kalite düşüşü olası).
    BluetoothEndpoint {
        /// Yön.
        direction: Direction,
    },
    /// Pipeline: akış cihazı kaybetti (`AUDCLNT_E_DEVICE_INVALIDATED` vb.).
    AudioStreamLost {
        /// Yön.
        direction: Direction,
    },
    /// Pipeline: NS deadline koruması kip değiştirdi.
    NsFallback {
        /// Önceki kip.
        from: NsMode,
        /// Yeni kip.
        to: NsMode,
    },
    /// Pipeline: panikten sonra thread yeniden başlatıldı (ADR-010).
    PipelineRestarted {
        /// Hangi thread.
        thread: PipelineThread,
        /// Bu görüşmedeki toplam yeniden başlatma.
        restarts: u32,
    },
    /// Ağ: eşin mute/deafen durumu.
    PeerMediaState {
        /// Eş susturdu.
        muted: bool,
        /// Eş sağırlaştırdı.
        deafened: bool,
    },
    /// Ağ: eşin NS durumu.
    PeerNsState {
        /// Eş NS uyguluyor.
        applied: bool,
    },
    /// Motor → UI: oturum durumu değişti.
    SessionStateChanged(SessionState),
    /// Motor → UI: ses cihazı alt durumu değişti.
    AudioDeviceStateChanged {
        /// Yön.
        direction: Direction,
        /// Yeni alt durum.
        state: AudioDeviceState,
    },
    /// Motor → UI: kullanıcı bildirimi.
    Notice(UserNotice),
    /// Motor → UI: `BağlıGeçici` durumunda gösterilecek SAS kelimeleri (ARCHITECTURE §4).
    /// UI kelimeleri gösterir ve kullanıcının kararını [`SessionCommand::ConfirmSas`] ile
    /// iletir. Loglanmaz (`Debug` redakte).
    SasReady(SasWords),
    /// Motor → UI: eş SAS'ı onayladı (`SasConfirmed` alındı); yerel onay bekleniyor ya da
    /// iki taraf da onayladı ve sabitleme yapılıyor.
    PeerConfirmedSas,
}

/// UI'dan (ve tek-örnek IPC'den değil — o yalnızca "pencereyi göster" taşır) motora komut.
///
/// `Debug` davet/yanıt kodu içeriğini basmaz.
///
/// **Mute, deafen ve NS kipi bu enum'dan gider** (UI → motor), doğrudan
/// [`crate::pipeline::PipelineCommand`]'a değil: her biri hem pipeline'ı hem ağı ilgilendirir.
/// Motor denetleyicisi (T005) bunları tek yerde uygular: pipeline'a
/// `PipelineCommand::SetMuted`/`SetDeafened`/`ReplaceTxChain` gönderir, eşe `MediaState`/
/// `NsState` kontrol mesajını yollar ve ayarı kalıcı kılar. Böylece UI, pipeline ve ağ
/// durumu birbirinden kopamaz. PTT kapısı bu enum'da yoktur: gecikmeye duyarlıdır ve ağ
/// mesajı gerektirmez. T011'in Raw Input yolu onu denetleyicinin `Controller::set_ptt_gate`
/// yöntemiyle verir (`sv-engine`); denetleyici bırakmayı kuyruk doluysa yeniden dener ve PTT
/// yapılandırmasını pipeline'ın başlangıç durumuna yazar. `PipelineCommand::PttGate`
/// doğrudan gönderilmez.
#[derive(Debug)]
#[non_exhaustive]
pub enum SessionCommand {
    /// Oda oluştur: davet üret, dinlemeye başla.
    CreateRoom,
    /// Bekleyen daveti iptal et.
    CancelInvite,
    /// Davet metniyle katıl (kullanıcının yapıştırdığı metin; boyut denetimi `sv-net`'te).
    JoinWithInvite(SecretString),
    /// İki yönlü akışta katılımcının yanıt kodunu host'a ver (T010).
    AcceptInviteResponse(SecretString),
    /// Eşleşmiş kişiyi davetsiz ara.
    CallPairedPeer,
    /// SAS onayı: `true` = "kelimeler aynı / bu benim kardeşim".
    ConfirmSas(bool),
    /// Şimdi yeniden bağlan.
    ReconnectNow,
    /// Görüşmeyi kapat (`Bye`).
    HangUp,
    /// "Eşi unut": sabitlemeyi sil, etkin görüşmeyi bitir, yeniden bağlanmayı durdur.
    ForgetPeer,
    /// "Kimliğimi yenile": yeni anahtar; yeniden eşleşme gerekir.
    RenewIdentity,
    /// Mikrofonu sustur (`true`) / aç. Capture ve DSP sürer, ses gönderilmez
    /// (ARCHITECTURE §6); eşe `MediaState` bildirilir.
    SetMuted(bool),
    /// Sağırlaştır (`true`) / aç: yerel oynatma kapanır ve mute uygulanır; eşe `MediaState`
    /// bildirilir.
    SetDeafened(bool),
    /// T016-B: çalan gelen aramayı kabul et (`Ringing { incoming: true }`). Eşe
    /// `CallAccepted` gider; ses iki tarafta da ancak iki kabulden sonra başlar. Başka
    /// durumda etkisizdir. Otomatik kabul yoktur.
    AcceptCall,
    /// T016-B: çalan gelen aramayı reddet: bağlantı `Bye { CallRejected }` ile kapanır,
    /// hiçbir ses akmamıştır. Başka durumda etkisizdir (görüşmeyi kapatmak `HangUp`).
    RejectCall,
    /// T016-C: "Adres kodu oluştur": yalnız bu tarafın güncel adres adaylarını taşıyan kısa
    /// kod üret (anahtar/sır yok; kimliği yine sabitlenmiş anahtar doğrular). STUN onayı
    /// açıksa tek sorgu yapılabilir. Yalnız eşleşmiş kişi varken.
    CreateAddressCode,
    /// T016-C: karşı tarafın adres kodunu yapıştır (kullanıcının metni; boyut/aralık denetimi
    /// `sv-net`'te). Koddaki adresler yalnız **sonraki** eşleşmiş aramada ek hedeftir;
    /// kaydedilmez, yoklanmaz. `Debug` içeriği basmaz.
    UseAddressCode(SecretString),
    /// Gürültü bastırma kipi (ADR-005). Motor yeni TX zincirini RT dışında kurar, pipeline'a
    /// verir ve eşe `NsState` bildirir.
    SetNsMode(NsMode),
    /// T022: ilk eşleşmede (`ConnectedProvisional`) pencere içindeki "basılı tut, konuş"
    /// düğmesi: `true` = basılı (mikrofon kapısı açılır), `false` = bırakıldı (kapanır).
    /// **Yalnız `ConnectedProvisional` durumunda etkilidir**; başka durumda yok sayılır.
    /// Kullanıcının susturma/sağırlaştırma ayarı her zaman önce gelir (susturulmuşken hiçbir
    /// örnek gitmez); susturma ve bas-konuş ayarları değiştirilmez, kalıcı ayara yazılmaz.
    /// Motor kapıyı tek basışta en çok 30 s açık tutar (arayüz takılsa da), geçici duruma her
    /// girişte ve bağlantı bitince kapatır. Eşe bildirilen `MediaState` bu kapıyı içermez
    /// (kablo biçimi değişmez).
    SetProvisionalTalk(bool),
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const ALL: [SessionState; 10] = [
        SessionState::Idle,
        SessionState::Listening,
        SessionState::Connecting,
        SessionState::Authenticating,
        SessionState::ConnectedProvisional,
        SessionState::Connected,
        SessionState::Reconnecting,
        SessionState::NewInviteRequired,
        SessionState::Ringing { incoming: true },
        SessionState::Ringing { incoming: false },
    ];

    #[test]
    fn diagram_edges_are_allowed() {
        use SessionState as S;
        let edges = [
            (S::Idle, S::Listening),
            (S::Idle, S::Connecting),
            (S::Listening, S::Authenticating),
            (S::Connecting, S::Authenticating),
            (S::Authenticating, S::ConnectedProvisional),
            (S::Authenticating, S::Connected),
            (S::ConnectedProvisional, S::Connected),
            (S::ConnectedProvisional, S::Idle),
            (S::Authenticating, S::Idle),
            (S::Connected, S::Reconnecting),
            (S::Reconnecting, S::Connected),
            (S::Reconnecting, S::NewInviteRequired),
            (S::NewInviteRequired, S::Idle),
            (S::Connected, S::Idle),
            (S::Idle, S::Ringing { incoming: true }),
            (S::Listening, S::Ringing { incoming: true }),
            (S::NewInviteRequired, S::Ringing { incoming: true }),
            (S::Authenticating, S::Ringing { incoming: false }),
            (S::Authenticating, S::Ringing { incoming: true }),
            (S::Ringing { incoming: true }, S::Connected),
            (S::Ringing { incoming: false }, S::Connected),
            (S::Ringing { incoming: true }, S::Idle),
            (S::Ringing { incoming: false }, S::Idle),
            (S::Ringing { incoming: true }, S::Listening),
        ];
        for (from, to) in edges {
            assert!(from.can_transition_to(to), "{from:?} -> {to:?}");
        }
    }

    #[test]
    fn forbidden_edges_are_rejected() {
        use SessionState as S;
        let forbidden = [
            (S::Idle, S::Connected),
            (S::Idle, S::ConnectedProvisional),
            (S::Listening, S::Connected),
            (S::Connecting, S::Connected),
            (S::ConnectedProvisional, S::Reconnecting),
            (S::NewInviteRequired, S::Connected),
            (S::Reconnecting, S::ConnectedProvisional),
            (S::Connected, S::ConnectedProvisional),
            // T016-B: arayan taraf boştan doğrudan çalmaz; çalan bağlantı geçiciye inmez.
            (S::Idle, S::Ringing { incoming: false }),
            (S::Connecting, S::Ringing { incoming: false }),
            (S::Ringing { incoming: true }, S::ConnectedProvisional),
            (
                S::Ringing { incoming: true },
                S::Ringing { incoming: false },
            ),
            (S::Connected, S::Ringing { incoming: true }),
            (S::Reconnecting, S::Ringing { incoming: false }),
            // T016-C: yalnız gelen (aranan) çalma odaya döner; arayan taraf dönemez.
            (S::Ringing { incoming: false }, S::Listening),
            (S::Connected, S::Listening),
        ];
        for (from, to) in forbidden {
            assert!(!from.can_transition_to(to), "{from:?} -> {to:?}");
        }
        for s in ALL {
            assert!(!s.can_transition_to(s), "{s:?} self-loop");
        }
    }

    #[test]
    fn every_state_can_reach_idle_and_audio_gate() {
        for s in ALL {
            if s != SessionState::Idle {
                assert!(s.can_transition_to(SessionState::Idle));
            }
            let audio = matches!(
                s,
                SessionState::ConnectedProvisional | SessionState::Connected
            );
            assert_eq!(s.audio_allowed(), audio);
        }
    }

    #[test]
    fn sas_words_not_in_event_debug() {
        let sas = SasWords::new([1111, 2022, 333, 1444]).unwrap();
        let ev = EngineEvent::SasReady(sas);
        let out = format!("{ev:?} {ev:#?}");
        for needle in ["1111", "2022", "333", "1444"] {
            assert!(!out.contains(needle), "{out}");
        }
        // Copy kalır; UI indekslere açık erişimle ulaşır.
        let copy = ev;
        assert_eq!(copy, ev);
        let EngineEvent::SasReady(words) = copy else {
            panic!("wrong variant");
        };
        assert_eq!(words.expose(), &[1111, 2022, 333, 1444]);
        assert!(SasWords::new([0, 0, 0, 2048]).is_none());
        assert!(SasWords::new([2047; SasWords::COUNT]).is_some());
    }

    #[test]
    fn media_commands_debug() {
        let out = format!(
            "{:?} {:?} {:?} {:?}",
            SessionCommand::SetMuted(true),
            SessionCommand::SetDeafened(false),
            SessionCommand::SetNsMode(NsMode::Light),
            SessionCommand::SetProvisionalTalk(true)
        );
        assert_eq!(
            out,
            "SetMuted(true) SetDeafened(false) SetNsMode(Light) SetProvisionalTalk(true)"
        );
    }

    #[test]
    fn invite_text_not_in_debug() {
        let cmd = SessionCommand::JoinWithInvite(SecretString::new(
            "SV1-AAAA-INVITE-CANARY-BBBB".to_owned(),
        ));
        let out = format!("{cmd:?}");
        assert!(!out.contains("CANARY"), "{out}");
        assert!(!out.contains("AAAA"), "{out}");
    }

    #[test]
    fn address_code_text_not_in_debug() {
        let cmd = SessionCommand::UseAddressCode(SecretString::new(
            "SVA1-ADDR-CANARY-203.0.113.7".to_owned(),
        ));
        let out = format!("{cmd:?} {:?}", SessionCommand::CreateAddressCode);
        assert!(!out.contains("CANARY"), "{out}");
        assert!(!out.contains("203.0.113"), "{out}");
        assert!(out.contains("CreateAddressCode"), "{out}");
    }
}
