# E2 byte aktarımı ve gerçek zamanlı iletişim

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 9. E2 byte aktarımı ve gerçek zamanlı iletişim

### 9.1 Asıl maliyet nerede doğdu?

Bir dosyayı tek parçada belleğe almak kolaydır. Aynı yöntemi çok sayıda eşzamanlı yüklemeye uyguladığımızda toplam bellek tüketimi kontrolsüz büyüyebilir. Akış kullanmak tek başına çözüm sağlamaz. Bir tüketici küçük bir parçanın referansını saklarsa büyük arka tamponun bellekte kalmasına neden olabilir. Taşıma tamamlandığında bile kapasite gerçekten serbest kalmamış olabilir.

Bu yüzden E2’de üç sınır ayrıldı. Toplam aktarılabilir veri, tek üretici parçasının boyutu ve işlem sırasında elde tutulabilecek tampon miktarı. Bir transferin kotası ile o transferden saklanan verinin kotası ayrı ömürlere sahiptir. Son görünüm bırakılıncaya kadar gerekli kapasite hesapta kalmalıdır.

| Yol | Uygulanan davranış | Dikkat edilecek nokta |
|---|---|---|
| `ByteUpload<N>` | Bilinen veya bilinmeyen boyutta ham HTTP verisi, elde tutulabilen parçalar | Tam başarı için gerçekten akış sonuna ulaşılmalı. |
| `Api::route_upload` ve `BorrowedUpload::for_each_chunk` | Gelen parçayı çağrı sırasında işleme, örneğin SHA-256 hesabı | Ödünç alınan dilimin ömrü geri çağrıyla biter. Sonradan saklama gereksinimine uygun değildir. |
| `ByteDownload::bytes`, `stream`, `stream_with_length` | Sabit veya akış hâlinde HTTP/1.1 ve HTTP/2 çıktısı | Başlıklar çıktıktan sonraki üretici hatası gövdeyi keser. HTTP durumunu geriye dönük değiştiremez. |
| Binary WebSocket | Yerel mesaj sınırları, sınırlı kuyruk, bağlantı ve tenant bütçesi | JSON WebSocket ile farklı codec. `BinaryMessage::forward` değişmeyen mesajı aynı bağlantıya aktarır. |
| SSE ve gRPC | SSE metin olayları, gRPC yerel protobuf mesajları | Ham byte katmanı bu protokollerin çerçeveleme kurallarını üstlenmez. |

Güncel CLI ve yerel Rust istemcilerinde HTTP ve WebSocket örnekleri var. Yönetilen byte akışı veya opaque binary WebSocket içeren belge için `contract sdk`, `sdk_streaming_unsupported_use_native_client` sonucunu verir. Bu bilinçli sınır, otomatik üretilmiş bir istemcinin akış sahipliğini eksiksiz uyguladığı izlenimini önler. HTTP range/resume, multipart ve otomatik içerik sıkıştırmasını bu çalışma sağlamaz.

### 9.2 #45’ten #50’ye

#45 ile açık byte sözleşmeleri, gövde sahipliği, gerçek aktarım testleri ve binary WebSocket geldi. #48, uygun tamponları yeniden kullanmak için `Bytes → Vec → Box` sahiplik dönüşümünden yararlandı. Tenant kapasite nesneleri sınırlı biçimde tekrar kullanılmaya başlandı. İptal ve süre bekleyicilerinin kurulması gerçekten bekleme gerektiği ana ertelendi.

#50’nin `5924e53` raporunda üç uygulama sürümüyle 294.912 tamamlanmış aktarım ölçüldü. Tablo **o günkü ana dal `048c72e` ve #48 kaynak sürümüne** göre aktarım hızını gösterir.

| Senaryo | #50 ara adayı / eski main | #50 ara adayı / #48 |
|---|---:|---:|
| Bilinen uzunlukta indirme 64 KiB | −%13,3 | −%10,5 |
| Bilinen uzunlukta indirme 1 MiB | +%20,3 | −%3,1 |
| Bilinmeyen uzunlukta indirme 64 KiB | −%5,2 | +%11,6 |
| Bilinmeyen uzunlukta indirme 1 MiB | +%481,9 | −%7,1 |
| Yükleme 64 KiB | −%2,7 | −%1,3 |
| Yükleme 1 MiB | −%3,8 | −%2,3 |
| WebSocket 4 KiB | −%7,7 | +%0,4 |
| WebSocket 64 KiB | +%22,2 | +%9,1 |

