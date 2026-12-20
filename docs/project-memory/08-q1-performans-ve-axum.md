# Q1 çalışma zamanı, bellek ve Axum karşılaştırması

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 10. Q1 çalışma zamanı ve bellek deneyleri

### 10.1 #38’de fark edilen sorun

[ADR 0032](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0032-verified-performance-gaps.md) beş public senaryoda yerel RSS farkını +%33,67–36,68, API anahtarı doğrulama CPU farkını +%21,60 olarak kaydetti. Bütün özelliklerin derlenip kullanılmadığı ayrı bir karşılaştırmada en küçük derlemeye göre CPU +%22,80 ve RSS +%99,25 idi. PostgreSQL Outbox süresinde de önceki APIKit temel sürümüne göre +%6,19 görüldü.

Bu dört sayının paydaları farklıdır. İlk ikisi eşdeğer uygulama, üçüncüsü aynı ürünün özellik seçimi, sonuncusu ürün sürümleri arasındaki farktır. Aynı yüzde tablosuna konulduklarında bile aynı soruyu yanıtlamazlar.

### 10.2 Hangi işlem gerçekten bekliyor?

Bir asenkron işlem ilk yoklamada hazır olabilir. Böyle bir iş için iptal ve zamanlayıcı bekleyicilerini peşinen kaydetmek gereksiz olabilir. Geliştirilen yol, işlem başlamadan süre ve iptali kontrol eder, aynı future’ı sabit bir yerde tutar ve iş beklerse mevcut gelecekle beklemeye devam eder. Sonucun tüketiciye verilmesinden önce terminal koşullar yeniden kontrol edilir.

Bu yaklaşımın kritik yanı üreticiyi iki kez çalıştırmamaktır. İlk yoklamanın geçici dönüş tipini gereğinden uzun yaşatmak tüketicinin `Send` gereksinimlerini bile değiştirebilir. Bu yüzden performans değişikliği, derleme sözleşmesi ve bırakılma sırası testleriyle birlikte değerlendirildi.

#49’da işlem başına tek sabitlenmiş alan, #50’de ise üretici tipinden bağımsız ortak bekleme kodu kullanıldı. #51’de yalnız girişte gerekli olan limitin yanıta da uygulanmasından kaynaklanan katman azaltıldı. Ham gövdeyi doğrudan alan handler’larda sınır yine uygulanıyor.

### 10.3 RSS neden yalnızca az tahsis yaparak düzelmedi?

**RSS** o anda RAM’de yerleşik süreç sayfalarının toplamıdır. Buna kod, dosya eşlemeleri, ortak kütüphaneler, anonim bellek ve stack gibi bileşenler girebilir. **Tahsis sayısı** bir işi bitirmek için kaç kez bellek alındığını, **tahsis edilen bayt** ise bu işlemlerin toplam boyutunu anlatır. Aynı sayfa birçok defa kullanılmış olabilir.

| Kontrol noktası | Yerel public tepe RSS farkı | Ölçümün anlamı |
|---|---:|---|
| #38 | +%33,67–36,68 | Başlangıçtaki açık. |
| #50 ara adayı `5924e53` | +%29,26–32,33 | E1, E2 ve Q1 birleşik raporu. |
| #51 başlangıç ve temizlik paylaşımı | +%21,34–24,74 | 90 koşu, 8.006.285 başarılı istek. |
| #52 `46cefa3` standart yerel seri | +%18,22–20,43 | 135 koşu, 13.761.043 başarılı istek. Aralıkların üst uçları %20’yi aşıyor. |

Bu satırlar farklı tarihlerdeki ölçüm gruplarını özetler. Bunları birbirinden çıkararak tek bir refactor’ın kesin etkisi hesaplanamaz. #51’in kendi kontrollü deneyinde ise önceki `8b13fa0` derlemesine göre tepe RSS medyanları %4,00–6,60 düştü. Başlangıçta tek seferlik kutulama maliyeti kabul edildi, bazı başlangıç tahsis baytları arttı.

| #52 standart yerel bellek fotoğrafı | Eşdeğer Axum | APIKit | APIKit farkı |
|---|---:|---:|---:|
| Sunucunun kendi çalıştırılabilir sayfaları, dinlemeye başladığında | 1.012 KiB | 1.548 KiB | +536 KiB |
| Aynı sayfalar, yük sonrasında | 1.076 KiB | 1.612 KiB | +536 KiB |
| Paylaşılan kütüphaneler dâhil çalıştırılabilir eşlemeler, yük sonrası | 1.632 KiB | 2.172 KiB | +540 KiB |
| Adlandırılmış heap bölgesi, yük sonrası | 180 KiB | 176 KiB | −4 KiB |

