//! Uyarlamalı jitter/bitrate/FEC kararları (RT dışı). Sahibi: T009.
//!
//! ## Parçalar
//! - [`RateController`]: saf karar makinesi (sahte saat, ms). Girdi: karşının alıcı raporu
//!   ([`ReceiverReport`], **güvenilmeyen**) + yerel [`PathStats`]. Çıktı: yalnız
//!   [`sv_codec::profile::for_rung`]'un ürettiği [`EncoderParams`] (bitrate kümesi
//!   64/48/32/24 kbps, FEC'te `packet_loss_perc` 10..=100, frame süresi hep 20 ms). Kötü
//!   niyetli rapor bitrate'i bu kümenin dışına itemez; en çok `Dayanıklı`ya ve en alt kademeye
//!   indirebilir (zararı: kalite düşer, gecikme/bant artmaz).
//! - [`EncoderAdapter`]: denetleyiciye bağlayan ince katman (oturum thread'i, RT dışı): rapor
//!   ve yol istatistiğini saniyede bir örnekler, kararı
//!   [`PipelineCommand::SetEncoderParams`] ile gönderir (kuyruk doluysa sonra yeniden dener).
//!   Pipeline'a yalnız `Copy` bir komut gider; RT thread'i frame sınırında uygular.
//! - [`AdaptSettings`]: **tek ayar** (`enabled`). Kapalıyken jitter politikası T003'ün
//!   [`FixedPolicy`]'si, encoder `Kalite` sabit — T003 davranışı.
//!
//! ## Karar kuralları ([`RateConfig`], ayar noktası tek yer)
//! - **Kayıp → FEC:** etkin kayıp (karşının raporu: kayıp + geç; yerel QUIC kayıp oranı;
//!   büyüğü) üstel ortalamayla süzülür. Süzülmüş ≥ %3 ya da tek örnek ≥ %10 → `Dayanıklı`
//!   (FEC + `packet_loss_perc = max(kayıp, 10)`). Ham örnek [`RateConfig::fec_off_hold_ms`]
//!   boyunca ≤ %1 ve süzülmüş < %3 → FEC kapanır; kademe FEC'li bitrate'in hemen
//!   üstüne çekilir (40 kbps `Dayanıklı` → 48 kbps `Kalite`; 64'e doğrudan sıçranmaz). FEC
//!   kapandıktan kısa süre sonra yeniden açılırsa bekleme ikiye katlanır.
//! - **Tıkanıklık → kademe:** kuyruk gecikmesi (RTT − son [`RTT_WINDOW_SAMPLES`] örneğin en
//!   küçüğü; QUIC'in ömür boyu `min_rtt`'si değil — yol değişimi kalıcı kuyruk sanılmasın) art
//!   arda iki örnekte eşiğin üstünde, gönderim/kuyruk atımı ya da süzülmüş kayıp ≥ %15 → bir
//!   kademe aşağı (hızlı). Kuyruk kaynaklı sonraki adım, kuyruğun önceki adımdakinden de
//!   yüksek olmasını ister. Yalnız kayıp kaynaklı inişin tabanı 32 kbps'tir (FEC çalışır);
//!   24 kbps (FEC'siz) yalnız kuyruk/atım kanıtıyla. Temiz
//!   koşul [`RateConfig::up_hold_ms`] sürünce bir kademe yukarı (yavaş). Yukarı adımdan
//!   [`RateConfig::probe_fail_window_ms`] içinde yeniden tıkanırsa deneme başarısızdır.
//!   Deneme sürerken kuyruk, denemeden önceki düzeyin [`RateConfig::probe_abort_queue_ms`]
//!   üstüne çıkarsa deneme **ilk örnekte** kesilir (yoklama bedeli kısalır). Ardışık
//!   başarısızlıkların ilkinden geçen sürenin her [`RateConfig::probe_backoff_period_ms`]'sinde
//!   (15 s) bekleme ikiye katlanır (2 → 4 → 8 → 16 s = [`RateConfig::up_hold_max_ms`]); deneme
//!   bu süre boyunca tıkanmadan geçerse (başarılı deneme) ve son başarısız denemenin
//!   bitrate'ine ulaşmışsa bekleme yarıya iner (tabana kadar) ve başarısızlık dizisi sıfırlanır;
//!   ayrıca 60 s aşağı adımsız sakinlikte tabana döner. Bozulmadan sonraki ilk temiz örnek,
//!   önceki karar turundan beri temiz aralığı kanıtlar: bekleme üst sınırda değilse temiz süre
//!   o turdan sayılır (ilk yukarı adım bir tur erken; M3).
//!   **Kabul 3 (entegratör kararıyla düzeltilmiş, 2026-12-12):** yaklaşık 30 s'den kısa
//!   bozulmalardan sonra toparlanma ≤ 5 s içinde başlar; uzun darboğazdan sonra en çok
//!   `up_hold_max_ms` + 3 s (16 + 3 = 19 s). **Ödünleşim (ayar noktası `up_hold_max_ms`):**
//!   uzun darboğazda denemeler seyrekleşir (salınım yok, ~16 s'de bir deneme); kalıcı darboğaz
//!   ile darboğazın kalkması ağ ölçümünden ayırt edilemez; sık deneme kuyruk/gecikme sıçraması
//!   (oyun ping'i) demektir.
//! - **Kalıcı kuyruk → bir kademe daha (T023, T009-D3):** hat bir kademenin tel hızının hemen
//!   altında/üstündeyse o kademede kuyruk ne büyür ne boşalır; yukarıdaki "öncekinden de yüksek"
//!   koşulu bir daha adım attırmaz. Kuyruğun **bizim gönderimimizden** olduğuna kanıt varsa
//!   (deneme yükseltti, kuyruk yüksekken yerel kayıp sıçraması/atım) ve kuyruk (≥ [`RateConfig::standing_queue_ms`])
//!   [`RateConfig::standing_hold_ms`] (kanıt yalnız denemeyse önce [`PROBE_EVIDENCE_HOLD_MS`]) sonra hâlâ [`RateConfig::standing_drain_ms`] içinde
//!   boşalmayacak kadar yavaş düşüyorsa bir kademe inilir; her kanıt en çok bir adım verir. Yol
//!   değişimi (RTT bir kez sıçrar, düz kalır, yerel kayıp yok) kanıt üretmez. Kendi kuyruğumuz
//!   sürerken RTT tabanı pencereyle unutulmaz (sınırlı: [`FLOOR_HOLD_OWN_SAMPLES`]); sonra
//!   unutulursa yukarı denemeler kayıp sıçramasına da bakar (sınırlı: [`DOUBT_ABORTS_MAX`]).
//!   **Öncelik geniş hattındır:** kanıtsız, kayıpsız ve çok yavaş dolan kuyruk geniş hattaki RTT
//!   kaymasından ayırt edilemez; o dar bantlar (ölçülen: 89,4–89,5 kbps) kilitli kalır.
//! - **Asgari bekleme:** iki parametre değişikliği arasında ≥ [`RateConfig::min_dwell_ms`]
//!   (1 s; T005-D6). Frame süresi hiç değiştirilmez (alıcı şerit geçişi tetiklenmez).
//!
//! ```
//! use sv_core::net::datagram::ReceiverReport;
//! use sv_core::pipeline::CodecProfile;
//! use sv_engine::adapt::{RateConfig, RateController, RateInput};
//!
//! let mut c = RateController::new(RateConfig::default());
//! // %20 kayıplı rapor: FEC hemen açılır.
//! let lossy = ReceiverReport { interval_ms: 1000, expected: 50, received: 40, ..Default::default() };
//! let p = c.tick(1_000, &RateInput { report: Some(lossy), path: None }).unwrap();
//! assert_eq!(p.profile, CodecProfile::Resilient);
//! assert!(p.fec && p.packet_loss_perc >= 10);
//! ```

use std::sync::atomic::Ordering;
use std::time::Instant;

use sv_codec::profile;
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::PathStats;
use sv_core::pipeline::{EncoderParams, JitterPolicy, PipelineCommand};
use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy, FixedPolicy};

use crate::controller::{Controller, JitterPolicyFactory};

