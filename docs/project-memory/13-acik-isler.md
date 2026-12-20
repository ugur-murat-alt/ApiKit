# Açık işler ve sonraki deneyler

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 16. Açık işler ve sonraki deneyler

Aşağıdaki önceliklendirme, 16 Aralık’taki kanıtlardan çıkarılan **mühendislik önerisidir**. Henüz denenmemiş fikirler tamamlanmış özellik olarak kaydedilmemelidir.

### 16.1 Önce doğruluk, sonra maliyet

| Öncelik | Sorulacak soru | Önerilen deney ve kabul şartı |
|---|---|---|
| 1 | Ana daldaki üretici gerçekten beklemeye geçmeden süre mi bitiyor? | Üreticinin ilk yoklama, iptal, bırakılma ve izin iadesi olaylarını ayrı gözle. Kontrollü zaman ve gerçek saatle deadline, iptal ve kapanışı ayrı çalıştır. Yalnız timeout büyütülerek düzeltme kabul edilmesin. |
| 2 | 536 KiB farkın ne kadarı başlangıçta erişilen özellik kodundan geliyor? | En küçük uygulama, derlenmiş ama kaydedilmemiş modül ve etkin modül için aynı toolchain ile üç ikili üret. Route kaydı, kontrol, dinlemeye başlama, ilk istek ve yük sonrası ayrı ölç. Soğuk hata yollarının doğruluğunu koru. |
| 3 | 64 KiB yüklemede işlemci neden fazla çalışıyor? | Aynı içerik özeti ve parça düzeniyle çıplak, eşdeğer, sahiplikli ve ödünç yolları karşılaştır. Çerçeve doğrulaması ile kapasite hesabını birleştiren prototipi ayrı ölç. İptal, EOF, kota ve elde tutulan dilim testleri geçsin. |
| 4 | SQLite neden daha az sayıda tahsisle daha fazla bayt ve CPU kullanıyor? | Aynı veri, sorgu, bağlantı ve transaction ile sorgu yürütme, sonuç çözümleme ve yanıt üretimini ayır. DB süresi ile uygulama CPU’sunu ayrı göster. |
| 5 | Küçük indirme ve WebSocket hız sonuçları farklı makinelerde tekrarlanıyor mu? | Kontrol ve aday sırasını döndür. Kapasitesi yeterli ayrı yük üretici kullan. İki boyut, bilinen ve bilinmeyen uzunluk, HTTP/1.1 ve HTTP/2 sonuçlarını ayrı raporla. |
| 6 | E1’de gerçek kullanıcı daha hızlı çalışıyor mu? | Aynı başlangıç bilgisiyle, bağımsız çalışma ortamlarında eşdeğer bakım ve yeni özellik görevleri çalıştır. Geçen süre, token, araçlar, başarısız denemeler ve kullanıcı tarafından yazılan ayarları birlikte kaydet. |
| 7 | Outbox’ta ölçülen süre farkının kaynağı neresi? | Önce aynı sürümü kendisiyle karşılaştır. Sonra uygulama ve PostgreSQL kaynaklarını ayrı gözle. İş kaydı, alıcı kaydı ve teslim durumunun tutarlılığını her turda doğrula. |
| 8 | Gerçek bir dış tüketici APIKit’i temiz kurabiliyor mu? | Ürün sahibinin seçtiği paket adıyla yayın yapmadan paketleme provası oluştur. Makro, yeniden adlandırma, CLI şablonu, varsayılan ve seçili özellik kurulumlarını temiz tüketicide doğrula. |

