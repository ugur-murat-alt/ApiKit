# Q2 güvenilirlik, arızalar ve Outbox

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 12. Q2 güvenilirlik, arızalar ve Outbox

### 12.1 Arıza olduğunda hangi kanıt gerekir?

| Olay | Projede uygulanan yaklaşım | Kalan güven sorusu |
|---|---|---|
| Bir kaynak açıldıktan sonra diğeri başarısız olur | Başarılı adımları geri al, kapanış hatasını da koru. | Gerçek bağımlılığın arızadan sonra hangi durumda kaldığı görülebiliyor mu? |
| İstemci aktarımı yarıda keser | Üreticinin düşmesini, iptali ve kapasitenin serbest kalmasını test et. | Yavaş istemci, ağ kopması ve süreç kapanışı birlikteyken de aynı davranış sürüyor mu? |
| İşlem veritabanına yazılıyor, yanıt alınamıyor | Belirsiz durumu koru ve yetkili kayıtla sonucu uzlaştır. | Alıcıda işin gerçekleştiğini kanıtlayan kalıcı kayıt var mı? |
| Webhook alıcısı işlemi yapıp yanıt veremiyor | Sabit olay kimliği, tekrar teslim yönetimi ve alıcıda yinelenen etkilerin önlenmesi | Gerçek alıcı aynı kimliği kalıcı olarak tanıyor mu? |
| Dosya yükleme işlemi yarıda kalıyor | Yarım kalmış S3 yüklemesini gözlemle, belirli nesneyle sınırlı temizlik uygula. | Sağlayıcının yaşa dayalı otomatik temizliği gerçek ortamda doğrulandı mı? |
| Kimlik sağlayıcısı veya erişim bilgisi değişiyor | Sahip olunan test ortamında anahtar rotasyonu, erişim iptali ve sağlayıcı değişimini uygula. | Üretim sağlayıcısı, vekil sunucu ve uzun yaşayan bağlantı aynı davranıyor mu? |

### 12.2 Outbox neden eklendi?

Sipariş veritabanına yazıldıktan hemen sonra süreç kapanırsa bellekteki olay kaybolabilir. Önce olayı göndermek de ters bir risk yaratır. Veritabanı geri alınırken alıcı dış etki oluşturmuş olabilir. Outbox ile iş kaydı ve olay aynı PostgreSQL transaction’ına eklenir. Worker daha sonra kaydı süreli sahiplikle alır. Eski bir worker’ın daha yeni bir sahibin sonucunu geçersiz kılmasını önlemek için sahipliği doğrulayan işaretler kullanılır.

Yerel görev kuyruğu, webhook yanıtı, Outbox teslim durumu ve alıcının tamamlanmış iş kaydı aynı anlamı taşımaz. Alıcının kalıcı tekrar önleme mekanizması olmadan sistem genelinde “tam bir kez” garantisi çıkarılamaz.

### 12.3 Outbox hızında neyi öğrendik?

- #38 sonrası çalışmada görülen +%6,19 süre artışı eski APIKit sürümleri arasındaydı.
- #49 sırasında gereksiz ikinci veri çözümleme kaldırıldı. Bir tanısal ölçümde işlem başına tahsis yaklaşık 238,56 → 218,52, bayt 157.456 → 126.400 oldu. Bu sonuç mekanizmayı destekler.
- Aynı rapordaki 12 zamanlama çiftinde değişim −%0,562 ve aralık −%8,699 ile +%3,604 oldu. Aynı ikili dosyanın kendisiyle karşılaştırılması bile −%4,912 medyan fark üretti. Ölçüm gürültüsü önemliydi.
- #50 ilk raporunda +%5,02 süre farkı belirsizdi. Sonraki eş ayarlı 12 çiftte +%6,51, CPU çekirdekleri ayrılmış farklı 12 çiftte −%0,12 görüldü. İki aralık da sıfırı içeriyordu.
- Görev sayısı veya manifest değişince eski ölçüm düzeneği karşılaştırmayı reddetti. Seçili modül, kaynak ve derleme ayarları eşitliği denetlenerek karşılaştırma kapsamı netleştirildi. Bir kontrolü devre dışı bırakarak sonuç almak doğru kabul edilmedi.

**Sonuç.** Tahsis israfı azaltıldı. Eski süre artışının tüm nedeni kalıcı biçimde açıklanmış sayılmıyor. Bu ölçümlere veritabanı sunucusunun CPU maliyeti dâhil değildi.

