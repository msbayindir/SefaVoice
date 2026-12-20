# T022 — İlk eşleşmede mikrofon kapalı, pencere içi "basılı tut, konuş"

**Kullanıcı kararı (2026-12-21):** güvenlik kelimeleri doğrulanmadan önce mikrofon varsayılan kapalı olsun; kelimeleri okuyabilmek için pencere içinde basılı tutarak konuşma düğmesi sunulsun. Tam süreç (güvenlik + ses hattı): bağımsız inceleme zorunlu.

## Amaç
Bugün `ConnectedProvisional` durumuna girilince `start_media()` çağrılır ve mikrofon sesi, dört kelime onaylanmadan karşıya akar (`session.rs`, `sv-core/src/engine.rs` "ses akar"). Davet kodu yolda ele geçirilmişse saldırgan 120 s boyunca konuşulanı duyar. Hedef: **geçici (provisional) durumda, kullanıcı penceredeki düğmeyi basılı tutmadıkça hiçbir mikrofon örneği gönderilmez.**

## Tasarım kararları (entegratör)
1. **Geçici kapı motor tarafındadır**, arayüze güvenilmez: `ConnectedProvisional` boyunca TX, mevcut susturma yolunun kuralıyla ("susturma etkinken yakalanan hiçbir örnek gönderilmez"; ön-kayıt/PTT kuyruğu dahil) kapalıdır. Kapı ayrı bir kaynaktır; **kullanıcının `user_muted`, sağırlaştırma ve bas-konuş ayarı değiştirilmez ve kalıcı ayarlara yazılmaz.**
2. Yeni oturum komutu (ad önerisi `SessionCommand::SetProvisionalTalk(bool)`): yalnız `ConnectedProvisional` durumunda etkilidir; başka durumda yok sayılır. `true` → kapı açılır, `false` → kapanır.
3. **Kapı açıkken de** kullanıcı susturması ve sağırlaştırma kazanır (susturulmuşken hiçbir örnek gitmez). Bas-konuş kipi açık olsa bile pencere düğmesi tek başına yeterlidir (genel kısayol gerekmez); genel bas-konuş tuşu geçici durumda kapıyı **açmaz**.
4. **Motor tarafı emniyet:** kapı tek basışta en çok 30 s açık kalır (sabit, test edilir); süre dolunca kendiliğinden kapanır, yeniden basmak gerekir. Arayüz takılırsa mikrofon açık kalmasın diye.
5. **Kapı şu anlarda kesin kapalıdır/kapanır:** geçici duruma her girişte; bağlantı koptuğunda, eşleşme iptal/red/zaman aşımında; `Connected`'a geçerken kapı kavramı kalkar ve **normal kurallar** (kullanıcı susturması, bas-konuş) aynen uygulanır. Yeni bir geçici oturum her zaman kapalı başlar.
6. Gelen ses (RX) geçici durumda çalınmaya devam eder (karşı taraf da yalnız basılı tutarken gönderir).
7. Eşe bildirilen ortam durumu (`MediaState`): geçici kapı kapalıyken karşı tarafta yanıltıcı "mikrofonu kapattı" uyarısı çıkmamalı; ya bildirim değişmez ya da arayüz geçici durumda eşin mikrofon göstergesini göstermez. Uygulayıcı en küçük değişikliği seçer ve raporlar; kablo biçimi (wire format) **değişmez**.
8. **Arayüz (yalnız kelime ekranı):** mevcut tasarım diliyle bir "Basılı tut, konuş" düğmesi (≥ 44 pt). Gönderim yalnız birincil fare düğmesi bu düğmenin üstünde basılıyken; bırakınca, imleç düğmeden ayrılıp bırakılınca, **pencere odağı kaybolunca**, pencere gizlenince/küçültülünce `false` gönderilir. Klavye (Boşluk/Enter) ile kilitlenip açık kalma olmaz. Sürekli yeniden çizim yok (T021 kuralı; `ui_drawing_guards` geçmeli). Kelime ekranındaki eski mikrofon/bas-konuş satırı yeni duruma göre doğru yazar. Kullanıcı susturulmuş/sağırlaştırılmışsa düğmenin yanında bunu söyleyen kısa not.
9. Yeni metinler TR ("sen") + EN, teknik sözcük yok; örn. "Mikrofonun kapalı. Kelimeleri okumak için düğmeyi basılı tut." / "Onaylayana kadar yalnız kelimeleri söyle."
10. Kayıtlı eşle arama (tek tuş, hazır bekle, kabul/red) **değişmez**; bu yollar `ConnectedProvisional`'dan geçmez.