Fotoğraflar tepe RSS sayılarını oluşturan anlık ve eksiksiz bir toplam değildir. Özellikle adlandırılmış heap tüm anonim belleği kapsamaz. Yine de farkın ilk istekten önce var olması, başlangıçta erişilen kodun ve bağlayıcı yerleşiminin ayrıca incelenmesini haklı çıkarır.

**20 Aralık eki ([ölçüm](../performance/startup-code-2026-12-20/README.md), `a9559a6`).** Aynı ölçüt bugün 1.528'e 1.034 KiB (dinlemede), 1.592'ye 1.056 KiB (yük sonrası, +536). Fark başlangıç işi değil, kod bölümünün boyutu: yükten sonra iki ikilinin de bütün `.text` bölümü bellekte, `.text` farkı +536,2 KiB. İstek yükü sırasında dokunulan kod +142 KiB. Fark kaynağı: APIKit'in kendi kodu +176,2 KiB (`app` 53,7, `resource` 28,5, `contract` 27,9, `request` 25,3), APIKit türleriyle örneklenen genel kod (core 153,5, çoğu drop glue; tokio 27,3; alloc 25,7; axum 19,4). Gerçek modüller derlenince fark +226 KiB'a iniyor, etkin modüllerle APIKit 186 KiB daha az. Bu sayfalar dosyadan okunan, geri alınabilen ve aynı ikiliyi çalıştıran süreçlerce paylaşılan sayfalardır.

### 10.4 Son üç commitin katkısı

| Commit | Değişiklik | Kanıt |
|---|---|---|
| `8a8cc17` | Sınırların önceden çözülmesi, ödünç yükleme ve aynı bağlantıda binary mesajın sahiplik aktarımı | Yeni yöntemler için doğrudan Axum’da eşdeğer yollar eklendi. Eski tüketim türleri korundu. |
| `ea38ae4` | WebSocket testini gerçek bırakılma bildirimine bağlama ve profil güdümlü deney kaydı | Sorunlu sıra 12/12 başarısız, düzeltilmiş sıra 12/12 ve normal tekrarda 100/100 başarılı. |
| `46cefa3` | Route limitlerini mevcut paylaşılan çalışma zamanı alanına taşıma | Plaintext ve JSON’da bir önceki düzene göre istek başına 64 bayt, `cb5fc04`’e göre net 40 bayt daha az. |

**Çıkarım.** Genel bir katmanın kod boyutu, bekleme durumu, istek başına maliyeti ve nadir hata yolları ayrı incelenmelidir. Bir alanda tasarruf diğer alanda pahalı olabilir.

## 11. Axum karşılaştırmasının son tablosu

### 11.1 “Axum” denildiğinde hangi uygulama?

| Referans | Neyi ölçer? | Neden ayrı tutuluyor? |
|---|---|---|
| Saf Axum, `plain` | En az ek işlemle aynı temel yanıt veya aktarım | Bazı kota, korelasyon, kuyruk ve ömür güvencelerini taşımaz. Teknik alt sınırı gösterir. |
| Eski E2 `native` | Doğrudan yazılan, sınırlı ve sahiplikli aktarım | Eski sonuçları korur. Bu kontrol zaten iptal, süre ve kota maliyeti taşıyordu. |
| Eşdeğer Axum, `matched` | Belirli bir işte aynı gözlemlenebilir kuralları elle gerçekleştiren yalın uygulama | Yeni performans hedeflerinin ana karşılığıdır. Sadece eşleştirilen davranış için geçerlidir. |
| APIKit önceki sürümü | Değişikliğin kendi ürünü geriletip geriletmediği | `main`, bir ara commit veya önceki deney olabilir. SHA belirtilmelidir. |

GitHub’daki public HTTP düzeneğinde `raw` etiketi, kabul ve yanıt davranışı içeren elle yazılmış Axum örneğini anlatır. E2’deki `plain` ile aynı anlamı taşımaz. İlk eşleştirme denemesinde genel bir Axum middleware’i yaklaşık 15 ek tahsis yaratmıştı. Kontrol uygulaması doğrudan yanıt ve statik başlık adları kullanacak şekilde sadeleştirildi. Karşı tarafı gereksiz maliyetli bırakan bir deney, APIKit’i olduğundan iyi gösterirdi.

