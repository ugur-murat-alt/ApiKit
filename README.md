# APIKit

**İnsanlar ve kodlama ajanları için kapsamlı, modüler ve düşük çalışma zamanı maliyeti hedefleyen Rust API geliştirme altyapısı.**

APIKit HTTP motoru veya ORM değildir. Axum, Tower ve Tokio üzerinde uygulamanın ihtiyaç duyduğu ortak API davranışlarını tanımlar, kaynakları yönetir ve CLI üzerinden doğrular. İş mantığı ve veri modeli uygulamaya aittir. Amaç APIKit'in kendi kaynak kodunu küçültmek değil, onu kullanan uygulamaların altyapı işini ve toplam geliştirme maliyetini azaltmaktır.

> Durum: İlk genel sürüm **1.0.0-beta** olarak hazırlanıyor; daha önce APIKit sürümü yayımlanmadı. Ürün sahibi GitHub ve crates.io yayınını, [sürüm politikasındaki](docs/RELEASE-POLICY.md) ön koşullarla onayladı. Henüz üretim kabulü yoktur; gerçek aday doğrulaması [VERIFICATION.md](VERIFICATION.md) içinde ayrı izlenir. Lisans **MIT OR Apache-2.0**, en düşük Rust sürümü **1.95.0**; desteklenen platformlar CI'da test edilen Linux ve Windows'tur.