/// Hız denetleyicisi ayarları (tek ayar noktası; T009-GC gerçek ağ ölçümüyle ayarlanır).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateConfig {
    /// Süzülmüş kayıp bu değere (binde) ulaşınca FEC açılır.
    pub fec_on_permille: u16,
    /// Tek örnek bu değeri (binde) aşarsa FEC beklemeden açılır.
    pub fec_on_instant_permille: u16,
    /// Süzülmüş kayıp bu değerin (binde) altında [`Self::fec_off_hold_ms`] kalınca FEC kapanır.
    pub fec_off_permille: u16,
    /// FEC kapatma bekleme süresi (ms; taban).
    pub fec_off_hold_ms: u32,
    /// FEC kapatma bekleme süresinin üst sınırı (ms; erken kapatma sonrası geri çekilme).
    pub fec_off_hold_max_ms: u32,
    /// Kayıp süzgeci katsayısı (yüzde; yeni örneğin ağırlığı).
    pub loss_ewma_percent: u8,
    /// Kuyruk gecikmesi (ms) bu eşiğin üstündeyse tıkanıklık örneği.
    pub queue_delay_congested_ms: u32,
    /// Kuyruk gecikmesi (ms) bu eşiğin altındaysa temiz örnek.
    pub queue_delay_clear_ms: u32,
    /// Süzülmüş kayıp bu değeri (binde) aşarsa tıkanıklık sayılır (kademe iner).
    pub congestion_loss_permille: u16,
    /// Yukarı kademe için gereken temiz süre (ms; taban).
    pub up_hold_ms: u32,
    /// Yukarı bekleme süresinin üst sınırı (ms; geri çekilme).
    pub up_hold_max_ms: u32,
    /// Yukarı adımdan sonra bu süre (ms) içinde tıkanırsa deneme başarısız sayılır; tıkanmadan
    /// geçerse başarılı sayılır.
    pub probe_fail_window_ms: u32,
    /// Ardışık başarısız denemelerin ilkinden bu kadar (ms) süre geçtikçe yukarı bekleme ikiye
    /// katlanır (en çok [`Self::up_hold_max_ms`]).
    pub probe_backoff_period_ms: u32,
    /// Bu kadar (ms) aşağı adım olmazsa bekleme süreleri tabana döner.
    pub calm_reset_ms: u32,
    /// İki parametre değişikliği arası asgari süre (ms; T005-D6: ≥ 1000).
    pub min_dwell_ms: u32,
    /// FEC açıkken `packet_loss_perc` en az bu kadar (puan) değişirse güncellenir.
    pub plp_step_percent: u8,
    /// Yukarı deneme sürerken (sonucu bilinmiyorken) kuyruk gecikmesi denemeden hemen önceki
    /// değerin bu kadar (ms) üstüne çıkarsa deneme **ilk örnekte** kesilir (tıkanıklık sayılır,
    /// iki ardışık örnek beklenmez): kalıcı darboğazda her denemenin kuyruk sıçraması kısalır
    /// (T009 2. düzeltme turu, yoklama bedeli).
    pub probe_abort_queue_ms: u32,
    /// Kalıcı kuyruk (T023; modül belgesi "Kalıcı kuyruk"): kendi yarattığımız kuyruk son
    /// kademe değişikliğinden sonra bu kadar (ms) süreyle boşalmazsa bir kademe daha inilir.
    /// 0: kural kapalı (T023 öncesi davranış; karşılaştırma ölçümleri).
    pub standing_hold_ms: u32,
    /// Kalıcı kuyruk sayılan en düşük kuyruk gecikmesi (ms).
    pub standing_queue_ms: u32,
    /// Kuyruk bu hızla giderse bu süreden (ms) geç boşalacaksa "düşmüyor" sayılır.
    pub standing_drain_ms: u32,
}

impl Default for RateConfig {
    fn default() -> Self {
        Self {
            fec_on_permille: 30,
            fec_on_instant_permille: 100,
            fec_off_permille: 10,
            fec_off_hold_ms: 2_000,
            fec_off_hold_max_ms: 3_000,
            loss_ewma_percent: 30,
            queue_delay_congested_ms: 80,
            queue_delay_clear_ms: 30,
            congestion_loss_permille: 150,
            up_hold_ms: 2_000,
            up_hold_max_ms: 16_000,
            probe_fail_window_ms: 8_000,
            probe_backoff_period_ms: 15_000,
            calm_reset_ms: 60_000,
            min_dwell_ms: 1_000,
            plp_step_percent: 5,
            probe_abort_queue_ms: 40,
            standing_hold_ms: 3_000,
            standing_queue_ms: 60,
            standing_drain_ms: 6_000,
        }
    }
}

impl RateConfig {
    /// Değerleri güvenli aralıklara kırpar (asgari bekleme ≥ 1 s korunur).
    pub fn clamped(self) -> Self {
        let up_hold_ms = self.up_hold_ms.clamp(1_000, 60_000);
        let fec_off_hold_ms = self.fec_off_hold_ms.clamp(1_000, 60_000);
        Self {
            fec_on_permille: self.fec_on_permille.clamp(1, 1000),
            fec_on_instant_permille: self.fec_on_instant_permille.clamp(1, 1000),
            fec_off_permille: self
                .fec_off_permille
                .min(self.fec_on_permille.clamp(1, 1000)),
            fec_off_hold_ms,
            fec_off_hold_max_ms: self.fec_off_hold_max_ms.clamp(fec_off_hold_ms, 300_000),
            loss_ewma_percent: self.loss_ewma_percent.clamp(1, 100),
            queue_delay_congested_ms: self.queue_delay_congested_ms.clamp(5, 10_000),
            queue_delay_clear_ms: self
                .queue_delay_clear_ms
                .min(self.queue_delay_congested_ms.clamp(5, 10_000)),
            congestion_loss_permille: self.congestion_loss_permille.clamp(1, 1000),
            up_hold_ms,
            up_hold_max_ms: self.up_hold_max_ms.clamp(up_hold_ms, 300_000),
            probe_fail_window_ms: self.probe_fail_window_ms.min(300_000),
            probe_backoff_period_ms: self.probe_backoff_period_ms.clamp(1_000, 600_000),
            calm_reset_ms: self.calm_reset_ms.clamp(1_000, 3_600_000),
            min_dwell_ms: self.min_dwell_ms.clamp(1_000, 60_000),
            plp_step_percent: self.plp_step_percent.clamp(1, 100),
            probe_abort_queue_ms: self.probe_abort_queue_ms.clamp(5, 10_000),
            standing_hold_ms: self.standing_hold_ms.min(60_000),
            standing_queue_ms: self.standing_queue_ms.clamp(5, 10_000),
            standing_drain_ms: self.standing_drain_ms.clamp(1_000, 300_000),
        }
    }
}

/// Bir karar turunun girdisi.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateInput {
    /// Bu turda gelen karşı alıcı raporu (güvenilmeyen).
    pub report: Option<ReceiverReport>,
    /// Yerel yol istatistikleri (birikimli sayaçlar).
    pub path: Option<PathStats>,
}

/// Raporun ve yolun güvenli, sınırlı özeti.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sample {
    /// Etkin kayıp (binde, 0..=1000).
    pub loss_permille: u16,
    /// Kuyruk gecikmesi (ms, 0..=10000); yol yoksa `None`.
    pub queue_delay_ms: Option<u32>,
    /// Bu aralıkta gönderim/kuyruk atımı oldu mu.
    pub drops: bool,
}

/// Raporu doğrular ve kırpar: tutarsız ya da bilgi taşımayan (`expected == 0`) rapor `None`.
/// Paket sayısı aralığın en çok 2 × (10 ms frame) değerine kırpılır; kayıp + geç ≤ beklenen.
pub fn sanitize_report(r: &ReceiverReport) -> Option<u16> {
    if !r.is_consistent() || r.expected == 0 {
        return None;
    }
    let max_expected = (u32::from(r.interval_ms) / 10).saturating_mul(2).max(1);
    let expected = u32::from(r.expected).min(max_expected);
    let received = u32::from(r.received).min(expected);
    let late = u32::from(r.late).min(received);
    let bad = expected.saturating_sub(received).saturating_add(late);
    let permille = bad.saturating_mul(1000) / expected.max(1);
    u16::try_from(permille.min(1000)).ok()
}

/// Yol kaybının hesaplandığı en az gönderilen paket (aralık başına); altında kayıp 0 sayılır.
const PATH_MIN_SENT_PACKETS: u64 = 10;

/// İki yol anlık görüntüsü arasındaki kayıp (binde), kuyruk gecikmesi ve atım.
pub fn path_sample(prev: &PathStats, cur: &PathStats) -> (u16, u32, bool) {
    let sent = cur.sent_packets.saturating_sub(prev.sent_packets);
    let lost = cur.lost_packets.saturating_sub(prev.lost_packets).min(sent);
    let loss = if sent >= PATH_MIN_SENT_PACKETS {
        u16::try_from(lost.saturating_mul(1000) / sent.max(1)).unwrap_or(1000)
    } else {
        0
    };
    let queue_ms = cur.rtt_us.saturating_sub(cur.min_rtt_us) / 1_000;
    let drops = cur
        .datagrams_dropped_send_buffer
        .saturating_sub(prev.datagrams_dropped_send_buffer)
        .saturating_add(
            cur.datagrams_dropped_tx_queue
                .saturating_sub(prev.datagrams_dropped_tx_queue),
        )
        > 0;
    (loss.min(1000), queue_ms.min(10_000), drops)
}

/// T015-O8: kayıp tabanı bu aralıkta ilerletilmez mi? Aralıkta değerlendirmeye yetecek kadar
/// paket gönderilmediği ([`path_sample`] kaybı 0 sayar) ama kayıp sayacı arttığı zaman evet:
/// tam kesintide QUIC kayıpları ancak yol açılınca bildirir; o aralıkta az paket gittiyse kayıp
/// atılmaz, yeterli paketli ilk aralıkta sayılır. Sayaçlar geri gittiyse (yeni bağlantı) taban
/// her zaman ilerler: eski bağlantının tabanı takılı kalamaz.
fn keep_loss_baseline(prev: &PathStats, cur: &PathStats) -> bool {
    cur.sent_packets >= prev.sent_packets
        && cur.sent_packets - prev.sent_packets < PATH_MIN_SENT_PACKETS
        && cur.lost_packets > prev.lost_packets
}

/// Kuyruk gecikmesi tabanı için kayan en küçük RTT penceresi (örnek ≈ saniye). QUIC'in ömür
/// boyu `min_rtt`'si yol değişiminde (kalıcı gecikme artışı) kuyruk sanılırdı; pencere
/// dolunca (≈ 30 s) yeni taban öğrenilir. Kendi gönderimimizin yarattığı kuyruk taban sayılmasın
/// diye o durumda eski taban bir süre daha tutulur (T023, [`FLOOR_HOLD_OWN_SAMPLES`]).
pub const RTT_WINDOW_SAMPLES: usize = 30;

/// T023: kuyruğun bizim gönderimimizden olduğu biliniyorken eski RTT tabanı pencereden çıksa da
/// en çok bu kadar örnek (≈ saniye) tutulur; sonra yeni taban yine öğrenilir. Kısa tutulur:
/// yanlış kanıtta (kayıplı geniş hatta yol değişimi) düşük kademede kalma süresi budur.
pub const FLOOR_HOLD_OWN_SAMPLES: u32 = 30;