**19 Aralık eki.** 1. öncelik kapandı: kök neden erken süre bitimiydi ve istek saati Tokio saatinde birleştirildi; ayrıntı [Q2 parçasında](09-q2-guvenilirlik-ve-outbox.md#124-geçmiş-ci-hatalarından-kalıcı-dersler). Sıradaki öncelik 2 (536 KiB başlangıç kodu).

**20 Aralık eki.** 2. öncelik ölçüldü ([kanıt ve yöntem](../performance/startup-code-2026-12-20/README.md), `a9559a6`). En küçük düzenekte isteğe bağlı modül yok, yani özellik kodunun payı sıfır. 536 KiB, kullanılan kod değil `.text` boyut farkı: yükten sonra her iki ikilinin de bütün kod bölümü bellekte (64 KiB pencerelerin hepsi dolu), `.text` farkı +536,2 KiB. Yük sırasında gerçekten dokunulan kod yalnız +142 KiB (780'e 638). Modüller derlenip kaydedilmeyince fark +226 KiB, etkin modüllerle APIKit eşdeğer Axum'dan 186 KiB az. Başlangıçta dokunulan sayfalar sayfa sayfa ölçülemedi (root veya perf izni gerekiyor). Sıradaki öncelik 3 (64 KiB yükleme CPU'su).

**20 Aralık eki (2).** 3. öncelik ölçüldü ([kanıt ve yöntem](../performance/upload-cpu-2026-12-20/README.md), `a9559a6`). Fark bugün de var: CPU/bayt sahiplikli yolda +%12,32, ödünç yolda +%9,54 (eşli aralık +%6,05…+%14,35). Fark bayt başına değil, istek başına sabit bir maliyet: 1 KiB yüklemede de +9,67 µs, 64 KiB'da +9,87 µs; neredeyse tamamı kullanıcı alanı CPU'su. Çerçeve doğrulaması, parça başı bekleyiciler, gövde yetkisi ve `Limited` birlikte kaldırılınca yalnız ~2 µs kazanılıyor; birleşik çerçeve/kapasite prototipinin tavanı bu. Bekleyen istekte iptal ve süre bekleyicilerinin kaydı ~3–4 µs, geri kalan ~4–6 µs yönetilen istek yaşam döngüsü (E2 eşdeğer düzeneği bunu taşımıyor). `perf` izni olmadığı için donanım sayaçları ölçülmedi. Sonraki adım adayı: bekleyen istek başına tek birleşik iptal/süre bekleyicisi (tavan ~3–4 µs).

**20 Aralık eki (3).** Ürün sahibi aynı gün 1.0.0-beta yayınını ve önce 4 ile 7'nin bitirilmesini istedi; ikisi de `aeeff65` üzerinde, yoğun (başka derleme süren) makinede ölçüldü.

- **4 (SQLite)** ([kanıt](../performance/sqlite-cpu-2026-12-20/README.md)). Fark muhtemelen var ama burada kanıtlanmadı: işlemci/istek +8,28 µs (+%7,6, aralık −0,44…+13,07); kullanıcı alanı +5,94 µs (aralık +1,55…+8,17) sıfırdan ayrık. APIKit %14,5 daha az komut çalıştırıyor; sorgu (`sqlite3_step` 289 komut) ve JSON iki tarafta eşit. "Daha az tahsis, daha çok bayt" açıklandı: küçük katman tahsisleri kalkıyor, kutulanan istek future'ları büyüyor (yönetilen istek ~1,9 KiB, işleyici +272 B; net +650 B). İşlemci farkının nedeni kanıtlanmadı; aday, 3'teki gibi bekleyici kaydı ve uyanma düzeni.
- **7 (Outbox)** ([kanıt](../performance/outbox-duration-2026-12-20/README.md)). Sürümler arasında fark gösterilmedi: aynı ikilinin kendisiyle karşılaştırılması (A/A, 16 çift) −%4,68 [−15,77…+5,35] verdi, yani düzenek ±%10'dan küçük etkiyi ayıramıyor. HEAD–`88d7202` +%9,57 [−9,18…+27,85], HEAD–`ee4dee4` +%4,54 [−5,90…+9,76]. Tamamlanan iş başına uygulama CPU'su ~1,5–1,7 ms, PostgreSQL ~3,4–3,7 ms, duvar süresi 17–21 ms; veritabanı işi her sürümde aynı (4 commit, ~27 WAL kaydı), HEAD 12 yerine 11 SQL çalıştırıyor. 64 ana koşunun hepsinde tutarlılık denetimleri geçti. Tarihsel +%6,19'un gerçek olup olmadığı belirlenemedi; ≤%5 etkiyi ayırmak için sakin ve çekirdek ayrılmış bir makinede ≥24 tur gerekiyor.
- 5 ve 6 bu makinede tek başına yapılamıyor (ayrı yük makinesi, gerçek kullanıcılar); 1.0.0-beta'da bilinen sınır olarak yazılır. 8'in paketleme provası yayın hazırlığında, temiz tüketici kurulumu crates.io yayınından hemen sonra yapılır.

### 16.2 Yol haritasında korunacak sonraki iş alanları

- **E1** kimlik iş akışında gerçek kullanıcı ve ajan maliyeti, etkin RSS ve dağıtım kanıtları.
- **E2** ham HTTP ve WebSocket akışlarının kaynak yönetimi, küçük ve büyük aktarım dengesi ve gerçek istemci kabulü.
- **E3** protokole uygun, kontrollü sıkıştırma. Açılmış veri boyutu, CPU bütçesi ve kapalı modül maliyeti ayrı izlenmeli.
- **E4a** oturum, yetki değişimi, açık bağlantıda süre sonu veya iptal, yeniden bağlanma ve dağıtım taşıması.
- **E4b** tanımlı taraflar arasında isteğe bağlı içerik koruması. Anahtar yaşam döngüsü ve desteklenen istemciler belirlenmeden genel şifreleme desteği ilan edilmemeli.
- **E5** minimal REST, SQL CRUD, çok kiracılı, finansal, gerçek zamanlı, dağıtık ve arka plan işlerinden oluşan uygulama portföyünde gerçek görev kabulü.
- **Q1 ve Q2** maliyet ve güvenilirlik kontrolleri birbirine paralel sürmeli. Yeni yetenek geldiğinde ilgili eski sınırlar yeniden ölçülmeli.

### 16.3 Bu aşamada yeniden yazım kararı nasıl verilmeli?

Axum’u kaldırmak veya yeni bir HTTP motoru yazmak için bu kayıtta yeterli kanıt yok. İstek başına CPU farkı public senaryolarda zaten APIKit lehinde. Ek RSS’nin büyük kısmı ilk isteğe gelmeden gözleniyor. Önce yüklenen kodun hangi iş için gerekli olduğu belirlenmeli. Bir gün taşıma katmanını değiştirmek gündeme gelirse aynı sözleşmeler, hata yolları ve uzun bağlantı ömürleriyle küçük bir prototip karşılaştırılmalı.

Benzer biçimde her tahsisi ortadan kaldırmaya çalışmak doğru hedef olmayabilir. Bir defalık başlangıç tahsisi binlerce istek boyunca kod çoğalmasını önlüyorsa, bir defalık maliyet ile sürekli maliyet aynı raporda gösterilmelidir.