E1/Q1/E2 birleşik adayının kapsamı, kaynak başları ve ayrı doğrulama kaydı:
[#43–#45 entegrasyonu](docs/INTEGRATION-PRS-43-44-45.md). E1 kaynak tasarrufu/RSS,
Q1 public RSS ve E2 büyük aktarım/allocation hedefleri açık kalır.

Yeni [#47–#49 entegrasyonu](docs/INTEGRATION-PRS-47-48-49.md), E1'in sabit
paydayla %21,59 altyapı ve yapılandırma dahil %20,69 kaynak tasarrufunu korur;
E2 aktarım ve Q1 allocation değişikliklerini ortak operation yaşam döngüsünde
değerlendirir. Birleşik ölçümler ve açık hedefler bu ayrı kayıtta izlenir.
[Tarihsel kanıtlara erişim](docs/evidence/README.md), kaynak ağacından ayrılan
ham dosyaların sabit commit bağlantılarını ve doğrulanmış geri alma yolunu sunar.

## Geliştirici ve ajan keşfi

Güncel [yol haritası](ROADMAP.md), #39–#41 bütünleştirmesini ve açık performans/
üretim kabulünü ayrı izler. Ürün sahibi kararıyla henüz kullanıcısı olmayan,
yayımlanmamış API'ler ve örnekler gerekirse yeniden tasarlanabilir; eski API'yi
korumak geliştirmeyi sınırlamaz. [ADR 0035](docs/adr/0035-product-evolution-and-data-flows.md)
tam kullanıcı/ajan akışları, ham byte/canlı veri, sıkıştırma ve opsiyonel payload
şifrelemesini mevcut sahiplik modeli üzerinden planlar. Bu yeni yetenekler
için güncel uygulama kapsamı ayrı izlenir: opsiyonel `byte-streams`, yönetilen
HTTP upload/download ve `websocket` ile birlikte açık codec üzerinden binary
WebSocket desteği sağlar; SSE
metinseldir. Gerçek yetkilendirilmiş referans/istemci, kapasite ve tooling
sözleşmeleri [E2 kaydında](docs/E2-BYTE-STREAMS.md), çalıştırılmış kontroller ve
ölçümler [kanıt kaydında](docs/verification/e2/README.md) yer alır. Online revocation,
generated streaming SDK ve payload şifrelemesi destekleniyor sayılmaz; sıkıştırma
yalnız işlem soketlerinde vardır ([rehber](docs/OPERATIONS.md#compressed-messages)).
Sayısal hedefler, güvenlik/veri bütünlüğü ve gerçek doğrulama gereksinimleri korunur.

PR #38 sonrası tüketici sadeleştirmesi: `Endpoint::map_contract` mevcut sözleşmeyi
metadata tekrarı olmadan genişletir; `RedisCoordinationResource::into_spec`
tipli bağımlılığı aynı kayıtta kurar. SQL/operation hataları kontrollü HTTP
kategorilerine dönüştürülür; domain eşlemesi ve belirsiz transaction sonucu
korunur. SQLite/enterprise kaynak oranları ve yapılandırma dahil hesaplar
[güncel ölçümlerde](docs/DEVELOPER-PRODUCTIVITY.md), bağımsız insan/ajan
bakım görevlerinin protokolü [deney kılavuzunda](examples/developer-productivity/experiments/README.md)
yer alır. Süre/token tasarrufu ölçülmeden başarılı ilan edilmez.
[ADR 0033](docs/adr/0033-consumer-cost-and-productivity-experiments.md).

Güncel ergonomi akışı: `discover --section endpoints,policies,tests --json`,
tam uygulama doğrulamasını koruyarak yalnız gereken bağlamı döndürür;
`--section guides` modüle ait public kılavuzu ve feature seçeneklerini gösterir.
`routes_with_policy!`, tipli endpoint sözleşmeleriyle ortak policy kullanımını;
fluent fixture builder'ları test tanımını sadeleştirir. Mevcut `Infrastructure`
HTTP/outbox/S3 bağlantılarını da tipli kaynak grafiği üzerinden kurabilir.
Üretilen üç proje şablonu kendi `AGENTS.md` akışıyla gelir. Düşük seviyeli
API'ler korunur. [Modül incelemesi](docs/ERGONOMICS-AUDIT.md),
[ölçüm kapsamı ve sonuçlar](docs/DEVELOPER-PRODUCTIVITY.md),
[ADR 0030](docs/adr/0030-developer-agent-ergonomics.md).

`discover --json`, aynı kayıt üzerinden endpoint, kaynak, derlenmiş feature,
çözümlenmiş policy, şema ve test envanterini; `plugins` etkinse statik plugin
envanterini verir. Kaynak başlatmaz. `check` ve
`doctor` mevcut rapor v1 sözleşmesine düzeltme önerili diagnostic kodları ekler.
Tipli request header'lar runtime/OpenAPI/SDK akışını birleştirir. PostgreSQL
fixture sahipliği, değişiklikleri mevcut test seçicisine taşıyan watch ve mevcut
benchmark aracını çalıştıran `bench` bu geliştirme akışına dahildir.
[Geliştirici/ajan kılavuzu](docs/AGENT-GUIDE.md), [SQL fixture](docs/SQL-FIXTURES.md)
ve [ADR 0021](docs/adr/0021-developer-agent-discovery.md). Gerçek CI sonuçları
[VERIFICATION](VERIFICATION.md) içinde ayrı kaydedilir.

## Yayımlanmamış geliştirme: SQL bağımlılık notu

Güvenlik CI'ının bulduğu gömülü SQLite açığını gidermek için SQLx 0.9.1 ve
`libsqlite3-sys 0.40` kullanılıyor. Native SQLx tipleri dışa açık olduğundan doğrudan
SQLx kullanan uygulamalar bağımlılıklarını aynı 0.9 hattıyla uyumlu tutmalıdır;
[geliştirme notlarını](docs/MIGRATION-0.3.md) inceleyin. Uygulamanın HTTP sürümü
ve CLI rapor v1 sözleşmesi bu değişiklikle değişmedi.

## Gerçek uygulama referansı

Yeni [tipli altyapı bileşimi](docs/COMPOSITION.md), aynı `SecretProvider` ve metrik
kataloğunu SQL/Redis/authentication/resilience ile bağlar; `ResourceKey` kaynak
adlarını ve bağımlılık türlerini ortaklaştırır. Tipli transaction/cache hataları
ve sink gerektirmeyen audit hazırlama, uygulamadaki hata köprülerini kaldırır.
Mevcut düşük seviyeli API'ler ve tek Resource Lifecycle korunur.
[ADR 0020](docs/adr/0020-typed-infrastructure-composition.md).

[Çok kiracılı sipariş ve stok API'si](examples/orders-inventory/README.md),
PostgreSQL transaction/migration, tenant/rol/permission, Redis/Valkey + yerel
cache, idempotency, audit, pagination ve gözlemlenebilirliği aynı uygulamada
birleştirir. Ayrı workspace içindeki aynı iş mantıklı Axum uygulamasıyla
altyapı kodu miktarı açık kapsamla ölçülür. Uygulanabilir, eşdeğer altyapı
karşılaştırmalarında yeni asgari hedef %20 azalmadır; eski %80 hipotezi tarihsel
kayıttır. Bu örnek tam ürün eşdeğerliğini veya hedef kabulünü tek başına kanıtlamaz. Gerçek CLI, generated SDK ve arıza senaryolarının doğrulaması ayrı CI'da
izlenir. [Kullanım engelleri](docs/REFERENCE-API.md),
[ADR 0019](docs/adr/0019-orders-inventory-reference.md) ve
[doğrulama kaydı](VERIFICATION.md).

## Sözleşme ve istemci araçları

`contract snapshot`, `contract breaking` ve `contract sdk` komutları aynı route
registry üzerinden OpenAPI snapshot, sabitlenmiş oasdiff denetimi ve mevcut
OpenAPI Generator ile Rust/TypeScript üretimi sağlar. Ayrı CI, üretilmiş iki
istemciyi derleyip gerçek quickstart API'sinde sınar. Tipli cursor/filter/sort,
Cargo alias destekli macro'lar, `/vN` major politikası ve deprecation/sunset
bildirimleri eklendi. `schema-validation` feature'ı ve açık uygulama seçimi,
kayıtlı JSON/text gövdelerini mevcut request lifecycle içinde denetler.
[Contract kılavuzu](docs/CONTRACTS.md), [CLI/SDK](docs/CONTRACT-TOOLING.md),
[sayfalama](docs/PAGINATION.md), [ADR 0015](docs/adr/0015-contract-evolution-sdk-pagination.md).

## Gerçek zamanlı iletişim (opsiyonel)

Ayrı `websocket` ve `sse` feature'ları; tipli JSON mesajları, doğrulanmış
PrincipalContext/tenant, sınırlı bağlantı ve gönderim kuyrukları, heartbeat,
idle/kimlik süresi ve TaskSupervisor kapanışı sağlar. HTTP açılış bütçesi ile
uzun bağlantı ömrü ayrıdır; cache/idempotency otomatik uygulanmaz.
Mevcut CLI fixture runner'ı gerçek yerel bağlantı ve mesajları doğrular.
[Kullanım ve sınırlar](docs/REALTIME.md), [çalışan örnek](examples/quickstart/examples/realtime.rs),
[ADR 0022](docs/adr/0022-realtime-transports.md). CI kanıtı VERIFICATION'da
ayrı kaydedilir; üretim/performance kabulü iddiası yoktur.

## Arka plan görevleri (opsiyonel)

`jobs` feature'ı; tipli job kaydı, sınırlı kuyruk ve worker kapasitesi, tek
seferlik/gecikmeli/periyodik yürütme, timeout, iptal ve açık tekrar politikasını
mevcut uygulama TaskSupervisor'ına bağlar. Görevler aynı Resource Lifecycle,
OperationContext ve resilience sözleşmelerini kullanır. Kuyruk ve sonuçlar
ilk sürümde süreç belleğindedir; yeniden başlatma sonrası teslim veya
exactly-once garantisi verilmez. Kalıcı depolama sözleşmesi ayrı bir genişleme
sınırıdır. `jobs list`, `jobs test` ve kaydedilmiş rapordan `jobs status`, mevcut
CLI üzerinden kullanılabilir; testler izole kaynak ve `--allow-write` gerektirir.
[Kullanım ve garantiler](docs/JOBS.md), [çalışan örnek](examples/quickstart/examples/jobs.rs),
[ADR 0024](docs/adr/0024-supervised-background-jobs.md).

## Olaylar ve webhook entegrasyonları (opsiyonel)

`events` feature'ı tipli, sürümlü event envelope ve açık handler kaydıyla sınırlı
yerel publish/subscribe sağlar. Tüketiciler uygulamanın mevcut TaskSupervisor'ını
kullanır; kuyruk kabulü ile handler sonucu ayrıdır. `webhooks`, mevcut
SecretProvider, Managed HTTP Client ve Resilience Manager üzerine resmi Standard
Webhooks imzalama/doğrulamasını ekler. Teslimat sonucu ve alıcı tarafındaki
sınırlı, süreç içi deduplication açıkça izlenir.

Yerel kuyruklar kalıcı değildir; retry ancak açık politika ile etkinleşir.
Bu yerel bus tek başına Transactional Outbox veya exactly-once garantisi vermez.
Ayrı bir Background
Jobs yöneticisi eklenmez. [Kullanım ve teslimat sınırları](docs/EVENTS-WEBHOOKS.md),
[CLI event örneği](examples/quickstart/examples/events_webhooks.rs),
[gerçek webhook alışverişi](examples/quickstart/examples/webhook_delivery.rs) ve
[ADR 0025](docs/adr/0025-events-webhooks.md). Güncel CI kanıtı ile ölçülmemiş
verimlilik/performans hedefleri ayrı tutulur.

## Transactional Outbox (opsiyonel)

`outbox` ve `outbox-postgres`, iş verisi ile event kaydını aynı SQLx PostgreSQL
transaction'ında saklar. Sınırlı batch/worker, veritabanı lease/fencing,
kalıcı retry/teslimat durumu ve yeniden başlatma sonrası recovery mevcut
Resource Lifecycle ve TaskSupervisor ile çalışır. Event Bus kuyruğuna kabul
teslimat başarısı değildir; yerel handler tamamlanması veya webhook alıcı onayı
ayrı kanıttır. Belirsiz sonuçlar ve mükerrer teslim ihtimali korunur.

Dispatch, build sonrasında `RunningApi::start_outbox()` ile açıkça başlatılır.
`discover`, `outbox list`, `doctor` ve `outbox status` teslimat başlatmaz.
Migration uygulama tarafından açıkça yapılır. At-least-once koşulları ve sonlu
retry sınırları [kılavuzda](docs/OUTBOX.md) tanımlıdır; exactly-once iddiası yoktur.
[Gerçek PostgreSQL örneği](examples/quickstart/examples/transactional_outbox.rs),
[ADR 0026](docs/adr/0026-transactional-outbox.md). Güncel çalıştırma kanıtı ve
bütçe nedeniyle doğrulanamayan kontroller [VERIFICATION](VERIFICATION.md) içinde
ayrı izlenir.

## gRPC (opsiyonel)

`grpc` feature'ı Tonic/Prost ile unary, server-streaming, client-streaming ve
çift yönlü çağrıları mevcut API'ye bağlar. Üretilmiş native servisler aynı
kaynakları, doğrulanmış `PrincipalContext` ve authorization sözleşmelerini,
deadline/iptal, kapasite ve TaskSupervisor kapanışını kullanır. Protobuf mesajları
ve gRPC status/trailer sözleşmesi korunur; HTTP JSON hata gövdesi uygulanmaz.

[REST ve gRPC örneği](examples/quickstart/examples/grpc.rs) aynı iş mantığı ve
kaynakla çalışır. Mevcut CLI gerçek HTTP/2 loopback çağrılarını ve tipli
yanıtları doğrular; `discover` protobuf metodlarını gösterir, `contract protobuf`
descriptor set'i dışa aktarır. Rust istemci/sunucu üretimi native
`tonic-prost-build` üzerinden yapılır. Özellik varsayılan olarak kapalıdır;
default tüketici bağımlılık grafiği ve derlenmiş fakat kullanılmayan feature
maliyeti mevcut CI'da ayrı incelenir. [Kullanım ve sınırlar](docs/GRPC.md),
[ADR 0023](docs/adr/0023-grpc-transport.md).

## Nesne depolama (opsiyonel)

`object-storage` ortak adapter sözleşmesini, `object-storage-s3` olgun
Apache OpenDAL kütüphanesiyle S3 uyumlu desteği etkinleştirir. Doğrulanmış tenant
ve izinler, streaming upload/download, metadata/listeleme/silme, sınırlı parça
belleğiyle multipart ve yarım yükleme temizliği mevcut kaynak yaşam döngüsüne
bağlanır. SecretProvider, ortak deadline/iptal, açık metadata retry politikası
ve metrikler korunur.

Süreli presigned **GET** desteklenir. Tam dosya boyutunu zorunlu kılan native
presigned PUT sözleşmesi doğrulanmadığı için S3 presigned PUT kapalıdır;
yüklemeler sınırlı yönetilen akıştan yapılır. Süreç çökmesi veya kayıp upload ID
için bucket lifecycle kuralı gerekir. [Kullanım ve sınırlar](docs/OBJECT-STORAGE.md),
[çalışan dosya API'si](examples/quickstart/examples/object_storage.rs) ve
[ADR 0027](docs/adr/0027-object-storage.md). Gerçek çalıştırma kanıtları ayrı
raporlanır; performans ve üretim kabulü iddiası yoktur.

## Statik Rust plugin arayüzü (opsiyonel)

`plugins` feature'ı, harici Rust crate'lerinin mevcut kaynak, transport, policy
ve adapter kayıtlarını tip güvenli `Plugin` / `PluginRegistrar` üzerinden
paketlemesini sağlar. Kimlik, SemVer uyumluluğu, yetenek ve derlenmiş feature
gereksinimleri açık manifest'te tanımlanır; bağımlılıklar önce kaydedilir.
Geçersiz plugin bileşimi kaynaklar başlatılmadan reddedilir.

Plugin kaynakları aynı Resource Lifecycle'a, arka plan işleri aynı
TaskSupervisor'a aittir. `discover`, `check` ve `doctor` mevcut envanter ve
sağlık kanıtlarını kullanır. Statik plugin uygulama ile aynı güven düzeyinde
Rust kodudur; dinamik kütüphane veya runtime kod yükleme eklenmez.
[Geliştirme kılavuzu](docs/PLUGINS.md),
[harici plugin örnekleri](examples/external-plugins/README.md) ve
[ADR 0028](docs/adr/0028-static-plugin-interface.md). Bu sürümün çalıştırılmış
kontrolleri [VERIFICATION](VERIFICATION.md) içinde ayrı tutulur.

## Trafik ve mükerrer işlem politikaları (opsiyonel)

`rate-limit`, `idempotency` ve `http-cache` feature’ları; açık global/policy/endpoint/
principal kotaları, Moka veya Redis/Valkey üzerinde atomik claim/replay ve kapsamı
belirli HTTP cache sağlar. 429/Retry-After, ETag/Vary/304, TTL ve exact invalidation
aynı request deadline içinde çalışır. Tenant/principal yalnız doğrulanmış
uygulama assertion’ından gelir; authentication sağlayıcısı ayrı geliştirmedir.
Belirsiz işlem sonucu otomatik tekrar edilmez; exactly-once garantisi yoktur.
[Kullanım ve sınırlar](docs/TRAFFIC.md), [ADR 0012](docs/adr/0012-traffic-idempotency-http-cache.md).

## Uygulanan temel yetenekler

- **Core yaşam döngüsü:** tip güvenli kaynak DAG'ı, sınırlı paralel başlangıç, required/optional davranışı, başarılı kardeşleri koruyan rollback, iptal güvenli sonuç sahipliği ve ayrı global startup/shutdown deadline'ları. Elle tek denemeli recovery yanında açıkça etkinleştirilen, sınırlı deneme/backoff ve ardışık sağlık gözlemleri kullanan otomatik in-place recovery; aynı TaskSupervisor içinde tek sağlık görevi.
- **HTTP ve policy:** aynı merkezi request lifecycle üzerinden global → paylaşılan profil → endpoint kapasitesi, yanıt gövdesinin sonuna kadar tek mutlak deadline ve işbirlikçi iptal; `RequestLimits` ile yalnız daraltılabilen timeout/concurrency/body sınırları. Açık erişim politikası, korumalı endpoint için zorunlu authorizer; HEAD, GET'in erişim ve bütçesini kullanır. Bağlantı kapasitesi ve süreli server drain ayrıca yapılandırılır.
- **Kimlik ve yetki:** doğrulanmış değişmez `PrincipalContext`, tipli tenant/rol/permission/kaynak politikaları; opsiyonel SecretProvider API key, asimetrik JWT ve HTTPS OIDC/JWKS doğrulaması. Eski `Authorizer` korunur; OpenAPI gerçek doğrulayıcıdan türetilir, CORS açık allowlist ile etkinleştirilir. [Kullanım ve sınırlar](docs/AUTHENTICATION.md), [ADR 0011](docs/adr/0011-authentication-authorization.md).
- **Hata ve doğrulama:** `ValidatedJson/Query/Path`, kontrollü `ApiError`, request ID ile ilişkili RFC 9457 yanıtları; 404/405/413 ve ham extractor hatalarının normalizasyonu. Özel problem olmayan 4xx/5xx gövdeleri artık güvenli genel hataya dönüşür; uygulama kontrollü ayrıntı için `ApiError` kullanabilir.
- **TaskSupervisor:** sınırlı görev sahipliği, isim/ID, görünür kayıpla sınırlı tamamlanma kayıtları, panic/timeout/abort ayrımı ve isteğe bağlı kardeş görev iptali. Uygulama facade'ı aynı supervisor'a gönderilen işleri ve sağlık görevini kaynaklar durmadan önce kapatır; rastgele oluşturulan görevleri otomatik keşfetmez.
- **CLI/günlük geliştirme:** `new`, `add`, `generate`, `dev`, `build`, `migrate`; minimal/SQL/kurumsal şablonlar ve `contract snapshot/breaking/sdk` ve mevcut `routes/check/doctor/health/openapi/call/trace/test/serve` akışı. Tek runner içinde izole setup/teardown, ortak SecretProvider, in-process/loopback ve adıyla seçilen yetkili salt okunur live hedefler; sürümlü raporlar ve watch/değişiklik seçimi. [ADR 0014](docs/adr/0014-cli-development-workflows.md).
- **Configuration, secrets ve resilience:** tipli JSON ayarları, açık dev/test/prod profilleri, environment önceliği, secret referansları ve deadline/cancellation uyumlu sağlayıcı. Bağımlılık başına açıkça etkinleştirilen retry, jitter, circuit breaker ve fail-fast bulkhead. Request ve adaptör bütçeleri aynı mutlak deadline/iptal sözleşmesini kullanır; retry açıkça seçilir. [Kullanım kılavuzu](docs/CONFIGURATION-RESILIENCE.md).
- **Gözlemlenebilirlik ve audit:** sınırlı metrik kataloğu, istek/aktif/hata sayaçları, latency histogramları ve P50/P95/P99 üst-sınır tahminleri; W3C trace context; opsiyonel Prometheus ve OpenTelemetry API adaptörleri. Tipli, varsayılan redaksiyonlu Audit Trail ve isteğe bağlı persistence sözleşmesi. Zorunlu telemetry sunucusu veya kuyruk yok. [Operasyon kılavuzu](docs/OBSERVABILITY-OUTBOUND.md).
- **Dış servis iletişimi:** mevcut native reqwest kaynağı korunur; ek yönetilen client named destination/egress, kapasite, yanıt boyutu, redirect ve ortak deadline/iptal uygular. Retry mevcut Resilience Manager ile açıkça seçilir; inbound erişim politikası ayrıdır. Yönetilen HTTP/1 kipinde idle pooling kapalıdır.
- **Contract ve adaptörler:** OpenAPI 3.1 envanteri, açık JSON şemaları/operation ID/version/deprecation; opsiyonel SQLx PostgreSQL/SQLite/MySQL, Moka/Redis/Valkey veri cache’i ve reqwest client. Kaynak kaydı tek başına I/O başlatmaz. Sınırlı offset sayfalama `PageQuery` ve `Page::from_overfetch` ile kullanılabilir.

`RunningApi`, Core'un başarılı başlangıçtan devrettiği cleanup sahipliğini korur. Açık shutdown hataları çağırana döner; düşürülen uygulama/CLI bekleyicileri canlı Tokio runtime üzerinde aynı cleanup'ı başlatır. Kapatma yeni istek/görev kabulünü durdurur; kabul edilmiş istek ve bağlantıları süreli drain, ardından iptal/force aşamasıyla kapatır. Sahipli görevler kaynaklardan önce sonlandırılır. Süre sonunda tamamlanmayan işler hata olarak görünür; iptal tamamlanmış dış yan etkileri geri almaz.

## Performans ölçümü

[Benchmark altyapısı](docs/PERFORMANCE.md), aynı public-route davranışlarıyla ham
Axum ve APIKit'i, aynı CI makinesinde taban ve aday commit üzerinden karşılaştırır.
Throughput, P50/P95/P99, hata sayısı, server CPU/RSS, ayrı allocation profili,
binary boyutu ve opsiyonel feature bağımlılık maliyeti ham verilerle raporlanır.
Kaynak kayıtlı senaryo `AppState` kopyalama maliyetini ayrıca görünür kılar.
Aktif API-key doğrulaması, Moka veri cache'i, izole SQLite sorgusu ve bounded
request/response şema doğrulaması ayrı senaryolardır. Dengelenmiş tekrarlar ve
eşleştirilmiş güven aralıklarıyla önceki main ve eşdeğer Axum karşılaştırılır;
allocation ve instruction profilleri gecikme ölçümünden ayrı tutulur.
Paylaşılan runner sonuçları üretim kapasitesi veya yol haritası hedeflerinin
sağlandığı anlamına gelmez. Yöntem ve yaşam döngüsü kararı: [ADR 0016](docs/adr/0016-performance-lifecycle.md).
Ölçülmüş runtime maliyetini azaltma kararı: [ADR 0017](docs/adr/0017-runtime-cost-reduction.md).

Durum ve kalan kapsam: [ROADMAP.md](ROADMAP.md), [özellik envanteri](docs/FEATURES.md). Kullanım: [Core lifecycle](docs/CORE-LIFECYCLE.md), [HTTP/adaptör kılavuzu](docs/V0.2-GUIDE.md), [CLI/test runner](docs/CLI-RUNNER.md). PR kökenleri ve entegrasyon kararları: [#13–#15 entegrasyonu](docs/INTEGRATION-PRS-13-14-15.md), [#9–#11 entegrasyonu](docs/INTEGRATION-PRS-9-10-11.md), [#5–#7 entegrasyonu](docs/INTEGRATION-PRS-5-6-7.md), [önceki #1–#3 kaydı](docs/INTEGRATION-PRS-1-2-3.md).

## Başlangıç

İlk beta crates.io üzerinde yayımlandıktan sonra bağımlılık şu şekilde
kurulabilecektir. `apikit` takma adı mevcut `use apikit::...` içe aktarımlarını
korur; kayıt defterindeki `apikit` adlı farklı proje kullanılmaz:

```toml
apikit = { package = "apikit-rs", version = "1.0.0-beta" }
apikit-cli = { package = "apikit-rs-cli", version = "1.0.0-beta" }
```

Yayın hazırlığı bitene kadar aşağıdaki depo üzerinden çalıştırma yolunu kullanın.
Rust **1.95.0 veya üzeri** + Cargo kurulu olmalıdır. Depo kökünde:

```sh
cargo run --locked -q -p quickstart -- discover --json
cargo run --locked -q -p quickstart -- routes
cargo run --locked -q -p quickstart -- check
cargo run --locked -q -p quickstart -- doctor --json
cargo run --locked -q -p quickstart -- call GET /v1/products/1
cargo run --locked -q -p quickstart -- test GET /v1/products/1 --assert-json /id=1 --json
cargo run --locked -q -p quickstart -- test GET /v1/products/1 --local --assert-json /id=1 --json
cargo run --locked -q -p quickstart -- trace GET /v1/products/1 --json
cargo run --locked -q -p quickstart -- openapi --pretty
cargo run --locked -q -p quickstart -- test --all --allow-write --json
cargo run --locked -q -p quickstart -- serve --addr 127.0.0.1:8080
```

İlk çalıştırmada Cargo, commit edilmiş `Cargo.lock` üzerinden bağımlılıkları indirir ve derler. Sonraki testler derlenmiş uygulama binary'si üzerinden çalıştırılabilir. Kapsamlı workspace/default/all-feature ve platform doğrulaması [GitHub CI](.github/workflows/ci.yml) tarafından yürütülür; her komut öncesi tekrar build/check/test döngüsü gerekmez.

Bağımsız CLI'ı depo üzerinden kurmak için (`crates.io` yayını sonrasında `cargo install apikit-rs-cli --version 1.0.0-beta` kullanılabilir):

```sh
cargo install --locked --path crates/apikit-cli
apikit --bin quickstart routes
apikit --bin quickstart test GET /v1/products/1 --expect 200
apikit --bin quickstart test --all --allow-write --json
```

Launcher uygulamayı Cargo ile derleyip doğrulanmış artifact'i çalıştırır; derleme başarısızsa eski binary'yi çalıştırmaz. Uygulama `apikit_cli::run(api)` veya vaka başına yeni kaynak kuran `apikit_cli::run_with_factory(factory, suite)` çağrısıyla komutları sunar. Daha hızlı tekrarlar için derlenmiş `./target/debug/quickstart test ...` (Windows: `target\debug\quickstart.exe`) kullanılabilir.

## Günlük proje akışı

```sh
# Paketler henüz yayımlanmadığı için checkout açıkça seçilebilir.
apikit new orders-api --template minimal --apikit-path /path/to/ApiKit
cd orders-api
apikit add module orders
apikit generate endpoint list --module orders --method GET --route /orders --access public
apikit build --json
# Üretilen handler açıkça 501 döndürür; domain kodunu ve fixture'larını tamamla.
apikit test --all --local --json
apikit dev
```

`--template sql` SQLite kaynak ve migration örneği; `--template enterprise` mevcut API-key doğrulayıcısı, SecretProvider ve korumalı route örneği üretir. Şablonlar varsayılan olarak crates.io paketlerini kullanır; `--apikit-path` yerel kaynak deposunu, `--apikit-rev` ise açıkça seçilen sabit resmi Git commit'ini seçer. Yeni proje üretimi dosyaları sessizce ezmez. Ayrıntılar, migration/live hedef yapılandırması ve sınırlar [CLI kılavuzundadır](docs/CLI-RUNNER.md).

## Uygulama arayüzü (mevcut kaynak kodu)

```rust
use apikit::prelude::*;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let api = Api::new("My API")
        .route(Endpoint::new(HttpMethod::Get, "/v1/hello", Access::Public, 200),
            || async { "hello" });
    std::process::ExitCode::from(apikit_cli::run(api).await)
}
```

Kaynak adaptörü, validation ve state kullanımı için [quickstart](examples/quickstart/src/main.rs) örneğine bak.

## CLI test sözleşmesi

- `call`: HTTP status, süre, request ID ve sınırlı yanıt gövdesi. Çözümlenen secret değerleri ve yaygın hassas JSON alanları maskelenir; uygulamaya özgü diğer veriler çıktı olabilir.
- `test METHOD PATH [--expect STATUS]`: beklenen status'u endpoint'ten alır. `--assert-json`, `--assert-header`, `--schema`, `--max-ms` ve `--timeout-ms` destekler. Kayıtlı başarı şeması otomatik kontrol edilir; negatif durumlara başarı şeması uygulanmaz. `--raw-body` gerçek extractor üzerinden hatalı JSON testi sağlar.
- `test --all`: kayıtlı pozitif/negatif fixture'ları ve eksik pozitif kapsam için smoke vakalarını çalıştırır. `--fixtures FILE`, `--case ID`, `--list` desteklenir. Atlanan testler görünürdür ve başarı sayılmaz. Quickstart factory kullanır; her vaka kaynaklarını başlatıp kapatır. Eski `run(Api)` girişi ortak lifecycle davranışını korur ve raporda `isolation: "shared"` yazar.
- `--header NAME=VALUE`, `--header-env NAME=ENV`, `--bearer-env ENV`: gerçek request/middleware üzerinden header ve auth. Hassas header'larda düz metin kabul edilmez; referanslar çalıştırma sırasında çözülür.
- Yazma istekleri hem `--allow-write` hem gerçekten izole kaynak seçen uygulamanın `.isolated_test_environment(true)` bildirimini gerektirir. Negatif testlerde de bu koşul geçerlidir; bu mekanizma sandbox değildir.
- `test --all --changed PATH`: ancak tamlığı açıkça beyan edilen bağımlılık eşlemesi güvenilir olduğunda daraltır; eksik, ortak veya bilinmeyen değişiklikte tüm envanteri seçer. `apikit --bin quickstart watch -- test --all --json` yeniden derleyip çalıştırır; watch ilk turda tüm suite'i seçer; sonraki birikmiş içerik değişiklikleri aynı seçiciye iletilir, belirsizlikte tüm suite korunur.
- `--json`: `report_version: 1`, `command`, `ok`, `exit_code` alanları tutarlıdır. Test raporu seçim nedenini, atlanan vakaları, assertion ve lifecycle hatalarını içerir. Normal komut tek JSON, sürekli watch satır başına JSON üretir. Loglar stderr'e gider; uygulama/adaptör stdout'u rapor kanalıdır.
- Exit code: 0 başarı, 1 doğrulama/test hatası, 2 eksik kapsam/geçersiz kullanım, 3 çalışma/derleme/kaynak hatası. Test önceliği 3 > 1 > 2 > 0. `doctor`/`health`, yalnız başlangıç kanıtı olan `Unprobed` kaynakları eksik doğrulama (2) sayar.

In-process test gerçek handler/middleware ve seçili bağımlılıkları çalıştırır; tek başına iş kurallarının tamamını kanıtlamaz. `--local` sahipli tek HTTP/1 loopback bağlantısı kullanır. `test --live NAME --targets FILE`, aynı runner ile açıkça yetkilendirilmiş hedefe salt okunur istek gönderir; redirect/proxy kapalıdır. Üretim TLS/proxy kabulü, request şemasından otomatik test üretimi ve otomatik Rust bağımlılık analizi bu kapsamda yoktur.

```sh
./target/debug/quickstart test --all --fixtures examples/quickstart/fixtures/test-suite.json --allow-write --json
./target/debug/quickstart test --case products.missing --json
./target/debug/quickstart test --list --json
apikit --bin quickstart watch --once -- test --all --allow-write --json
```

Fixture örneği aynı ürün ID'sini iki ayrı vakada oluşturur; her vakada yeni in-memory kaynak kurulduğu için ikisi de 201 bekler. Ortak kalıcı veya production kaynağı seçen factory izolasyon sağlamış sayılmaz.

## Tasarım dokümanları

- [ROADMAP.md](ROADMAP.md): tüm ürün yol haritası ve kabul kriterleri
- [docs/PRODUCT-TARGETS.md](docs/PRODUCT-TARGETS.md): güncel verimlilik, performans, ajan deneyimi ve karşılaştırma hedefleri
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): çalışma/derleme mimarisi
- [docs/FEATURES.md](docs/FEATURES.md): özellik ve kapsam matrisi
- [examples/identity-workflow/README.md](examples/identity-workflow/README.md): gerçek Keycloak/PostgreSQL ile 14 endpoint, oturum/CSRF/outbox ve native Axum karşılaştırması
- [docs/E1-IDENTITY-EXECUTION.md](docs/E1-IDENTITY-EXECUTION.md): E1 çalıştırma kanıtı, kaynak ölçümü ve açık kabul koşulları
- [docs/EVENTS-WEBHOOKS.md](docs/EVENTS-WEBHOOKS.md): tipli olaylar, webhook imzalama/doğrulama ve teslimat sınırları
- [docs/PLUGINS.md](docs/PLUGINS.md): statik Rust plugin sözleşmesi, açık kayıt, uyumluluk ve yaşam döngüsü
- [docs/TESTING.md](docs/TESTING.md): test ve performans stratejisi
- [docs/GRPC.md](docs/GRPC.md): opsiyonel native gRPC, protobuf ve ortak REST iş mantığı
- [SECURITY.md](SECURITY.md): güvenlik bildirim süreci ve destek sınırı
- [docs/SECURITY.md](docs/SECURITY.md): güvenlik varsayımları ve sınırlar
- [docs/THREAT-MODEL.md](docs/THREAT-MODEL.md): incelenen güven sınırları, bulgular ve kalan riskler
- [docs/RELEASE-POLICY.md](docs/RELEASE-POLICY.md): public API, SemVer, MSRV ve deprecation
- [docs/SUPPLY-CHAIN.md](docs/SUPPLY-CHAIN.md): bağımlılık/lisans denetimleri ve gerekçeli istisnalar
- [docs/adr](docs/adr): mimari karar kayıtları
- [docs/project-memory](docs/project-memory/README.md): proje belleği; kararların, ölçümlerin, elenen denemelerin, yayın engellerinin ve açık işlerin tarihli özeti, devralma rehberi
- [docs/INTEGRATION-PRS-1-2-3.md](docs/INTEGRATION-PRS-1-2-3.md): PR kökenleri, sözleşme düzeltmeleri ve doğrulama kapsamı
- [AGENTS.md](AGENTS.md): kodlama ajanlarının uyması gereken geliştirme kuralları

## Katkı ve yayımlama

Önce [AGENTS.md](AGENTS.md), yol haritası ve ilgili ADR'yi oku. Değişen sözleşmenin regresyonunu ekle; geniş doğrulamayı CI'da izle ve başarısız kontrolü atlayarak başarı gösterme. Tekrarlanan testler için doğrudan derlenmiş uygulama binary'sini kullan. Lisans, mevcut `main` kararından devralınan MIT OR Apache-2.0'dır; registry yayını ve dağıtım ürün sahibi kararı gerektirir.

Veri bağlantısı ve cache kullanımı: [Data/cache guide](docs/DATA-CACHE.md), [ADR 0009](docs/adr/0009-data-cache-adapters.md). Yeni adaptör diliminin CI doğrulaması ayrıdır; üretim hazır iddiası değildir.

## Endpoint macros (opt-in)

Opsiyonel `macros` feature’ı `#[endpoint]`, `ApiModel` ve `routes!` sağlar. Quickstart aynı route registry ve CLI fixture sözleşmesini kullanır. [Kullanım ve sınırlar](docs/ENDPOINT-MACROS.md); kaynak PR ve birleşik CI kanıtı [doğrulama kaydında](VERIFICATION.md) ayrılır.