/// T023: taban kendi kuyruğumuzken unutulursa **şüphelidir**: sonraki yukarı denemeler kayıp
/// sıçramasıyla da kesilir. En çok bu kadar kesilir (≈ 16 s'de bir); sonra şüphe biter ve
/// denetleyici T023 öncesi gibi davranır. Kesin sınır: denemelerimizle aynı ritimde kayıp veren
/// geniş hat sonsuza dek altta tutulamaz. Bedeli: 49,6 kbps altındaki hat (hiçbir kademe
/// sığmaz) ≈ 12 dakika sonra yeniden 32 kbps'te kilitlenir (model: kayıp T023 öncesi düzeyde).
pub const DOUBT_ABORTS_MAX: u8 = 40;

/// T023: şüpheli tabanla yapılan denemenin ilk bu kadarında (ms) art arda iki turda kayıp
/// sıçraması aranır; deneme bu süreyi atlatırsa şüphe biter. Dolu darboğaz her turda kaybeder.
pub const FLOOR_DOUBT_PROBE_MS: u64 = 3_000;

/// T023: yüksek kuyrukta yerel kayıp olağan düzeyinin bu kadar (binde; 50 pakette 4) üstüne
/// sıçrarsa kuyruk bizimdir. 100: 65,9 kbps + 500 ms tampon gibi noktalar kilitlenir; 70: %8
/// kayıplı geniş hatta yanlış kanıt sınırı aşar (ikisi de ölçüldü).
pub const LOSS_SURGE_PERMILLE: u16 = 80;

/// T023: kanıt yalnız kesilmiş bir yukarı denemeyse kuyruk en az bu kadar (ms) sürmelidir.
/// Birkaç saniyelik Wi-Fi duraksaması denemeye denk gelince aynı kanıtı üretir; kilitli hat
/// ise boşalmaz. Bir kez doğrulanınca (adım atıldı) `standing_hold_ms` yeter.
pub const PROBE_EVIDENCE_HOLD_MS: u32 = 7_000;

/// T023: RTT penceresinin son üçte birinin en küçüğü ilk üçte birinkinden bu kadar (µs) düşükse
/// kendi kuyruğumuz boşalıyor sayılır (≈ 20 s'de 10 ms).
pub const FLOOR_TREND_US: u32 = 10_000;

/// T023: kuyruk gecikmesi bu değere (ms) inince taban yeniden görülmüş sayılır ve kendi
/// kuyruğumuz bitmiştir. Temiz eşiği (30 ms) kullanılsaydı yavaş boşalan hatta taban her
/// denemede ≈ 30 ms yukarı kayardı.
pub const FLOOR_REGAINED_MS: u32 = 10;

/// Yalnız kayıp kaynaklı (kuyruk/atım kanıtı olmayan) tıkanıklıkta inilebilecek en alt kademe:
/// FEC'in hâlâ çalıştığı en düşük bitrate (32 kbps). 24 kbps (FEC'siz son çare) yalnız
/// kuyruk/atım kanıtıyla seçilir; kayba karşı FEC'i kapatmak PLC'yi artırırdı.
pub const LOSS_ONLY_FLOOR_RUNG: usize = 2;

/// İlk temiz örnekte temiz sürenin geriye sayılabileceği en uzun aralık (ms; karar aralığı
/// 1 s + oturum turu payı). Örnekler arasında uzun boşluk varsa gözlenmemiş süre temiz sayılmaz.
pub const MAX_CLEAN_BACKDATE_MS: u64 = 1_500;

/// Merdivende `bitrate_bps`'ten büyük en küçük bitrate'in kademesi (yoksa 0 = en üst).
fn rung_just_above(bitrate_bps: u32) -> usize {
    profile::BITRATE_LADDER_BPS
        .iter()
        .rposition(|&b| b > bitrate_bps)
        .unwrap_or(0)
}

/// Denetleyici sayaçları (gözlem/test).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateStats {
    /// Gönderilen parametre değişikliği.
    pub changes: u64,
    /// Aşağı kademe adımı.
    pub steps_down: u64,
    /// Yukarı kademe adımı.
    pub steps_up: u64,
    /// FEC açma.
    pub fec_on: u64,
    /// FEC kapama.
    pub fec_off: u64,
    /// Reddedilen (tutarsız/bilgisiz) rapor.
    pub reports_ignored: u64,
    /// Asgari bekleme yüzünden ertelenen karar.
    pub deferred: u64,
    /// Başarılı yukarı deneme (bekleme yarıya indi).
    pub probe_successes: u64,
    /// Başarısız yukarı deneme (her ikincisinde bekleme ikiye katlanır).
    pub probe_failures: u64,
    /// Kalıcı kuyruk yüzünden atılan aşağı adım (T023; `steps_down` içinde de sayılır).
    pub standing_steps: u64,
}

/// RTT tabanı pencereden çıkarken ne yapılacağı (T023, `RateController::floor_hold`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloorHold {
    /// Tutulmaz: yeni taban öğrenilir (yol değişimi).
    Release,
    /// En çok bu kadar örnek tutulur.
    UpTo(u32),
    /// Kendi kuyruğumuz boşalıyor: tutulur, süre işlemez.
    Free,
}

/// Saf karar makinesi (zaman dışarıdan, ms).
#[derive(Debug, Clone)]
pub struct RateController {
    cfg: RateConfig,
    rung: usize,
    fec: bool,
    /// Süzülmüş kayıp (binde × 1000, tamsayı süzgeç).
    loss_ewma_milli: u64,
    last_loss: u16,
    loss_low_since: Option<u64>,
    fec_off_at: Option<u64>,
    fec_off_hold_ms: u32,
    congested_streak: u8,
    clean_since: Option<u64>,
    last_up_at: Option<u64>,
    last_down_at: Option<u64>,
    /// Sonucu henüz bilinmeyen yukarı denemenin anı (yukarı adım ya da bitrate'i artıran FEC
    /// kapatma).
    probe_at: Option<u64>,
    /// Denemenin başladığı turdaki kuyruk gecikmesi (ms; yoksa 0): deneme kesme eşiğinin tabanı.
    probe_base_queue_ms: u32,
    /// Önceki karar turunun anı (ms): ilk temiz örnek, önceki turdan beri temiz aralığı kanıtlar.
    last_decide_ms: Option<u64>,
    /// Ardışık başarısız denemelerin ilkinin anı (ms): bekleme bu andan geçen süreyle büyür
    /// ([`RateConfig::probe_backoff_period_ms`]); başarılı deneme sıfırlar.
    fail_streak_since: Option<u64>,
    /// Son başarısız denemenin hedef bitrate'i: başarılı deneme beklemeyi yalnız bu bitrate'e
    /// (ya da üstüne) ulaşınca kısaltır — darboğazın altındaki kademeye "başarılı" dönüş
    /// (24 → 32 kbps) kalıcı darboğazda denemeleri sıklaştırmasın.
    failed_probe_bps: Option<u32>,
    up_hold_ms: u32,
    last_change_at: Option<u64>,
    sent: EncoderParams,
    prev_path: Option<PathStats>,
    /// Son RTT örnekleri (µs; 0 = boş) — kuyruk tabanı.
    rtt_window: [u32; RTT_WINDOW_SAMPLES],
    rtt_pos: usize,
    /// Son kuyruk kaynaklı aşağı adımdaki kuyruk gecikmesi: bir sonraki kuyruk kaynaklı adım
    /// için kuyruğun bunun da üstüne çıkması gerekir (azaltmaya rağmen büyüyor).
    down_queue_ms: Option<u32>,
    /// Kuyruk gecikmesinin tabanı (µs; 0 = yok): pencere en küçüğü, T023 tutma kuralıyla.
    rtt_floor_us: u32,
    /// Tabanın pencere en küçüğünün altında tutulduğu ardışık örnek.
    floor_held: u32,
    /// Tutma süresi dolduğu için bırakılan eski taban (µs): yeni taban kendi kuyruğumuz olabilir.
    /// İlk yukarı deneme yerel yolda ağır kayıp üretirse eski taban geri alınır.
    doubted_floor_us: Option<u32>,
    /// Şüphe sürerken kayıp sıçramasıyla kesilen ardışık deneme sayısı ([`DOUBT_ABORTS_MAX`]).
    doubt_aborts: u8,
    /// Süren denemenin önceki turunda kayıp sıçradı.
    probe_lossy: bool,
    /// Deneme **dışındaki** yerel kaybın süzgeci (binde × 1000): deneme bunun üstüne
    /// sıçrıyorsa kayıp bizim denememizdendir. Hattın kaybı kalıcı artarsa bu da artar.
    path_loss_base_milli: u64,
    /// Bu aralıkta yerel yolun (QUIC) bildirdiği kayıp (binde). Karşının raporu kullanılmaz: yol
    /// değişiminde geç kalan paketler orada kayıp görünür.
    path_loss_permille: u16,
    /// Bu bölümdeki kuyruğu bizim gönderimimiz yaratıyor (kanıt görüldü).
    own_queue: bool,
    /// Kalıcı kuyruk adımı atılabilir: her yeni kanıt en çok bir adım verir.
    standing_armed: bool,
    /// Kanıtın istediği kuyruk süresi (ms).
    standing_need_ms: u32,
    /// Bu hatta kalıcı kuyruk adımı atıldı: kesilen deneme artık kısa bekleme ister. Başarılı
    /// yukarı deneme siler.
    lock_confirmed: bool,
    /// Son kademe değişikliğinden sonraki ilk yüksek örnek (ms, kuyruk ms).
    standing_ref: Option<(u64, u32)>,
    stats: RateStats,
}

