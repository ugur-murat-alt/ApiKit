# Git ve PR kronolojisi

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 3. Git ve PR kronolojisi

Tablo, `main` dalının birinci ebeveyn geçmişindeki bütün ana birleşimleri izler. Birkaç kaynak PR aynı entegrasyon içinde yer aldığı için her numara ayrı bir yayın sayılmaz. Tarihler Git kayıtlarındaki günlerdir.

| Tarih | Kaynak çalışmalar ve katkıları | Birleşim ve ana dal kaydı |
|---|---|---|
| 9 Aralık | İlk kaynak ağacı, biçimlendirme düzeltmeleri, CLI’nin Axum erişimi, ilk kilit dosyası, lisans ve doğrulama | `be21686` → `a37c877` |
| 10 Aralık | [#1](https://github.com/ugur-murat-alt/ApiKit/pull/1) kaynakların yaşam döngüsü, [#2](https://github.com/ugur-murat-alt/ApiKit/pull/2) HTTP istek yönetimi, [#3](https://github.com/ugur-murat-alt/ApiKit/pull/3) CLI ve izole test ortamı | [#4](https://github.com/ugur-murat-alt/ApiKit/pull/4) · `f2a9be8` |
| 10 Aralık | [#5](https://github.com/ugur-murat-alt/ApiKit/pull/5) SQL ve önbellek, [#6](https://github.com/ugur-murat-alt/ApiKit/pull/6) yapılandırma ve dayanıklılık, [#7](https://github.com/ugur-murat-alt/ApiKit/pull/7) makrolar ve sözleşmeler | [#8](https://github.com/ugur-murat-alt/ApiKit/pull/8) · `82c80d3` |
| 10 Aralık | [#9](https://github.com/ugur-murat-alt/ApiKit/pull/9) kimlik ve yetkilendirme, [#10](https://github.com/ugur-murat-alt/ApiKit/pull/10) gözlemlenebilirlik ve dış çağrılar, [#11](https://github.com/ugur-murat-alt/ApiKit/pull/11) trafik, idempotency ve HTTP önbelleği | [#12](https://github.com/ugur-murat-alt/ApiKit/pull/12) · `6c45df0` |
| 10 Aralık | [#13](https://github.com/ugur-murat-alt/ApiKit/pull/13) sözleşme farkları, SDK ve sayfalama, [#14](https://github.com/ugur-murat-alt/ApiKit/pull/14) performans ve yanıt sahipliği, [#15](https://github.com/ugur-murat-alt/ApiKit/pull/15) CLI geliştirme akışı | [#16](https://github.com/ugur-murat-alt/ApiKit/pull/16) · `c001c29` |
| 10 Aralık | [#17](https://github.com/ugur-murat-alt/ApiKit/pull/17) bağımlılıklar ve sürüm koşulları, [#18](https://github.com/ugur-murat-alt/ApiKit/pull/18) yaşam döngüsü ve şema maliyeti, [#19](https://github.com/ugur-murat-alt/ApiKit/pull/19) sipariş ve stok referansı | [#20](https://github.com/ugur-murat-alt/ApiKit/pull/20) · `c59de8c` |
| 11 Aralık | [#21](https://github.com/ugur-murat-alt/ApiKit/pull/21) önceki kabul kanıtları, [#22](https://github.com/ugur-murat-alt/ApiKit/pull/22) geliştirici ve ajan keşfi, [#23](https://github.com/ugur-murat-alt/ApiKit/pull/23) WebSocket ve SSE, [#24](https://github.com/ugur-murat-alt/ApiKit/pull/24) tipli altyapı bileşimi. [#26](https://github.com/ugur-murat-alt/ApiKit/pull/26) ürün hedeflerini bu çalışmaya taşıdı. | [#25](https://github.com/ugur-murat-alt/ApiKit/pull/25) · `b6eeae7` |
| 11 Aralık | [#27](https://github.com/ugur-murat-alt/ApiKit/pull/27) denetimli arka plan işleri, [#28](https://github.com/ugur-murat-alt/ApiKit/pull/28) olaylar ve webhook, [#29](https://github.com/ugur-murat-alt/ApiKit/pull/29) Tonic tabanlı gRPC | [#30](https://github.com/ugur-murat-alt/ApiKit/pull/30) · `e07133b` |
| 12 Aralık | [#31](https://github.com/ugur-murat-alt/ApiKit/pull/31) statik eklentiler, [#32](https://github.com/ugur-murat-alt/ApiKit/pull/32) PostgreSQL Outbox, [#33](https://github.com/ugur-murat-alt/ApiKit/pull/33) S3 uyumlu nesne depolama | [#34](https://github.com/ugur-murat-alt/ApiKit/pull/34) · `ee4dee4` |
| 13 Aralık | [#35](https://github.com/ugur-murat-alt/ApiKit/pull/35) geliştirici deneyimi, [#36](https://github.com/ugur-murat-alt/ApiKit/pull/36) üretim güvenilirliği, [#37](https://github.com/ugur-murat-alt/ApiKit/pull/37) çalışma zamanı maliyetleri | [#38](https://github.com/ugur-murat-alt/ApiKit/pull/38) · `88d7202` |
| 13 Aralık | [#39](https://github.com/ugur-murat-alt/ApiKit/pull/39) doğrulanmış performans açıkları, [#40](https://github.com/ugur-murat-alt/ApiKit/pull/40) kurtarma ve saha koşullarına yakın testler, [#41](https://github.com/ugur-murat-alt/ApiKit/pull/41) tüketici maliyeti ve deney tasarımı | [#42](https://github.com/ugur-murat-alt/ApiKit/pull/42) · `b95b3f4` |
| 14 Aralık | [#43](https://github.com/ugur-murat-alt/ApiKit/pull/43) E1 gerçek kimlik iş akışı, [#44](https://github.com/ugur-murat-alt/ApiKit/pull/44) Q1 çekirdek performansı, [#45](https://github.com/ugur-murat-alt/ApiKit/pull/45) E2 yönetilen byte akışları | [#46](https://github.com/ugur-murat-alt/ApiKit/pull/46) · `048c72e` |
| 15 Aralık | [#47](https://github.com/ugur-murat-alt/ApiKit/pull/47) E1 uygulama yükünü azaltma, [#48](https://github.com/ugur-murat-alt/ApiKit/pull/48) E2 transfer maliyetleri, [#49](https://github.com/ugur-murat-alt/ApiKit/pull/49) Q1 tek işlem alanı ve Outbox sadeleştirmesi | [#50](https://github.com/ugur-murat-alt/ApiKit/pull/50) · `029b440` |
| 15 Aralık | HTTP giriş sınırının kapsamı, başlangıç ve kapanış kodu paylaşımı | [#51](https://github.com/ugur-murat-alt/ApiKit/pull/51) · `1e8b206` |
| 15–16 Aralık | HTTP dispatch, bellek sahipliği, özel yükleme yolu, WebSocket iletimi, üçlü Axum karşılaştırması ve yeni hedefler | [#52](https://github.com/ugur-murat-alt/ApiKit/pull/52) · `46cefa3` · 16 Aralık kaydında ana dala girmemişti |
| 17 Aralık | #52 içeriği değişmeden birleşti (dal ucu `46cefa3`) | [#52](https://github.com/ugur-murat-alt/ApiKit/pull/52) · `a24a6f7` |

**19 Aralık eki.** #52, 17 Aralık 2026'da `46cefa3` ucuyla `main`'e birleşti (`a24a6f7`). Bu tarihten 19 Aralık'a kadar yeni commit veya açık PR yok. `46cefa3` ve `a24a6f7` aynı kaynak ağacını taşır (tree `d5fb412cd1196b8f459357d1c7051b2e62f0eb00`, `git diff` boş); bu yüzden #52 için 16 Aralık'ta kaydedilen ölçümler bugünkü `main` kaynağına da aittir.

### 3.1 Entegrasyonlar sırasında değişen düşünce

**#4–#16.** Kaynak grafiği, HTTP ve CLI ilk olarak ayrı geliştirildi. Birleştirmelerde kritik konu ömürlerin birbirine bağlanmasıydı. CLI testinin bitmesi, sunucunun düzgün kapanması ve bağımlılıkların serbest bırakılması tek sürecin parçaları hâline geldi. Sonraki turlarda makro, OpenAPI, SDK ve gerçek işleyicinin aynı sözleşmeden beslenmesi öne çıktı.

**#20–#34.** Sipariş örneği, kullanıcının hâlâ nerelerde kendi altyapısını yazdığını görünür kıldı. Örneğin çalışma anında zorunlu olan `Idempotency-Key` başlığı üretilen istemcide açıkça temsil edilmiyordu. Tipli başlık tanımı ve üretilen metot argümanı bu farkı kapattı. Aynı dönemde modül sayısı arttı. Yeni bir taşıma yöntemi, kuyruk veya eklenti eklenince mevcut kaynak ve görev yönetimine nasıl katılacağı temel tasarım sorusu oldu.

**#38–#46.** Başarı ölçütü her modülde örnek çalıştırmanın ötesine geçti. Gerçek süreç ölümü, yarım kalmış dış etki, şema maliyeti, bellek ve tüketicinin yazdığı satırlar ölçüldü. E1, gerçek bir kullanıcı akışında tekrarların çerçeveye yeterince taşınmadığını gösterdi.

**#50–#52.** Önce üç çalışmanın kazanımları birleşti. Ardından aynı isteğin kaç katmandan geçtiği, bir byte dizisinin kaç kez sahip değiştirdiği ve bir sürecin ilk isteğe gelmeden ne kadar kod yüklediği incelendi. Farklı Axum uygulamalarını ayırma gereği bu dönemde netleşti.

### 3.2 Neden iki farklı #50 kaydı var?

Önceki çalışma raporunun ucu `5924e53` idi. Daha sonra `24b526d` ile yönlere ait byte kapasitesi paylaşıldı, başlangıç kontrollerinde mevcut sözleşmeler ödünç alındı ve modül ölçümlerinin girdileri sıkılaştırıldı. Bu hâli `029b440` ile birleşti. `5924e53` ölçümleri kaynakları belli olduğu sürece değerlidir. Sonraki commitlere otomatik aktarılmamalıdır.

**İzlenebilirlik** · [İlk entegrasyon](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/INTEGRATION-PRS-1-2-3.md) · [Sipariş çalışması](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/INTEGRATION-PRS-17-18-19.md) · [Geçmiş yol haritası](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/ROADMAP-HISTORY.md) · [#46 kaydı](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/INTEGRATION-PRS-43-44-45.md) · [#50 kaydı](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/INTEGRATION-PRS-47-48-49.md)