## Değişmeyenler (inceleme reddi nedeni)
Kablo biçimi; SAS türetimi ve sabitleme kuralı; kayıtlı eş arama/kabul akışı; `Connected` durumundaki susturma/bas-konuş davranışı; gerçek zamanlı ses kuralları (sıcak yolda ayırma/kilit/log yok); kelimelerin ve kodların loglanmaması; yeni bağımlılık yok.

## Yetkili dosyalar
`crates/sv-core/src/engine.rs` (yeni komut + belge yorumu; entegratör onayı bu görevle verilmiştir), `crates/sv-engine/src/session.rs`, `crates/sv-engine/src/controller.rs`, gerekiyorsa `crates/sv-engine/src/pipeline*` içinde yalnız mevcut susturma yolunu kullanmak için en küçük değişiklik (yeni sıcak yol kodu gerekiyorsa dur ve raporla), `crates/sv-engine/tests/*` (yeni/uyarlanan testler), `crates/sv-app/src/{app.rs,ui.rs,ui_kit.rs}`, `crates/sv-app/src/vm/{sas.rs,i18n.rs,look.rs}`, `crates/sv-tools/src/bin/call.rs` yalnız derleme uyumu gerekiyorsa. Başka dosya gerekirse dur ve raporla.

## Kabul kriterleri
1. Kapılar: fmt, check, clippy (Linux + Windows çapraz + macOS tip denetimi), test ×2, release.
2. Otomatik testler (ad ve çıktı raporda): (a) geçici durumda komut yokken TX'e hiçbir mikrofon örneği gitmez (gerçek pipeline + QUIC loopback ya da mevcut gizlilik testleriyle aynı yöntem; sinüs girişinde karşı tarafta enerji yok); (b) `SetProvisionalTalk(true)` sonrası ses gider, `false` sonrası kesilir; (c) 30 s emniyet sınırı; (d) kullanıcı susturulmuşken kapı açık olsa da ses gitmez; (e) kopma/iptal/red/zaman aşımından sonra ve yeni geçici oturumda kapı kapalı; (f) `Connected`'a geçince kullanıcının önceki susturma ve bas-konuş durumu aynen geçerli (dört birleşim); (g) genel bas-konuş tuşu geçici durumda ses göndermez; (h) kayıtlı eş araması geçici kapıdan etkilenmez; (i) geçici durum dışında komut yok sayılır; (j) arayüz kaynak taraması: düğme yalnız basılıyken `true`, odak kaybında `false` gönderir.
3. Mevcut bütün testler geçer; `call` CI adımları (CLEAN) bozulmaz.
4. README'deki "ses kabul edilmeden başlamaz" cümlesi bu görevden sonra ilk eşleşme için de doğru olur (belgeyi entegratör günceller).

## Elle test (T022-GC — ÇALIŞTIRILMADI)
İki evde ilk eşleşme: düğmeye basmadan konuş → karşı taraf duymaz; basılı tut → duyar; bırak → kesilir; başka pencereye geç → kesilir; onaydan sonra normal konuşma; önceden susturulmuşsa onaydan sonra da susturulmuş.

## Rapor formatı
Durum; başlangıç commit'i; değişen dosyalar; tasarım kararı 7 için seçilen yol; komutlar ve gerçek çıktı; kabul kriterleri tek tek (test adıyla); DOĞRULANMADI listesi; sapmalar; riskler; entegratörden istenenler.