impl RateController {
    /// Başlangıç: en üst kademe, FEC kapalı (`Kalite`, 64 kbps).
    pub fn new(cfg: RateConfig) -> Self {
        let cfg = cfg.clamped();
        Self {
            cfg,
            rung: 0,
            fec: false,
            loss_ewma_milli: 0,
            last_loss: 0,
            loss_low_since: None,
            fec_off_at: None,
            fec_off_hold_ms: cfg.fec_off_hold_ms,
            congested_streak: 0,
            clean_since: None,
            last_up_at: None,
            last_down_at: None,
            probe_at: None,
            probe_base_queue_ms: 0,
            last_decide_ms: None,
            fail_streak_since: None,
            failed_probe_bps: None,
            up_hold_ms: cfg.up_hold_ms,
            last_change_at: None,
            sent: profile::quality(),
            prev_path: None,
            rtt_window: [0; RTT_WINDOW_SAMPLES],
            rtt_pos: 0,
            down_queue_ms: None,
            rtt_floor_us: 0,
            floor_held: 0,
            doubted_floor_us: None,
            doubt_aborts: 0,
            probe_lossy: false,
            path_loss_base_milli: 0,
            path_loss_permille: 0,
            own_queue: false,
            standing_armed: false,
            standing_need_ms: 0,
            lock_confirmed: false,
            standing_ref: None,
            stats: RateStats::default(),
        }
    }

    /// Ayarlar (kırpılmış).
    pub const fn config(&self) -> RateConfig {
        self.cfg
    }

    /// Etkin (son gönderilen) parametreler.
    pub const fn current(&self) -> EncoderParams {
        self.sent
    }

    /// Kademe dizini (0 = 64 kbps).
    pub const fn rung(&self) -> usize {
        self.rung
    }

    /// FEC isteniyor mu.
    pub const fn fec(&self) -> bool {
        self.fec
    }

    /// Süzülmüş kayıp (binde).
    pub fn filtered_loss_permille(&self) -> u16 {
        u16::try_from(self.loss_ewma_milli / 1_000).unwrap_or(1000)
    }

    /// Şu anki yukarı bekleme süresi (ms; geri çekilmeyle `up_hold_ms`..=`up_hold_max_ms`).
    pub const fn up_hold_ms(&self) -> u32 {
        self.up_hold_ms
    }

    /// Sayaçlar.
    pub const fn stats(&self) -> RateStats {
        self.stats
    }

    /// Yeni bağlantı / pipeline: başlangıç durumuna döner (ayarlar korunur).
    pub fn reset(&mut self) {
        *self = Self::new(self.cfg);
    }

    /// Bir karar turu. Parametreler değiştiyse (ve asgari bekleme dolduysa) yenisini döndürür.
    pub fn tick(&mut self, now_ms: u64, input: &RateInput) -> Option<EncoderParams> {
        let sample = self.observe(input);
        if let Some(s) = sample {
            self.decide(now_ms, &s);
        }
        self.emit(now_ms)
    }

    fn observe(&mut self, input: &RateInput) -> Option<Sample> {
        let mut loss: Option<u16> = None;
        if let Some(r) = input.report.as_ref() {
            match sanitize_report(r) {
                Some(l) => loss = Some(l),
                None => self.stats.reports_ignored = self.stats.reports_ignored.saturating_add(1),
            }
        }
        let mut queue_delay_ms = None;
        let mut drops = false;
        self.path_loss_permille = 0;
        if let Some(cur) = input.path {
            let q = self.windowed_queue_ms(cur.rtt_us);
            let mut baseline = cur;
            if let Some(prev) = self.prev_path.as_ref() {
                let (pl, _lifetime_q, d) = path_sample(prev, &cur);
                loss = Some(loss.map_or(pl, |l| l.max(pl)));
                queue_delay_ms = q;
                drops = d;
                self.path_loss_permille = pl;
                // T015-O8: yalnız gönderilen/kayıp tabanı taşınır; atım sayaçları ilerler
                // (aynı atım iki kez sayılmaz).
                if keep_loss_baseline(prev, &cur) {
                    baseline.sent_packets = prev.sent_packets;
                    baseline.lost_packets = prev.lost_packets;
                }
            }
            self.prev_path = Some(baseline);
        }
        if loss.is_none() && queue_delay_ms.is_none() {
            return None;
        }
        Some(Sample {
            loss_permille: loss.unwrap_or(self.last_loss),
            queue_delay_ms,
            drops,
        })
    }

    /// RTT'yi pencereye ekler; kuyruk gecikmesi = RTT − taban (ms). Taban penceredeki en
    /// küçüktür; kuyruk bizimken T023 tutma kuralı uygulanır ([`Self::floor_hold`]).
    fn windowed_queue_ms(&mut self, rtt_us: u32) -> Option<u32> {
        if rtt_us == 0 {
            return None;
        }
        if let Some(slot) = self.rtt_window.get_mut(self.rtt_pos) {
            *slot = rtt_us;
        }
        self.rtt_pos = (self.rtt_pos + 1) % RTT_WINDOW_SAMPLES;
        let window_min = self
            .rtt_window
            .iter()
            .copied()
            .filter(|&r| r > 0)
            .min()
            .unwrap_or(rtt_us);
        // Eski tabana yeniden yaklaşılınca şüphe biter.
        let reached =
            |old: u32| window_min <= old.saturating_add(FLOOR_REGAINED_MS.saturating_mul(1_000));
        if self.doubted_floor_us.is_some_and(reached) {
            self.doubted_floor_us = None;
        }
        if window_min <= self.rtt_floor_us || self.rtt_floor_us == 0 {
            self.rtt_floor_us = window_min;
            self.floor_held = 0;
        } else {
            match self.floor_hold() {
                FloorHold::Free => {}
                FloorHold::UpTo(max) if self.floor_held < max => {
                    self.floor_held = self.floor_held.saturating_add(1);
                }
                hold => {
                    if hold != FloorHold::Release {
                        self.doubted_floor_us = Some(self.rtt_floor_us);
                        self.doubt_aborts = 0;
                    }
                    self.rtt_floor_us = window_min;
                    self.floor_held = 0;
                }
            }
        }
        Some((rtt_us.saturating_sub(self.rtt_floor_us) / 1_000).min(10_000))
    }

    /// T023: pencere eski tabanı unutacakken taban tutulsun mu? Kendi kalıcı kuyruğumuz 30 s
    /// sonra taban sayılırsa kuyruk 0 ("temiz") görünür ve kademe çıkar; bu yüzden kuyruğu biz
    /// yaratıyorsak ([`FLOOR_HOLD_OWN_SAMPLES`]) tutulur; kendi kuyruğumuz yavaşça boşalıyorsa
    /// süre işlemez. Kanıtsız yavaş yükselme tutulmaz (geniş hatta RTT kayması kuyruk değildir).
    fn floor_hold(&self) -> FloorHold {
        if self.cfg.standing_hold_ms == 0 {
            return FloorHold::Release;
        }
        const THIRD: usize = RTT_WINDOW_SAMPLES / 3;
        // `rtt_pos` en eski örneği gösterir; boş yuva (0) varsa eğilim bilinmez.
        let min_of = |from: usize| {
            (from..from + THIRD)
                .filter_map(|k| {
                    self.rtt_window
                        .get((self.rtt_pos + k) % RTT_WINDOW_SAMPLES)
                        .copied()
                })
                .min()
                .unwrap_or(0)
        };
        let (oldest, newest) = (min_of(0), min_of(RTT_WINDOW_SAMPLES - THIRD));
        let known = oldest > 0 && newest > 0;
        let falling = known && oldest >= newest.saturating_add(FLOOR_TREND_US);
        if self.own_queue && falling {
            FloorHold::Free
        } else if self.own_queue {
            FloorHold::UpTo(FLOOR_HOLD_OWN_SAMPLES)
        } else {
            FloorHold::Release
        }
    }

    /// Kalıcı kuyruk kuralı (T023): bu örnekte bir kademe daha inilmeli mi. Kanıtı ve başvuru
    /// örneğini günceller. `probe_abort`: kuyruk kendi yukarı denememizle yükseldi.
    ///
    /// 1. **Kuyruk bizim mi:** gönderimimizi artırınca yükseldi (deneme kesildi) ya da kuyruk
    ///    yüksekken yerel kayıp olağan düzeyinin çok üstüne sıçradı (`loss_surge`) ya da atım
    ///    oldu. Tek tük kayıp kanıt sayılmaz (geniş hattın olağan kaybı). Salt büyüme de: hattı
    ///    dolduran başka trafik de büyütür (ölçüldü: kaliteyi gereksiz düşürüyordu). Yol
    ///    değişiminde RTT bir kez sıçrar, sonra düz kalır ve kayıp olmaz: kural çalışmaz.
    /// 2. **Düşmüyor mu:** son kademe değişikliğinden sonra `standing_hold_ms` (kanıt yalnız
    ///    kesilmiş denemeyse [`PROBE_EVIDENCE_HOLD_MS`]) geçti ve bugünkü boşalma hızıyla kuyruk `standing_drain_ms` içinde bitmeyecek (`standing_queue_ms`
    ///    altı önemsenmez).
    ///
    /// Her kanıt en çok bir adım verir: kademeler arası tel hızı farkı (≥ 8 kbps) kilitli hattı
    /// tek adımda ≥ %10 boşa çıkarır; adım işe yaramadıysa kuyruk bizim değildir.
    fn standing_queue(
        &mut self,
        now_ms: u64,
        s: &Sample,
        probe_abort: bool,
        loss_surge: bool,
    ) -> bool {
        let cfg = self.cfg;
        let Some(q) = s.queue_delay_ms.filter(|_| cfg.standing_hold_ms > 0) else {
            return false;
        };
        if q <= cfg.queue_delay_clear_ms && !probe_abort {
            self.standing_armed = false;
            if q <= FLOOR_REGAINED_MS {
                self.own_queue = false;
            }
        } else {
            let lossy = q >= cfg.queue_delay_congested_ms && (loss_surge || s.drops);
            if lossy || probe_abort {
                let need = if lossy || self.lock_confirmed {
                    cfg.standing_hold_ms
                } else {
                    cfg.standing_hold_ms.max(PROBE_EVIDENCE_HOLD_MS)
                };
                self.standing_need_ms = if self.standing_armed {
                    self.standing_need_ms.min(need)
                } else {
                    need
                };
                self.own_queue = true;
                self.standing_armed = true;
            }
        }
        if q < cfg.standing_queue_ms {
            self.standing_ref = None;
            return false;
        }
        let (since, from) = match self.standing_ref {
            Some((t, from)) if self.last_change_at.is_none_or(|c| t > c) => (t, from),
            _ => {
                self.standing_ref = Some((now_ms, q));
                return false;
            }
        };
        let elapsed = now_ms.saturating_sub(since);
        // Kalan boşalma süresi = q / ((from − q) / elapsed) > standing_drain_ms.
        let drained = u64::from(from.saturating_sub(q));
        let too_slow = u64::from(q).saturating_mul(elapsed)
            > drained.saturating_mul(u64::from(cfg.standing_drain_ms));
        self.standing_armed && elapsed >= u64::from(self.standing_need_ms) && too_slow
    }