**20 Aralık eki ([ölçüm](../performance/outbox-duration-2026-12-20/README.md), `aeeff65`).** Veritabanı CPU'su da ölçüldü: tamamlanan iş başına uygulama ~1,5–1,7 ms, PostgreSQL ~3,4–3,7 ms, duvar süresi 17–21 ms (kalan bekleme). A/A gürültü tabanı ±%10 düzeyinde olduğu için HEAD, `88d7202` ve `ee4dee4` arasında fark gösterilmedi; tarihsel +%6,19 hem doğrulanmadı hem çürütülmedi. Tutarlılık denetimleri her turda geçti.

### 12.4 Geçmiş CI hatalarından kalıcı dersler

- **CLI ve SDK.** Sözleşme üretimi veya dosyanın son adımı süreyi aşarsa, çıktı oluşmuş olsa dahi komutun sonuç anlamı doğru kalmalı. Semantik kontrolleri makinenin anlık hızına bağlamak sonuçları kararsızlaştırır.
- **#52 WebSocket testi.** Bir öğelik kuyruğa ilk mesaj tüketilmeden ikinci mesaj gelebiliyordu. Geciktirilmiş okuyucuyla sorun tekrarlandı. Gerçek bırakılma bildirimi beklenerek test düzeltildi. Kuyruk sınırı değiştirilmedi.
- **Ana dalın son Rust CI hatası.** `1e8b206` üzerinde [Ubuntu çalışma alanı işi](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49604543790/job/152757061771), [byte_lifecycle.rs](https://github.com/ugur-murat-alt/ApiKit/blob/1e8b206d8b2e52e7071ec24367d2d4fcd1a5a313/crates/apikit/tests/byte_lifecycle.rs#L199) içinde `polled.notified()` beklerken zaman aşımına uğradı. Test, süre bitimi, iptal ve kapanış sırasında bekleyen üreticinin bırakılmasını inceliyor. #52’de çalışmanın geçmesi kök nedeni belirlemedi. Erken süre bitimi ile test zamanlaması ayrıştırılmalı. Bunu doğrulanmış üretim hatası veya tamamen çözülmüş yarış olarak kaydetme.
  - **19 Aralık eki: kök neden bulundu ve giderildi.** "deadline" kipinde istek bütçesi 50 ms. Yüklü makinede kabulden tüketicinin ilk okumasına kadar 50 ms geçerse `ManagedBody::poll_frame` süre denetimini üreticiyi yoklamadan yapıyor (`request.rs`, `interruption`), üreticiyi bırakıp hata dönüyor; `polled` hiç tetiklenmiyor. Ürün davranışı doğru, testin varsayımı yanlıştı. Kanıt: tüketiciden önce 80 ms gecikme eklenince aynı `Elapsed` hatası yerelde üretildi. Testi sanal saatle belirlenimci yapmak ikinci bir kusuru ortaya çıkardı: istek kabulü `std::time::Instant`, `OperationContext` ve `ManagedBody` Tokio saati kullanıyordu; duraklatılmış saatte sonraki istek 503 `request_deadline_exceeded` alıyordu. Düzeltme: istek bütçesi Tokio saatinde başlıyor (`RequestContext.deadline` türü değişmedi, belgelendi); test "deadline" kipinde sanal saat kullanıyor ve CI'ın yakaladığı yol için ayrı "expired-before-poll" kipi var (yoklanmadan bırakma ve kapasite iadesi doğrulanıyor). Gerçek zamanlı 80 ms engelleyici gecikmeyle yeni test geçiyor. `cancel` ve `shutdown` kipleri gerçek saatte 1 s bekleme kullanıyor; 5 s bütçeye karşı risk düşük ama sıfır değil.
- **Harici hizmet.** #52 Orders referans işi bir Maven HTTP 429 yanıtı sonrasında ilgili iş yeniden çalıştırılınca aynı kaynakla geçti. Altyapı kaynaklı tekil hata ile ürün davranışını etkileyen hatayı ayırmak gerekir.

**Kayıtlar** · [Outbox](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/OUTBOX.md) · [Çekirdek maliyetleri](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/performance/core-runtime-costs/README.md) · [Kurtarma kararı](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0034-production-acceptance-recovery.md) · [İşletim kabulü](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/PRODUCTION-READINESS.md)