### 11.2 Eski kabul sınırları ve yeni üstünlük hedefi

| Ölçü | Ana sınır | İleri sınır | 16 Aralık ek hedefi |
|---|---:|---:|---:|
| Tamamlanan iş hacmi | En fazla %10 kayıp | En fazla %3 kayıp | %5–10 artış |
| P50 | En fazla %10 artış | En fazla %3 artış | Ayrı yeni oran belirtilmedi |
| P99 | En fazla %15 artış | En fazla %5 artış | %10 düşüş |
| İstek başına CPU | En fazla %15 artış | En fazla %5 artış | %10 düşüş |
| Tepe RSS | En fazla %20 artış | En fazla %10 artış | Eşit veya daha düşük |
| Tamamlanan işlem başına tahsis | En fazla %15 artış | En fazla %5 artış | %30–50 düşüş |
| Akışta faydalı bayt başına CPU | Aktarım profiline göre izlenir | Aktarım profiline göre izlenir | Eşit veya daha düşük |

Ek hedeflerde aralığın alt ucu ilk başarı, üst ucu ileri başarı olarak kullanılır. Kullanılmayan opsiyonel modüller için ölçülebilir ek iş bırakmama hedefi vardır. Başarı her senaryoda davranış eşitliği ve hedef içinde kalan eşleştirilmiş %95 aralıkla değerlendirilir.

### 11.3 #52 son commit, GitHub public HTTP

Dokuz dönüşümlü tekrar, 2 saniye ısıtma, 5 saniye ölçüm. Yüzdeler APIKit’in eşdeğer Axum’a göre değişimidir. CPU ve gecikmede eksi, hacimde artı daha iyidir. Son sütun ayrı tepe RSS medyanlarını gösterir.

| Senaryo | CPU/istek ve %95 aralık | Hacim | P99 | RSS, Axum → APIKit |
|---|---:|---:|---:|---:|
| `/plaintext` | −%7,80 [−8,95 … −7,26] | +%2,01 | −%6,06 | 4,36 → 4,89 MiB |
| `/json` | −%8,34 [−8,63 … −6,91] | +%0,67 | −%0,09 | 4,38 → 4,88 MiB |
| `/echo` | −%2,39 [−3,27 … −0,38] | −%2,46 | +%1,99 | 4,36 → 4,91 MiB |
| `/resources`, 0 | −%7,70 [−7,90 … −6,25] | +%1,79 | −%9,67 | 4,37 → 4,91 MiB |
| `/resources`, 32 | −%7,34 [−9,06 … −4,92] | +%2,00 | −%3,33 | 4,39 → 4,98 MiB |

Beş CPU aralığı da APIKit lehine. Hiçbiri %10 düşüş hedefini karşılamıyor. Hacim ve P99 aralıklarının beşi de sıfırı içeriyor. Yük üretici CPU kullanımı %99,4–99,7 düzeyindeydi. Sunucunun ulaşabileceği mutlak en yüksek kapasiteyi bu koşudan çıkarmak doğru olmaz. Aynı CI koşusunda beş RSS sonucu eski %20 sınırını karşıladı, yeni eşitlik hedefine ulaşmadı.

### 11.4 Bellek tahsisi ve etkin adaptörler

| İşlem | Eşdeğer Axum → APIKit tahsis sayısı | Ölçüm ve yorum |
|---|---:|---|
| Plaintext | 42 → 21 | Yerel DHAT, −%50,00 |
| JSON | 46 → 25 | Yerel DHAT, −%45,65 |
| Echo | 57,19 → 38,10 | Yerel DHAT, −%33,43 |
| 0 veya 32 kaynak | 46 → 25 | CI, 13.096 → 11.851 bayt |
| Kimlik doğrulama | 53 → 31 | CI, CPU −%1,59 ve aralık sıfırı içeriyor. |
| Önbellek | 46,08 → 23,08 | CI, CPU −%1,67 ve aralık sıfırı içeriyor. |
| SQLite | 61,96 → 39,17 | CI, tahsis edilen bayt 22.651 → 23.449. CPU +%2,41, hacim −%2,22. |
| Şema doğrulama | 95,00 → 58,00 | CI, P99 +%17,13 ve %95 aralık −%2,02 ile +%39,36. |

