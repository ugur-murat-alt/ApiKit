# İlk fikir, amaç ve değişen hedefler

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 2. İlk fikir ve değişen hedefler

### 2.1 Başlangıçtaki kullanıcı beklentisi

9 Aralık’taki ilk görüşmelerde iki günlük sorun öne çıktı. Birincisi benzer API standartlarının her projede yeniden yazılmasıydı. İkincisi, basit bir endpoint’in çalışıp çalışmadığını anlamak için bütün uygulamayı elle ayağa kaldırmanın gereksiz zaman almasıydı. Bu iki ihtiyaç ürünün kütüphane ve CLI olarak birlikte gelişmesini açıkladı.

İlk tasarım REST ve JSON ile başladı. Olgun Rust bileşenlerini kullanma, düşük seviyeli erişimi koruma, opsiyonel modülleri ihtiyaca göre açma ve makroları açık bir builder modeli üzerine kurma kararı alındı. Sonraki aşamada canlı veri, ham byte, servisler arası iletişim ve arka plan işleri eklendi. Kullanıcının sıkıştırılmış, şifreli ve şifresiz veri talepleri de aynı yol haritasına girdi. Bunların uygulanma durumları farklıdır.

### 2.2 Hedefler neden değişti?

| Dönem | Karar | Gerekçe |
|---|---|---|
| İlk tasarım | Altyapı kodunun %80 azalabileceği varsayımı | Gerçek bir uygulamada ölçülmemiş başlangıç beklentisi. |
| Sipariş ve stok uygulaması | Aynı iş kurallarını kullanan iki uygulamayı say | Deney, alan kodu ile çerçeveye taşınabilir işin ayrı tutulması gerektiğini gösterdi. |
| #25 ve #26 | Uygulanabilir profillerde en az %20, ileri düzeyde %40 kaynak azaltımı | Ölçülebilir hedef, zaman ve ajan maliyetiyle birlikte değerlendirilecek. Eski %80 alanları tarihsel anlamını koruyor. |
| 13 Aralık, ADR 0035 | Yayın öncesi yetersiz API’leri değiştirme serbestliği | Henüz yayımlanmamış üründe kullanıcı faydasını artıran kırıcı değişikliklerin önünü açmak. Eski veri, hata anlamı ve erişim güvenceleri korunacak. |
| 14–15 Aralık | E1, E2 ve Q1 çalışmalarını gerçek açıklar etrafında yoğunlaştır | Yüksek test sayısı, artan altyapı kodunu ve bellek yükünü tek başına açıklamıyordu. |
| 16 Aralık | Eşdeğer elle yazılmış Axum’u geçmek | Uçtan uca kontrol sayesinde gereksiz tekrarları kaldırma fırsatını ayrı hedeflerle takip etmek. Eski sınırlar gerileme kontrolü için kaldı. |

### 2.3 Kalıcı kararlarla oturuma özgü talimatları ayır

Ürün sahibinin kalıcı tercihi, hedeflerin ve başarı ölçütlerinin açık olması, uygulama yolunun teknik muhakemeye bırakılmasıdır. Fayda gösterilebiliyorsa refactor, silme ve yeniden tasarım mümkündür. Bir denemenin pahalı çıkması da değerli sonuçtur.

Bazı erken oturumlarda bağımsız dallar ve taslak PR’lar istendi. Daha sonra uygun çalışmaların sırayla birleştirilmesi, ardından #52 üzerinde doğrudan ilerlenmesi istendi. Bu geçmiş, gelecekte her değişikliğin otomatik olarak birleştirileceği veya bir sürümün yayımlanacağı anlamına gelmez. Kapsamı etkileyen son açık kullanıcı kararı ve güncel depo durumu birlikte okunmalıdır.

**Kaynaklar** · [Kuruluş kararı](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0001-foundation.md) · [Ürün hedefleri](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/PRODUCT-TARGETS.md) · [Ürün evrimi ve veri akışları](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0035-product-evolution-and-data-flows.md)