    fn decide(&mut self, now_ms: u64, s: &Sample) {
        let cfg = self.cfg;
        self.last_loss = s.loss_permille;
        // T023: yerel kayıp, bu turdan **önceki** süzülmüş kaybın belirgin üstüne sıçradı mı.
        // Hattın olağan kaybı (tek tük paket, sürekli %8) sıçrama değildir.
        let loss_surge = self.path_loss_permille
            >= self
                .filtered_loss_permille()
                .saturating_add(LOSS_SURGE_PERMILLE);
        // Süzgeç (binde × 1000).
        let a = u64::from(cfg.loss_ewma_percent);
        let x = u64::from(s.loss_permille).saturating_mul(1_000);
        self.loss_ewma_milli = (self.loss_ewma_milli.saturating_mul(100 - a) + x * a) / 100;
        let filtered = self.filtered_loss_permille();

        // Bekleme süreleri sakin dönemde tabana döner.
        if self
            .last_down_at
            .is_none_or(|t| now_ms.saturating_sub(t) >= u64::from(cfg.calm_reset_ms))
        {
            self.up_hold_ms = cfg.up_hold_ms;
        }
        // Yukarı deneme pencere boyunca tıkanmadan geçti: bekleme yarıya iner (uzun darboğazdan
        // sonra toparlanmanın sonraki adımları 16 s beklemesin).
        if self
            .probe_at
            .is_some_and(|t| now_ms.saturating_sub(t) >= u64::from(cfg.probe_fail_window_ms))
        {
            self.probe_at = None;
            if self
                .failed_probe_bps
                .is_none_or(|b| self.sent.bitrate_bps >= b)
            {
                self.fail_streak_since = None;
                self.failed_probe_bps = None;
                self.lock_confirmed = false;
                self.up_hold_ms = (self.up_hold_ms / 2).max(cfg.up_hold_ms);
                self.stats.probe_successes = self.stats.probe_successes.saturating_add(1);
            }
        }
        if self
            .fec_off_at
            .is_none_or(|t| now_ms.saturating_sub(t) >= u64::from(cfg.calm_reset_ms))
        {
            self.fec_off_hold_ms = cfg.fec_off_hold_ms;
        }

        // --- FEC ---
        if !self.fec {
            if filtered >= cfg.fec_on_permille || s.loss_permille >= cfg.fec_on_instant_permille {
                self.fec = true;
                self.loss_low_since = None;
                self.stats.fec_on = self.stats.fec_on.saturating_add(1);
                if self
                    .fec_off_at
                    .is_some_and(|t| now_ms.saturating_sub(t) < u64::from(cfg.probe_fail_window_ms))
                {
                    // Kapatma erkendi: bir dahaki sefere daha uzun bekle.
                    self.fec_off_hold_ms = self
                        .fec_off_hold_ms
                        .saturating_mul(2)
                        .min(cfg.fec_off_hold_max_ms);
                }
            }
        } else if s.loss_permille <= cfg.fec_off_permille {
            // Bekleme ham örnekle başlar; kapama anında süzülmüş kayıp da açma eşiğinin altında
            // olmalı (tek tük temiz örnek FEC'i kapatmasın).
            let since = *self.loss_low_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= u64::from(self.fec_off_hold_ms)
                && filtered < cfg.fec_on_permille
            {
                self.fec = false;
                self.loss_low_since = None;
                self.fec_off_at = Some(now_ms);
                self.stats.fec_off = self.stats.fec_off.saturating_add(1);
                // FEC kapanınca kademe FEC'li bitrate'in hemen üstüne çekilir: FEC açıkken
                // kademe "bedavaya" tırmanmış olabilir (Dayanıklı ≤ 40 kbps); doğrulanmamış
                // 64 kbps'e tek adımda sıçranmaz. Sonraki adım yeni bir temiz süre ister.
                let before = self.sent.bitrate_bps;
                self.rung = self.rung.max(rung_just_above(before));
                // Bitrate artıyorsa (40 `Dayanıklı` → 48 `Kalite`) bu bir yukarı denemedir:
                // sonraki adım yeni bir temiz süre ister, tıkanırsa deneme başarısızdır. Aynı
                // bitrate'te FEC kapatmak (32 `Dayanıklı` → 32 `Kalite`) deneme sayılmaz:
                // birikmiş temiz süre korunur (toparlanma FEC kapatma beklemesi kadar gecikmez).
                if profile::for_rung(self.rung, false, 0).bitrate_bps > before {
                    self.clean_since = Some(now_ms);
                    self.last_up_at = Some(now_ms);
                    self.probe_at = Some(now_ms);
                    self.probe_base_queue_ms = s.queue_delay_ms.unwrap_or(0);
                }
            }
        } else {
            self.loss_low_since = None;
        }

        // --- tıkanıklık / kademe ---
        // Kuyruk kaynaklı ikinci bir adım için kuyruk önceki adımdakinden belirgin yüksek olmalı:
        // sabit kalan yüksek RTT (yol değişimi) kademeyi dibe indirmez.
        let queue_bar = self
            .down_queue_ms
            .map_or(cfg.queue_delay_congested_ms, |d| {
                d.saturating_add(cfg.queue_delay_clear_ms)
                    .max(cfg.queue_delay_congested_ms)
            });
        // Yüksek kuyruk + eşzamanlı kayıp = kuyruk taşıyor (tail drop): önceki adımın kuyruğunu
        // aşmasa da tıkanıklıktır (yol değişiminde kayıp olmaz).
        let overflowing = s.loss_permille > cfg.fec_off_permille;
        let queue_high = s
            .queue_delay_ms
            .is_some_and(|q| q >= queue_bar || (overflowing && q >= cfg.queue_delay_congested_ms));
        self.congested_streak = if queue_high {
            self.congested_streak.saturating_add(1)
        } else {
            0
        };
        // Yoklama bedeli: deneme sürerken kuyruk denemeden önceki düzeyin belirgin üstüne
        // çıktıysa deneme ilk örnekte kesilir (iki ardışık yüksek örnek beklenmez).
        // T023: taban kendi kuyruğumuzken unutulduysa (şüphe) kuyruk 0 görünür ve dolu hat
        // yalnız kayıpla anlaşılır: denemeyle birlikte **ardışık iki turda** sıçrayan kayıp
        // denemeyi keser (tek tur yetmez: ritmi denemelerimize denk gelen kısa kayıp patlaması
        // geniş hattı 819 s altta tuttu, ölçüldü). Eski taban geri **alınmaz**: geniş hatta
        // yanlış alarm yalnız bir denemeye mal olur.
        let base = u16::try_from(self.path_loss_base_milli / 1_000).unwrap_or(u16::MAX);
        let probe_loss =
            self.path_loss_permille >= base.saturating_add(cfg.fec_on_instant_permille);
        // Son kademe adımı yukarıysa zamanı. `probe_at` kullanılmaz: eski kayıp kuralı
        // (süzülmüş ≥ %15) onu ikinci turdan önce siler.
        let up_at = self
            .last_up_at
            .filter(|&t| self.last_down_at.is_none_or(|d| d < t));
        let probing = up_at.is_some_and(|t| now_ms.saturating_sub(t) <= FLOOR_DOUBT_PROBE_MS);
        let doubt_abort =
            self.doubted_floor_us.is_some() && probing && probe_loss && self.probe_lossy;
        if doubt_abort {
            self.doubt_aborts = self.doubt_aborts.saturating_add(1);
        }
        // Deneme süreyi atlattı ya da kesin sınır doldu: şüphe biter.
        if self.doubt_aborts >= DOUBT_ABORTS_MAX || (up_at.is_some() && !probing) {
            self.doubted_floor_us = None;
        }
        self.probe_lossy = probing && probe_loss && !doubt_abort;
        if !probing {
            let a = u64::from(cfg.loss_ewma_percent);
            let x = u64::from(self.path_loss_permille).saturating_mul(1_000);
            self.path_loss_base_milli =
                (self.path_loss_base_milli.saturating_mul(100 - a) + x * a) / 100;
        }
        let probe_abort = doubt_abort
            || (self.probe_at.is_some()
                && s.queue_delay_ms.is_some_and(|q| {
                    q >= self
                        .probe_base_queue_ms
                        .saturating_add(cfg.probe_abort_queue_ms)
                }));
        let standing = self.standing_queue(now_ms, s, probe_abort, loss_surge);
        let fast_queue = self.congested_streak >= 2 || probe_abort;
        let queue_congested = fast_queue || standing;
        let loss_congested = filtered >= cfg.congestion_loss_permille;
        let congested = queue_congested || s.drops || loss_congested;
        let floor_rung = if queue_congested || s.drops {
            profile::LOWEST_RUNG
        } else {
            LOSS_ONLY_FLOOR_RUNG.min(profile::LOWEST_RUNG)
        };
        let clear = !s.drops
            && filtered < cfg.congestion_loss_permille
            && s.queue_delay_ms
                .is_none_or(|q| q <= cfg.queue_delay_clear_ms);
        if congested {
            self.clean_since = None;
            // Deneme sırasında tıkanıklık: başarılı sayılmaz (adım atılamasa da).
            self.probe_at = None;
            if self.rung < floor_rung && self.dwell_ok(now_ms) {
                // Yalnız kalıcı kuyruk adımı deneme başarısızlığı değildir: deneme zaten kesildi
                // ve sayıldı; yeniden saymak `failed_probe_bps`'i alt kademeye çekerdi.
                let probe_failed = (fast_queue || s.drops || loss_congested)
                    && self.last_up_at.is_some_and(|t| {
                        now_ms.saturating_sub(t) < u64::from(cfg.probe_fail_window_ms)
                    });
                if probe_failed {
                    // Başarısız deneme. Bekleme, ardışık başarısızlıkların ilkinden geçen sürenin
                    // her [`RateConfig::probe_backoff_period_ms`]'sinde (15 s) ikiye katlanır
                    // (2 → 4 → 8 → 16 s): deneme sayısına değil darboğazın yaşına bağlıdır, böylece
                    // denemeler ucuzlayıp (ilk örnekte kesme) sıklaşsa da ≈ 30 s'den kısa
                    // bozulmalarda bekleme ≤ 4 s kalır (kabul 3, ≤ 5 s); kalıcı darboğazda
                    // ≈ 45 s'de üst sınıra (16 s) ulaşır. Tek başarısız deneme beklemeyi büyütmez.
                    let first = *self.fail_streak_since.get_or_insert(now_ms);
                    let period = u64::from(cfg.probe_backoff_period_ms).max(1);
                    let doublings = u32::try_from(now_ms.saturating_sub(first) / period)
                        .unwrap_or(u32::MAX)
                        .min(16);
                    let hold = cfg
                        .up_hold_ms
                        .saturating_mul(1u32 << doublings)
                        .min(cfg.up_hold_max_ms);
                    self.up_hold_ms = self.up_hold_ms.max(hold);
                    self.failed_probe_bps = Some(self.sent.bitrate_bps);
                    self.stats.probe_failures = self.stats.probe_failures.saturating_add(1);
                }
                self.probe_at = None;
                self.rung = self.rung.saturating_add(1);
                if standing {
                    self.standing_armed = false;
                    self.lock_confirmed = true;
                    self.stats.standing_steps = self.stats.standing_steps.saturating_add(1);
                }
                self.last_down_at = Some(now_ms);
                self.congested_streak = 0;
                if queue_congested {
                    self.down_queue_ms = s.queue_delay_ms;
                }
                self.stats.steps_down = self.stats.steps_down.saturating_add(1);
            }
        } else if clear {
            self.down_queue_ms = None;
            // M3: temiz örnek, önceki turdan bu yana geçen aralığın temiz olduğunu gösterir (rapor
            // ve kayıp o aralığı kapsar). Bekleme üst sınırın altındayken (≈ 30 s'den kısa
            // bozulma: 2 ya da 4 s) temiz süre önceki turdan (en çok [`MAX_CLEAN_BACKDATE_MS`]
            // geriden) sayılır: ilk yukarı adım bir tur erken (karar aralığı 1,0–1,1 s oynasa da
            // ≤ 5 s payla). Bekleme üst sınırdayken (uzun darboğaz, 16 s) uygulanmaz: orada deneme
            // sıklığı değişmez.
            let backdated = match self.last_decide_ms {
                Some(prev) if self.up_hold_ms < cfg.up_hold_max_ms => {
                    prev.max(now_ms.saturating_sub(MAX_CLEAN_BACKDATE_MS))
                }
                _ => now_ms,
            };
            let since = *self.clean_since.get_or_insert(backdated);
            if self.rung > 0
                && now_ms.saturating_sub(since) >= u64::from(self.up_hold_ms)
                && self.dwell_ok(now_ms)
            {
                self.rung = self.rung.saturating_sub(1);
                self.last_up_at = Some(now_ms);
                self.probe_at = Some(now_ms);
                self.probe_base_queue_ms = s.queue_delay_ms.unwrap_or(0);
                // Sonraki adım için temiz süre yeniden sayılır.
                self.clean_since = Some(now_ms);
                self.stats.steps_up = self.stats.steps_up.saturating_add(1);
            }
        } else {
            self.clean_since = None;
        }
        self.last_decide_ms = Some(now_ms);
    }

