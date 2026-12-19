# Mimari karar dizini ve kaynaklar

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 18. Mimari karar dizini ve kaynaklar

ADR, bir kararın verildiği tarihteki gerekçeyi açıklar. Sonradan yeni bir ADR veya kod değişikliği kapsamı değiştirebilir. Örneğin ADR 0035 yazıldığında binary WebSocket henüz plandı. Daha sonra E2 ile belirli kullanım yolları hayata geçti. Güncel özellik durumu için kod, test, son sürüm belgeleri ve ölçüm kaydı birlikte değerlendirilmelidir.

| ADR | Konu | Yeniden bakılması gereken durum |
|---|---|---|
| [0001](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0001-foundation.md) | Temel altyapı | Neden Axum, Tokio ve mevcut Rust kütüphaneleri seçildi? |
| [0002](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0002-resource-lifecycle.md) | Kaynak yaşam döngüsü | Başlatma sırası, geri alma ve kapatma kime ait? |
| [0003](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0003-cli-runner.md) | CLI test çalıştırıcısı | Bir endpoint’in davranışı sunucu açmadan nasıl sınanır? |
| [0004](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0004-policies-and-integrations.md) | Politikalar ve entegrasyonlar | Yeni adaptör hangi ortak kuralları devralmalı? |
| [0005](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0005-contract-and-release.md) | Sözleşme ve yayın | Route kaydı ile OpenAPI, hata biçimleri ve sürüm kapıları nasıl bağlanır? |
| [0006](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0006-core-lifecycle-supervision.md) | Çekirdek ve görev denetimi | Görevler kim tarafından başlatılır ve ne zaman sonlandırılır? |
| [0007](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0007-http-request-lifecycle.md) | HTTP istek yaşamı | Deadline, iptal ve yanıt sahipliği hangi noktada uygulanır? |
| [0008](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0008-configuration-secrets-resilience.md) | Yapılandırma ve dayanıklılık | Ayarların kaynağı, gizli değerler ve yeniden deneme sınırları nasıl ayrılır? |
| [0009](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0009-data-cache-adapters.md) | Veri ve önbellek adaptörleri | SQL ve önbellek sürücülerinin sorumluluğu nerede biter? |
| [0010](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0010-typed-endpoint-contracts.md) | Tipli endpoint sözleşmeleri | Makro ve builder aynı route anlamını nasıl korur? |
| [0011](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0011-authentication-authorization.md) | Kimlik ve yetkilendirme | Kimlik, izin ve erişilen nesneye ilişkin kararlar nasıl ayrılır? |
| [0012](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0012-traffic-idempotency-http-cache.md) | Trafik, idempotency ve HTTP cache | İstek tekrarı, kota ve yanıt saklama ne zaman uygundur? |
| [0013](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0013-observability-audit-outbound.md) | Gözlemlenebilirlik ve dış çağrılar | Metrikler, audit ve dış isteklerin sahipleri kimlerdir? |
| [0014](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0014-cli-development-workflows.md) | CLI geliştirme akışı | Şablon, yeniden yükleme, test ve migration nasıl yönetilir? |
| [0015](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0015-contract-evolution-sdk-pagination.md) | Sözleşme değişimi ve istemciler | Şema değişikliği, sayfalama ve SDK farkı nasıl test edilir? |
| [0016](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0016-performance-lifecycle.md) | Performans ve yaşam döngüsü | Yanıt gövdesi, toparlanma ve gözlem maliyeti nasıl ilişkilidir? |
| [0017](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0017-runtime-cost-reduction.md) | Çalışma zamanı maliyeti | Tahsis ve tekrarlanan işi azaltırken hangi davranışlar korunmalı? |
| [0018](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0018-security-release-stability.md) | Güvenlik ve sürüm istikrarı | MSRV, lisans, bağımlılık ve API uyumluluğu nasıl denetlenir? |
| [0019](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0019-orders-inventory-reference.md) | Sipariş ve stok referansı | Aynı iş kodu ile gerçekçi bir karşılaştırma nasıl kurulur? |
| [0020](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0020-typed-infrastructure-composition.md) | Tipli altyapı bileşimi | Kaynak, politika ve hata bağlantıları nerede sadeleştirilir? |
| [0021](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0021-developer-agent-discovery.md) | Geliştirici ve ajan keşfi | Derlenmiş gerçek uygulama nasıl sorgulanır? |
| [0022](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0022-realtime-transports.md) | Gerçek zamanlı taşıma | WebSocket ve SSE bağlantı, kuyruk ve yaşam sınırları nelerdir? |
| [0023](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0023-grpc-transport.md) | gRPC | Dört RPC şekli yerel iletişim kurallarını nasıl korur? |
| [0024](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0024-supervised-background-jobs.md) | Denetimli arka plan işleri | Zamanlama, kapasite ve süreç içi teslimin sınırı nedir? |
| [0025](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0025-events-webhooks.md) | Olaylar ve webhook | Yerel kabul, teslim ve alıcı onayı nasıl ayrılır? |
| [0026](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0026-transactional-outbox.md) | Transaction ile Outbox | İş kaydıyla olayı birlikte kalıcılaştırmak için hangi sahiplik gerekir? |
| [0027](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0027-object-storage.md) | Nesne depolama | S3, tenant kapsamı ve sınırlı byte akışı nasıl bağlanır? |
| [0028](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0028-static-plugin-interface.md) | Statik eklentiler | Eklenti ortak kaynakları ve görev yöneticisini nasıl kullanır? |
| [0029](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0029-runtime-cost-followup.md) | Çalışma zamanı ikinci turu | Paylaşılan durum ve istek başı ek işler nasıl ölçülür? |
| [0030](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0030-developer-agent-ergonomics.md) | Geliştirici ve ajan ergonomisi | API’nin tüketiciye yüklediği tekrarlar nasıl incelenir? |
| [0031](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0031-production-readiness.md) | Üretim hazırlığı | Kararlı sürüm ve işletim için hangi kanıtlar açık? |
| [0032](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0032-verified-performance-gaps.md) | Doğrulanmış performans açıkları | #38 sonrası CPU, RSS, Outbox ve etkin olmayan modül maliyeti nereden geldi? |
| [0033](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0033-consumer-cost-and-productivity-experiments.md) | Tüketici maliyeti ve görev deneyleri | Satır sayısı, süre ve ajan maliyeti nasıl ayrı ölçülür? |
| [0034](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0034-production-acceptance-recovery.md) | Arıza ve toparlanma kabulü | Süreç kaybı, kimlik rotasyonu, kalıcı veri ve uzun yük nasıl sınanır? |
| [0035](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0035-product-evolution-and-data-flows.md) | Ürün evrimi ve veri akışları | Yayın öncesi yeniden tasarımda hangi güvenceler korunur? |