Plaintext ve JSON’daki tahsis sayısı üstünlüğü `cb5fc04`’te zaten mevcuttu. Son üç commitin bu isteklerde gösterdiği ek katkı tahsis edilen bayt miktarıdır. SQLite satırı, daha az tahsis sayısının neden otomatik hızlanma anlamına gelmediğini gösteriyor. 20 Aralık [ölçümü](../performance/sqlite-cpu-2026-12-20/README.md): ek baytlar daha büyük kutulu istek future'larından geliyor (net +650 B); APIKit %14,5 daha az komut çalıştırdığı hâlde kullanıcı alanı CPU'su +5,94 µs, nedeni kanıtlanmadı.

### 11.5 E2 özel yollarında saf ve eşdeğer karşılaştırma

| Tamamlanan iş | Saf Axum | Eşdeğer Axum | APIKit | Eşdeğere göre sayı | Eşdeğer → APIKit bayt |
|---|---:|---:|---:|---:|---:|
| 64 KiB SHA-256 yükleme | 16 | 26,02 | 21,01 | −%19,24 | 3.466 → 3.006 |
| 4 KiB binary WebSocket | 0 | 2,00 | 0,99 | −%50,39 | 4.144 → 4.096 |

Sayılardaki kesirler tekrarlı süreç ölçümlerinden türetilen işlem başı maliyetlerdir. Saf WebSocket’te sıfıra yakın marjinal tahsis görüldüğü için yüzde hesabı yapılmaz. Özel yüklemede eşdeğer Axum’a göre bayt kazancı **%13,25**. Eski APIKit’in parçaları saklamaya uygun yoluyla kıyaslandığında 70.347 → 3.006 bayt, yani **%95,72**. Karşılıkları ve kullanım şartları farklıdır.

**Derleme ve yerel test çakışması olmadan yapılan tekrar.** Aynı makinede 12 dönüşümlü çift, 96 koşu, 319.488 tamamlanmış işlem ve sıfır hata. Sunucu çekirdekleri 4–5, istemci çekirdekleri 6–7, dört istemci.

| İşlem | CPU/bayt | Hacim | P99 | Tepe RSS |
|---|---:|---:|---:|---:|
| Yükleme 64 KiB | +%7,99 | −%2,03 | −%8,88 | +%10,20 |
| Yükleme 1 MiB | +%2,22 | +%1,61 | −%6,98 | +%7,33 |
| WebSocket 4 KiB | +%5,74 | +%12,52 | −%17,62 | +%11,15 |
| WebSocket 64 KiB | +%1,80 | −%0,42 | −%0,58 | +%9,39 |

4 KiB WebSocket hacim aralığı +%6,08 ile +%29,01 arasında. Bu grupta %5 hedefi karşılandı. İlk, daha gürültülü grupta aynı sonuç doğrulanmadı. 64 KiB yükleme CPU aralığı +%3,04 ile +%14,06, P99 aralığı ise −%14,38 ile −%1,88. Bir işin P99 gecikmesi azalırken işlemci kullanımı artabilir.

**20 Aralık eki ([ölçüm](../performance/upload-cpu-2026-12-20/README.md), `a9559a6`).** 64 KiB yükleme CPU farkı, veri akışından değil istek başına sabit maliyetten geliyor (1 KiB'da da yaklaşık +10 µs). Bekleyen istekte kurulan iptal/süre bekleyicileri ~3–4 µs, çerçeve denetimleri ~2 µs, kalan ~4–6 µs yönetilen istek yaşam döngüsü. Hızlı JSON/plaintext istekleri beklemediği için bu bekleyicileri hiç kurmaz; HTTP şeridinde APIKit'in önde, yüklemede geride olması bununla uyumlu.

**Verinin işaret ettiği karar** özel yolları uygun tüketiciler için korumak, sahiplik gerektiren yolu kaldırmamak ve tüm aktarım biçimlerinde üstünlük ilan etmemektir.

**Birincil kayıtlar** · [#52 deney günlüğü](https://github.com/ugur-murat-alt/ApiKit/pull/52) · [CI public ölçümü](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875037/job/153581683627) · [CI etkin adaptörler](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875037/job/153581683749)