    fn dwell_ok(&self, now_ms: u64) -> bool {
        self.last_change_at
            .is_none_or(|t| now_ms.saturating_sub(t) >= u64::from(self.cfg.min_dwell_ms))
    }

    fn emit(&mut self, now_ms: u64) -> Option<EncoderParams> {
        let loss_perc = u8::try_from(self.last_loss.div_ceil(10).min(100)).unwrap_or(100);
        let mut want = profile::for_rung(self.rung, self.fec, loss_perc);
        if want.fec
            && self.sent.fec
            && want.bitrate_bps == self.sent.bitrate_bps
            && want.packet_loss_perc.abs_diff(self.sent.packet_loss_perc)
                < self.cfg.plp_step_percent
        {
            // Yalnız küçük `packet_loss_perc` oynaması: gönderilmez.
            want.packet_loss_perc = self.sent.packet_loss_perc;
        }
        if want == self.sent {
            return None;
        }
        if !self.dwell_ok(now_ms) {
            self.stats.deferred = self.stats.deferred.saturating_add(1);
            return None;
        }
        self.sent = want;
        self.last_change_at = Some(now_ms);
        self.stats.changes = self.stats.changes.saturating_add(1);
        Some(want)
    }
}

/// Karşının alıcı raporu için tazelik kapısı: **her rapor karara en çok bir kez girer**
/// (T009-W bayat rapor kuralı; T009 düzeltme M1).
///
/// Pipeline yalnız *son* raporu ve alınan rapor sayacını tutar. Kapı her karar turunda sayacı
/// görür: sayaç değiştiyse son rapor yenidir ve karara girer; değişmediyse (rapor gelmedi ya da
/// karşının raporları kesildi) o tur raporsuz verilir (yalnız yerel yol istatistiği; süzülmüş
/// kayıp yerel örnekle yaşlanır). Bayat rapor hiçbir zaman yeniden sayılmaz.
///
/// **Neden yaş penceresi değil (M1 bulgusu):** T009-W'deki 2,5 s pencere, rapor karar turundan
/// hemen sonra geldiğinde (rapor ve karar aralıkları ikisi de ~1 s; dönüş gecikmesi jitter'i
/// faz sınırında) önceki raporu ikinci kez saydırıyordu. Bozma matrisinde (aynı kapıyla) bu,
/// yalnız jitter'li "gecikme 200 ±50" senaryosunda birkaç geç paketi iki kez süzgece sokup
/// FEC'i (`Dayanıklı`, 40 kbps) açtırdı; tek kullanımda açılmaz. Bedeli: iki rapor aynı tura
/// düşerse yalnız sonuncusu kullanılır (pipeline yalnız sonuncuyu tutar).
/// [`EncoderAdapter`] ve bozma matrisi (`tests/adapt_matrix.rs`) **aynı** kapıyı kullanır.
///
/// ```
/// use sv_core::net::datagram::ReceiverReport;
/// use sv_engine::adapt::ReportFreshness;
///
/// let r = ReceiverReport { interval_ms: 1000, expected: 50, received: 40, ..Default::default() };
/// let mut g = ReportFreshness::default();
/// assert_eq!(g.select(1, Some(r)), Some(r)); // yeni rapor
/// assert_eq!(g.select(1, Some(r)), None); // aynı rapor yeniden sayılmaz
/// assert_eq!(g.stale_evals(), 1);
/// assert_eq!(g.select(2, Some(r)), Some(r)); // sonraki rapor
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportFreshness {
    /// Son turda görülen alınan rapor sayısı.
    seen: u64,
    /// Yeni rapor olmadığı için raporsuz verilen tur.
    stale_evals: u64,
}

impl ReportFreshness {
    /// Bir karar turu: `received` pipeline'ın alınan rapor sayacı, `latest` son rapor. Karara
    /// girecek raporu döndürür (yalnız sayaç değiştiyse).
    pub fn select(
        &mut self,
        received: u64,
        latest: Option<ReceiverReport>,
    ) -> Option<ReceiverReport> {
        if received != self.seen {
            self.seen = received;
            latest
        } else {
            if latest.is_some() {
                self.stale_evals = self.stale_evals.saturating_add(1);
            }
            None
        }
    }

    /// Son turda görülen rapor sayacı.
    pub const fn seen(&self) -> u64 {
        self.seen
    }

    /// Önceki rapor olduğu halde yeni rapor gelmediği için raporsuz verilen tur sayısı.
    pub const fn stale_evals(&self) -> u64 {
        self.stale_evals
    }

    /// Yeni pipeline: sayaç unutulur (tanı sayacı korunur).
    pub fn reset(&mut self) {
        self.seen = 0;
    }
}

/// Denetleyiciye bağlı encoder uyarlayıcısı (oturum thread'i; RT dışı).
///
/// Oturumun periyodik bakımında (`Session::tick`, ~20–100 ms) çağrılır; kararı en çok
/// saniyede bir verir. Pipeline yoksa durumu sıfırlar; yeni pipeline görünce (TX frame ya da
/// alınan rapor sayacı geri gitti) baştan başlar. Oturum her görüşmenin pipeline'ı başlarken
/// ayrıca [`Self::reset`] çağırır (önceki görüşmenin durumu taşınmaz).
///
/// **Bayat rapor (T009-W, M1):** karşının raporu [`ReportFreshness`] kuralıyla, her rapor en
/// çok bir kez karara girer.
///
/// **Uygulanan parametre denetimi (T009 düzeltme L4, 2. tur L3):** [`ResendGate`]. TX
/// thread'inin bildirdiği etkin bitrate (`PipelineSnapshot::encoder_bitrate_bps`) ya da FEC
/// kanıtı (FEC kapalı istenirken LBRR'lı frame, `tx_fec_frames`) denetleyicinin son
/// gönderdiğinden art arda farklıysa (komut kayboldu/reddedildi) son parametreler yeniden
/// gönderilir: ilki [`RESEND_AFTER_MISMATCHED_EVALS`] turda, sonrakiler ikiye katlanan
/// aralıklarla, en çok [`MAX_PARAM_RESENDS`] kez; sonra vazgeçilir ve sayılır.
///
/// **Yol istatistiği:** `path` yalnız karar turunda kullanılır; arada gelen değer yok sayılır.
/// Çağıran [`Self::is_due`] ile `path_stats()` çağrısını karar turlarına indirebilir.
#[derive(Debug)]
pub struct EncoderAdapter {
    ctrl: RateController,
    epoch: Option<Instant>,
    last_eval_ms: Option<u64>,
    pending: Option<EncoderParams>,
    last_tx_frames: u64,
    reports: ReportFreshness,
    /// Uygulanan parametre denetimi (yeniden gönderim kapısı).
    gate: ResendGate,
    /// Son karar turunda görülen LBRR'lı (FEC) TX frame sayacı.
    last_tx_fec_frames: u64,
    send_failures: u64,
}