### Belleğin kanıt sınırları

Bu belge eski APIKit görüşmelerindeki kullanıcı kararlarını, verilen ajan raporlarını, 9–16 Aralık Git geçmişini, depo içi ADR ve entegrasyon kayıtlarını, #52 açıklamasını ve o tarihteki doğrulama kayıtlarını bir araya getirir. Projeye ait olmayan kullanıcı bilgileri, erişim verileri ve ham ölçüm yığınları eklenmedi.

- **Sabit kaynaklar.** Bu dosyadaki depo bağlantılarının çoğu `46cefa30e2d14250fa3fa80535e341dc25c338ef` ağacına gider. [Ana dalın o günkü görünümü](https://github.com/ugur-murat-alt/ApiKit/tree/1e8b206d8b2e52e7071ec24367d2d4fcd1a5a313) ayrıca sabittir.
- **Değişebilir kayıtlar.** PR açıklamaları, GitHub Actions logları ve paket kaydı zamanla değişebilir veya erişimden kalkabilir. Bu nedenle temel sonuçlar ve kaynak sürümleri dosyaya yazıldı.
- **Kaynak farkları.** Erken raporlardaki `main` sözcüğü o günün ana dalıdır. Örneğin #50 raporunda `048c72e`, #52’de `1e8b206` anlamına gelir. Arşivlenmiş dosyaların adresi [kanıt geri yükleme rehberinde](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/evidence/README.md) bulunur.
- **Bu çalışmada yapılanlar.** Git geçmişi, belirli dosya farkları, karar kayıtları ve raporlar yeniden incelendi. Eski ölçümler yeniden üretilmiş gibi sunulmadı. Depo, paket adı, sürüm ve yayın ayarları değiştirilmedi.

**Hatırlanacak ana fikir.** Bir endpoint’i daha az kodla yazabildiğimizde ilk faydayı görürüz. Bir başkası o endpoint’i doğru anlayıp zamanında değiştirebildiğinde, hata altında sistem güvenilir kaldığında ve aynı davranışı daha az kaynakla sunabildiğimizde ürünün asıl değerini ölçmüş oluruz.