+%481,9 sonucu, eski APIKit sürümünün bilinmeyen uzunluktaki büyük indirmede ne kadar geride kaldığını gösterir. Axum karşısında beş katlık bir üstünlük iddiasına dönüştürülemez. #48 ile sekiz karşılaştırmanın tümünde güven aralıkları sıfırı içeriyordu. Birleşmenin kazanımı kesin olarak bozduğu gösterilemedi.

Aynı ara rapordaki ayrı DHAT tanısında 64 KiB bilinmeyen indirme 25’e karşı 46, yükleme 26,45’e karşı 48,01 tahsis yaptı. WebSocket 4 KiB için 4’e karşı 3’tü. Büyük indirmedeki hız artışı HTTP tahsis açığını kapatmamıştı.

### 9.3 #52’de maliyeti adım adım ayırmak

Aşağıdaki rakamlar tamamlanan 64 KiB işlem başına yaklaşık marjinal tahsis sayılarıdır. Karşılaştırma düzeneği geliştikçe kontrol uygulaması da değişti. Bu nedenle tek bir kesintisiz performans serisi gibi okunmamalıdır.

| Aşama | Bilinmeyen indirme | Yükleme | Ne değişti? |
|---|---:|---:|---|
| `a5d6c66` | 37,95 | 41,18 | HTTP yöntemi kutulanmadan önce koordinasyon ve limitleri uygula. |
| `34a0f63` | 33,90 | 36,19 | Giriş limiti ve byte penceresini birleştir, indirme adaptörünü doğrudan yanıt sahibine taşı. |
| `2349c9c` | 32,95 | 35,14 | İki ilişkilendirme başlığı için ortak alan kullan. Bu aşamadaki sayılar tek tanısal çift. |
| `d8995dd` | 26,95 | 29,11 | İstek verilerini ortaklaştır, varsayılan yanıt yollarını bir kez bağla, bekleme durumunu yeniden kullan. |
| `bf0f599` sonrasındaki ölçüm | 24,95 | 27,05 | Tamamlanmış işlem alanı ile boş byte penceresini sınırlı tekrar kullan. |
| `cb5fc04` | Ayrı aşama | Sahiplikli yol | Hemen hazır gövdelerde kapanış ve son parça işlerini ertele. CLI iptal testini uyarla. |
| `46cefa3` | Bu turda aynı seri tekrarlanmadı | 21,01 | Veriyi senkron tüketen özel yol. Sahiplikli yükleme ayrı seçenektir. |

Tamamlanmış işlem alanı için worker başına en fazla 16 KiB’lik bir yeniden kullanım sınırı var. Bekleyen veya terk edilen işin durumu havuza dönmemeli. Boş pencerenin içinde izin, semafor veya kiracı referansı kalmamalı. Kullanıcıya verilmiş veri söz konusu olduğunda `drop` sırası, ölçülen hız kadar önemlidir.

### 9.4 Beş ayrı kavramı karıştırma

1. **Taşıma** HTTP, WebSocket, SSE veya gRPC’nin ne sağladığıdır.
2. **Temsil ve çerçeveleme** JSON, protobuf, ham byte veya uygulama mesajının sınırlarını belirler.
3. **Sıkıştırma** ağdaki boyutu, CPU’yu ve açılmış veri bütçesini değiştirir. Yönetilen E3 hâlâ plan aşamasında.
4. **TLS** bağlantının korunmasıyla ilgilidir. Gerçek dağıtım, vekil sunucu ve istemci koşulları ayrıca sınanır.
5. **Uygulama verisinin şifrelenmesi** hangi tarafın hangi içeriği okuyacağıyla ilgilidir. E4b için ayrı güven ve anahtar yönetimi kararı gerekir.

**Kaynaklar** · [Byte akışları](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/E2-BYTE-STREAMS.md) · [CLI ve istemci sınırları](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/E2-BYTE-TOOLING.md) · [Karşılaştırma protokolü](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/E2-BYTE-PROTOCOL.md) · [#48 deneyleri](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/performance/e2-transfer-costs/README.md)