/// Uyarlayıcının karar aralığı (ms): alıcı raporu saniyede bir gelir.
pub const EVAL_INTERVAL_MS: u64 = 1_000;

/// Etkin bitrate bu kadar ardışık karar turu denetleyicininkinden farklıysa parametreler
/// yeniden gönderilir (gönderim TX'te bir frame içinde uygulanır; tek turluk fark olağandır).
/// Sonraki yeniden gönderimler için gereken ardışık tur sayısı her denemede ikiye katlanır.
pub const RESEND_AFTER_MISMATCHED_EVALS: u8 = 2;

/// Aynı uyuşmazlık için en çok bu kadar yeniden gönderim; sonra vazgeçilir
/// ([`ResendGate::abandoned`]) — uyuşmazlık kalkana ya da yeni parametre gönderilene dek.
pub const MAX_PARAM_RESENDS: u8 = 3;

/// Bir karar turunda TX'in uyguladığı parametrelerin gözlemi ([`ResendGate::observe`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppliedObservation {
    /// Gönderilmeyi bekleyen (kuyruk dolu) komut var: TX henüz uygulayamaz, karşılaştırılmaz.
    pub pending: bool,
    /// TX'in bildirdiği etkin bitrate (bps; 0: henüz bildirilmedi).
    pub bitrate_bps: u32,
    /// Son karar turundan beri LBRR (FEC) taşıyan TX frame'i.
    pub lbrr_frames: u64,
}

/// Uygulanan parametre denetimi ve sınırlı yeniden gönderim (RT dışı, saf; sahte saatle test
/// edilir).
///
/// **Uyuşmazlık:** etkin bitrate (biliniyorsa) istenenden farklı **ya da** FEC kapalı
/// istenirken aralıkta LBRR'lı frame var. **Algılanmayanlar (belgelenen sınır):** "FEC açık
/// istendi ama uygulanmadı" (LBRR yokluğu kanıt değildir: susma/CELT/ses etkinliği) aynı
/// bitrate'te (32 kbps `Dayanıklı` ↔ 32 kbps `Kalite`) ve yalnız `packet_loss_perc` farkı
/// (TX bu değeri bildirmez) görülmez.
///
/// **Sınırlar:** ilk yeniden gönderim [`RESEND_AFTER_MISMATCHED_EVALS`] ardışık uyuşmaz turda;
/// her denemeden sonra gereken tur ikiye katlanır (2, 4, 8); en çok [`MAX_PARAM_RESENDS`]
/// deneme, sonra vazgeçilir (bir kez sayılır). Uyuşma görülünce ya da denetleyici yeni
/// parametre gönderince sıfırlanır. Bekleyen komut varken tur sayılmaz.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResendGate {
    mismatched: u8,
    attempts: u8,
    gave_up: bool,
    resends: u64,
    abandoned: u64,
}

impl ResendGate {
    /// Bir karar turu: `want` denetleyicinin son gönderdiği parametreler. `true`: yeniden
    /// gönder.
    pub fn observe(&mut self, obs: &AppliedObservation, want: &EncoderParams) -> bool {
        if obs.pending {
            // Komut henüz TX'e ulaşmadı: fark beklenir, sayılmaz.
            self.mismatched = 0;
            return false;
        }
        let bitrate_differs = obs.bitrate_bps != 0 && obs.bitrate_bps != want.bitrate_bps;
        let fec_differs = !want.fec && obs.lbrr_frames > 0;
        if !(bitrate_differs || fec_differs) {
            self.mismatched = 0;
            self.attempts = 0;
            self.gave_up = false;
            return false;
        }
        self.mismatched = self.mismatched.saturating_add(1);
        let needed = RESEND_AFTER_MISMATCHED_EVALS
            .checked_shl(u32::from(self.attempts))
            .unwrap_or(u8::MAX);
        if self.mismatched < needed {
            return false;
        }
        self.mismatched = 0;
        if self.attempts >= MAX_PARAM_RESENDS {
            if !self.gave_up {
                self.gave_up = true;
                self.abandoned = self.abandoned.saturating_add(1);
            }
            return false;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.resends = self.resends.saturating_add(1);
        true
    }

    /// Denetleyici yeni parametre gönderdi: sayaçlar sıfırlanır.
    pub fn on_new_params(&mut self) {
        self.mismatched = 0;
        self.attempts = 0;
        self.gave_up = false;
    }

    /// Yeniden gönderim sayısı (birikimli).
    pub const fn resends(&self) -> u64 {
        self.resends
    }

    /// [`MAX_PARAM_RESENDS`] denemeden sonra vazgeçilen uyuşmazlık sayısı (birikimli).
    pub const fn abandoned(&self) -> u64 {
        self.abandoned
    }
}

impl EncoderAdapter {
    /// Kurar.
    pub fn new(cfg: RateConfig) -> Self {
        Self {
            ctrl: RateController::new(cfg),
            epoch: None,
            last_eval_ms: None,
            pending: None,
            last_tx_frames: 0,
            reports: ReportFreshness::default(),
            gate: ResendGate::default(),
            last_tx_fec_frames: 0,
            send_failures: 0,
        }
    }

    /// Görüşme başı: karar makinesi başlangıç kademesine (`Kalite`, 64 kbps) döner, bekleyen
    /// komut ve rapor/frame izleri silinir (ayarlar ve tanı sayaçları korunur).
    pub fn reset(&mut self) {
        self.ctrl.reset();
        self.epoch = None;
        self.last_eval_ms = None;
        self.pending = None;
        self.last_tx_frames = 0;
        self.reports.reset();
        self.gate.on_new_params();
        self.last_tx_fec_frames = 0;
    }

    /// Yeni rapor gelmediği için raporsuz verilen karar turu sayısı ([`ReportFreshness`]).
    pub const fn stale_report_evals(&self) -> u64 {
        self.reports.stale_evals()
    }

    /// Etkin parametreler farklı kaldığı için yeniden gönderim sayısı (L4).
    pub const fn param_resends(&self) -> u64 {
        self.gate.resends()
    }

    /// [`MAX_PARAM_RESENDS`] denemeden sonra vazgeçilen uyuşmazlık sayısı (L3).
    pub const fn param_resends_abandoned(&self) -> u64 {
        self.gate.abandoned()
    }

    /// Karar makinesi (gözlem).
    pub const fn controller(&self) -> &RateController {
        &self.ctrl
    }

    /// Kuyruk dolu olduğu için yeniden denenen gönderim sayısı.
    pub const fn send_failures(&self) -> u64 {
        self.send_failures
    }

    /// `now` anında [`Self::tick`] bir karar turu yapar mı (yoksa `path` yok sayılır).
    /// Çağıran bununla `Transport::path_stats` çağrısını karar turlarına indirebilir.
    pub fn is_due(&self, now: Instant) -> bool {
        match (self.epoch, self.last_eval_ms) {
            (Some(epoch), Some(t)) => {
                let now_ms = u64::try_from(now.saturating_duration_since(epoch).as_millis())
                    .unwrap_or(u64::MAX);
                now_ms.saturating_sub(t) >= EVAL_INTERVAL_MS
            }
            _ => true,
        }
    }

    /// Bir bakım turu. `path`: etkin bağlantının [`sv_core::net::transport::Transport::path_stats`]
    /// değeri (bağlantı yoksa `None`); yalnız karar turunda kullanılır.
    pub fn tick(&mut self, now: Instant, controller: &mut Controller, path: Option<PathStats>) {
        let Some(p) = controller.pipeline_mut() else {
            self.reset();
            return;
        };
        // Sayaç anlık görüntüden önce okunur (Acquire): görüntüdeki rapor en az bu sayaca ait
        // rapor kadar yenidir.
        let reports = p.metrics().peer_reports.load(Ordering::Acquire);
        let snap = p.snapshot();
        if snap.tx_frames < self.last_tx_frames || reports < self.reports.seen() {
            // Yeni pipeline: encoder varsayılanla başladı.
            self.reset();
        }
        self.last_tx_frames = snap.tx_frames;
        let epoch = *self.epoch.get_or_insert(now);
        let now_ms =
            u64::try_from(now.saturating_duration_since(epoch).as_millis()).unwrap_or(u64::MAX);
        let due = self
            .last_eval_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= EVAL_INTERVAL_MS);
        if due {
            self.last_eval_ms = Some(now_ms);
            // L4/L3: önceki turların gönderimi TX'te uygulandı mı? (bitrate 0: TX henüz
            // bildirmedi.) Karşılaştırma bu turdaki karardan önceki parametrelerle yapılır.
            let obs = AppliedObservation {
                pending: self.pending.is_some(),
                bitrate_bps: snap.encoder_bitrate_bps,
                lbrr_frames: snap.tx_fec_frames.saturating_sub(self.last_tx_fec_frames),
            };
            self.last_tx_fec_frames = snap.tx_fec_frames;
            let before = self.ctrl.current();
            let report = self.reports.select(reports, snap.peer_report);
            let input = RateInput { report, path };
            if let Some(params) = self.ctrl.tick(now_ms, &input) {
                self.pending = Some(params);
                self.gate.on_new_params();
            } else if self.gate.observe(&obs, &before) {
                self.pending = Some(before);
            }
        }
        if let Some(params) = self.pending.take()
            && p.send(PipelineCommand::SetEncoderParams(params)).is_err()
        {
            self.pending = Some(params);
            self.send_failures = self.send_failures.saturating_add(1);
        }
    }
}

/// Uyarlama ayarları: **tek anahtar** `enabled` (kapalı → T003 sabit davranışı).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptSettings {
    /// Uyarlama açık mı. Kapalı: jitter politikası [`FixedPolicy`], encoder `Kalite` sabit.
    pub enabled: bool,
    /// Uyarlamalı jitter politikası ayarları.
    pub jitter: AdaptiveConfig,
    /// Hız denetleyicisi ayarları.
    pub rate: RateConfig,
    /// Kapalıyken sabit hedef (ms; T003 varsayılanı 40).
    pub fixed_target_ms: u32,
    /// Kapalıyken izin verilen fazlalık (ms; T003 varsayılanı 60).
    pub fixed_max_excess_ms: u32,
}

impl Default for AdaptSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            jitter: AdaptiveConfig::default(),
            rate: RateConfig::default(),
            fixed_target_ms: FixedPolicy::DEFAULT_TARGET_MS,
            fixed_max_excess_ms: FixedPolicy::DEFAULT_MAX_EXCESS_MS,
        }
    }
}

impl AdaptSettings {
    /// Uyarlama kapalı: T003 davranışı.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// Bir jitter politikası kurar (RT dışında; kutulama burada).
    pub fn build_jitter_policy(&self) -> Box<dyn JitterPolicy> {
        if self.enabled {
            Box::new(AdaptivePolicy::new(self.jitter))
        } else {
            Box::new(FixedPolicy::new(
                self.fixed_target_ms,
                self.fixed_max_excess_ms,
            ))
        }
    }

    /// [`Controller::set_jitter_policy_factory`] için kurucu.
    pub fn jitter_policy_factory(&self) -> JitterPolicyFactory {
        let s = *self;
        Box::new(move |_after_restart| s.build_jitter_policy())
    }

    /// Encoder uyarlayıcısı; kapalıyken `None` (encoder başlangıç parametrelerinde kalır).
    pub fn encoder_adapter(&self) -> Option<EncoderAdapter> {
        self.enabled.then(|| EncoderAdapter::new(self.rate))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_core::pipeline::CodecProfile;

    fn report(expected: u16, received: u16, late: u16) -> ReceiverReport {
        ReceiverReport {
            interval_ms: 1_000,
            expected,
            received,
            late,
            ..ReceiverReport::default()
        }
    }

    #[test]
    fn sanitize_rejects_and_clamps() {
        assert_eq!(sanitize_report(&report(50, 50, 0)), Some(0));
        assert_eq!(sanitize_report(&report(50, 45, 0)), Some(100));
        assert_eq!(sanitize_report(&report(50, 45, 5)), Some(200));
        // Bilgisiz / tutarsız.
        assert_eq!(sanitize_report(&report(0, 0, 0)), None);
        assert_eq!(sanitize_report(&report(10, 20, 0)), None);
        let bad_interval = ReceiverReport {
            interval_ms: 0,
            ..report(50, 50, 0)
        };
        assert_eq!(sanitize_report(&bad_interval), None);
        // Uç değerler: beklenen aralığa kırpılır, sonuç ≤ 1000.
        assert_eq!(sanitize_report(&report(u16::MAX, 0, 0)), Some(1000));
        assert_eq!(
            sanitize_report(&report(u16::MAX, u16::MAX, u16::MAX)),
            Some(1000)
        );
        assert_eq!(sanitize_report(&report(u16::MAX, u16::MAX, 0)), Some(0));
    }

    #[test]
    fn path_sample_handles_counter_resets() {
        let a = PathStats {
            sent_packets: 1_000,
            lost_packets: 10,
            rtt_us: 50_000,
            min_rtt_us: 20_000,
            ..PathStats::default()
        };
        let b = PathStats {
            sent_packets: 1_100,
            lost_packets: 15,
            rtt_us: 150_000,
            min_rtt_us: 20_000,
            datagrams_dropped_send_buffer: 1,
            ..PathStats::default()
        };
        assert_eq!(path_sample(&a, &b), (50, 130, true));
        // Sayaç geri gitti (yeni bağlantı): taşma yok.
        assert_eq!(path_sample(&b, &a).0, 0);
        let weird = PathStats {
            rtt_us: 1,
            min_rtt_us: u32::MAX,
            lost_packets: u64::MAX,
            sent_packets: 5,
            ..PathStats::default()
        };
        let (l, q, _) = path_sample(&PathStats::default(), &weird);
        assert_eq!((l, q), (0, 0));
    }

    #[test]
    fn disabled_settings_fall_back_to_fixed_behaviour() {
        let off = AdaptSettings::disabled();
        assert!(off.encoder_adapter().is_none());
        let p = off.build_jitter_policy();
        assert_eq!(p.target_delay_ms(), 40);
        let mut f = off.jitter_policy_factory();
        assert_eq!(f(true).target_delay_ms(), 40);
        let on = AdaptSettings::default();
        assert!(on.encoder_adapter().is_some());
        assert_eq!(on.build_jitter_policy().target_delay_ms(), 40);
    }

    #[test]
    fn controller_starts_at_quality_and_emits_nothing_when_clean() {
        let mut c = RateController::new(RateConfig::default());
        assert_eq!(c.current(), profile::quality());
        for s in 1..60u64 {
            assert_eq!(
                c.tick(
                    s * 1_000,
                    &RateInput {
                        report: Some(report(50, 50, 0)),
                        path: None
                    }
                ),
                None
            );
        }
        assert_eq!(c.stats().changes, 0);
        assert_eq!(c.current().profile, CodecProfile::Quality);
    }

    fn path(sent: u64, lost: u64) -> PathStats {
        PathStats {
            sent_packets: sent,
            lost_packets: lost,
            rtt_us: 20_000,
            min_rtt_us: 20_000,
            ..PathStats::default()
        }
    }

    fn path_only(c: &mut RateController, now_ms: u64, p: PathStats) {
        let _ = c.tick(
            now_ms,
            &RateInput {
                report: None,
                path: Some(p),
            },
        );
    }

    fn baseline(c: &RateController) -> Option<(u64, u64)> {
        c.prev_path.map(|p| (p.sent_packets, p.lost_packets))
    }

    /// T015-O8: QUIC declares the outage's losses when the path reopens, in an interval with
    /// few packets sent. Those losses are not dropped: the next interval with enough packets
    /// counts them and FEC turns on.
    #[test]
    fn losses_declared_in_a_low_traffic_interval_are_counted_next_interval() {
        let mut c = RateController::new(RateConfig::default());
        path_only(&mut c, 1_000, path(1_000, 0));
        path_only(&mut c, 2_000, path(1_050, 0));
        assert!(!c.fec());
        // Path reopens: 5 packets sent, 74 losses declared. Too few packets to judge.
        path_only(&mut c, 3_000, path(1_055, 74));
        assert!(!c.fec(), "a low-traffic interval is not judged by itself");
        assert_eq!(baseline(&c), Some((1_050, 0)), "loss baseline kept");
        // Next interval: 50 more packets, no new loss → the 74 losses count now.
        path_only(&mut c, 4_000, path(1_105, 74));
        assert!(c.fec(), "loss after the outage must turn FEC on");
        assert!(c.filtered_loss_permille() > 0);
        assert_eq!(
            baseline(&c),
            Some((1_105, 74)),
            "baseline advances once judged"
        );
    }

    /// Without new losses a low-traffic interval advances the baseline as before; so does an
    /// interval with exactly the minimum number of packets (it is judged).
    #[test]
    fn low_traffic_without_loss_and_judged_intervals_advance_the_baseline() {
        let mut c = RateController::new(RateConfig::default());
        path_only(&mut c, 1_000, path(1_000, 3));
        path_only(&mut c, 2_000, path(1_005, 3));
        assert_eq!(baseline(&c), Some((1_005, 3)));
        path_only(&mut c, 3_000, path(1_015, 4));
        assert_eq!(
            baseline(&c),
            Some((1_015, 4)),
            "10 packets: judged, baseline advances"
        );
        path_only(&mut c, 4_000, path(1_024, 5));
        assert_eq!(
            baseline(&c),
            Some((1_015, 4)),
            "9 packets with a loss: kept"
        );
    }

    /// Counters that go backwards (new connection) always replace the baseline, so a stale
    /// baseline cannot stick; `reset` (new call / pipeline) clears it and the next call starts
    /// clean.
    #[test]
    fn loss_baseline_never_sticks_across_connections_or_calls() {
        let mut c = RateController::new(RateConfig::default());
        path_only(&mut c, 1_000, path(1_000, 0));
        path_only(&mut c, 2_000, path(1_004, 40));
        assert_eq!(baseline(&c), Some((1_000, 0)));
        // New connection: counters restart below the old baseline, more losses than before.
        path_only(&mut c, 3_000, path(3, 41));
        assert_eq!(
            baseline(&c),
            Some((3, 41)),
            "counter reset replaces the baseline"
        );
        assert!(!keep_loss_baseline(&path(1_000, 0), &path(3, 41)));

        // Kept baseline, then a new call.
        path_only(&mut c, 4_000, path(7, 60));
        assert_eq!(baseline(&c), Some((3, 41)));
        c.reset();
        assert_eq!(baseline(&c), None);
        path_only(&mut c, 5_000, path(0, 0));
        path_only(&mut c, 6_000, path(50, 0));
        assert!(!c.fec(), "clean start after reset");
        assert_eq!(c.filtered_loss_permille(), 0);
        assert_eq!(c.stats().changes, 0);
        assert_eq!(c.current(), profile::quality());
    }
}
